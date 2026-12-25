use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::harness::Harness;
use crate::lock::{StateLockHeld, with_state_lock};
use crate::lockorder::{RankedMutex, rank};
use crate::logline::logline;
use crate::profile::{
    AppConfig, AppState, ClaudeCredentials, ModelPicker, ModelSettings, Profile, ProfileName,
    atomic_write, atomic_write_600, claude_dir, profile_dir, read_json_file, read_json_file_capped,
    update_profile_login,
};
use crate::usage::{
    ForgetPlan, OAuthIdentity, forget_disk_plan, note_forget_plan, oauth_changed,
    read_before_identities, setup_token_plan, throughput_identity,
};

pub(crate) fn claude_credentials_path() -> Result<PathBuf> {
    Ok(claude_dir()?.join(".credentials.json"))
}

pub(crate) fn claude_settings_path() -> Result<PathBuf> {
    Ok(claude_dir()?.join("settings.json"))
}

/// CLA-SPLIT: true when the profile carries a long-lived session token
/// (`session-token.json`, e.g. a `claude setup-token` mint). Such a profile
/// splits its credentials: the STATIC session token is what switches install
/// for Claude Code sessions to run on, while the rotating OAuth pair in
/// `credentials.json` stays clauth-private for usage polling. Sessions then
/// hold a token that never rotates, so they can never race clauth's refresher
/// on a single-use refresh chain (the root cause of the 2026-07-16..18
/// serial `refresh token revoked` deaths: N live sessions + clauth all
/// rotating the same chains through one live slot).
pub(crate) fn has_session_token(name: &ProfileName) -> bool {
    matches!(
        session_token_status(name),
        Some(SessionTokenStatus::LongLived(_))
    )
}

/// What the `session-token.json` sidecar actually holds (#53 review: the
/// split must engage only when the installed token IS long-lived).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SessionTokenStatus {
    /// A genuine long-lived login — defined by carrying NO refresh token:
    /// with nothing to rotate, sessions can never race clauth's refresher on
    /// it, which is the whole point of the split. Carries the recorded
    /// epoch-ms expiry when stamped.
    LongLived(Option<i64>),
    /// The sidecar holds a rotating pair (refresh token present) — a
    /// mis-fill, not a `claude setup-token` mint. The split stays DISENGAGED:
    /// installing it would put a dies-in-hours token in front of sessions
    /// with no refresher behind it, so switches keep installing
    /// `credentials.json` as if the sidecar weren't there.
    NotLongLived,
}

impl SessionTokenStatus {
    /// Whether the sidecar is in a state a switch would install to sessions'
    /// harm: an expired long-lived token (every switch signs sessions out) or a
    /// mis-fill the operator believes is armed. Drives the overview `⊘` marker.
    /// A stamped-but-live or unstamped long-lived token is fine (`false`).
    pub(crate) fn is_danger(&self, now_ms: i64) -> bool {
        match self {
            SessionTokenStatus::LongLived(Some(ms)) => now_ms >= *ms,
            SessionTokenStatus::LongLived(None) => false,
            SessionTokenStatus::NotLongLived => true,
        }
    }
}

/// Content-aware read of a profile's sidecar: `None` = no sidecar (or one too
/// corrupt to parse a login out of — same disengaged outcome either way).
pub(crate) fn session_token_status(name: &ProfileName) -> Option<SessionTokenStatus> {
    let path = profile_dir(name).ok()?.join("session-token.json");
    if !path.exists() {
        return None;
    }
    // The capped reader: this read runs in the 1 Hz tally (tier 1b's
    // per-profile walk) and behind every switch/overview gate.
    let creds = read_json_file_capped::<ClaudeCredentials>(&path).ok()?;
    let oauth = creds.claude_ai_oauth.as_ref()?;
    if oauth.refresh_token.is_some() {
        return Some(SessionTokenStatus::NotLongLived);
    }
    Some(SessionTokenStatus::LongLived(oauth.expires_at))
}

/// The access token a switch would INSTALL for `name` from its sidecar, or
/// `None` when the split is disengaged (no sidecar, unparseable, or a
/// [`SessionTokenStatus::NotLongLived`] mis-fill that switches ignore). Gated on
/// the same predicate as [`has_session_token`], so a profile can never be
/// attributed by a token no switch would ever install — and that predicate is
/// content-classified, so a ROLLING stamp (refresh-less by construction, like
/// the mint) attributes here too: `clauth which` names a session running on a
/// rolling bearer the same way it names one on a static mint.
pub(crate) fn installed_session_token(name: &ProfileName) -> Option<String> {
    if !has_session_token(name) {
        return None;
    }
    let path = profile_dir(name).ok()?.join("session-token.json");
    let creds = read_json_file_capped::<ClaudeCredentials>(&path).ok()?;
    creds
        .access_token()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// Remove `name`'s long-lived sidecar, flipping [`install_source_path`] back to
/// `credentials.json`. Returns whether a file was actually removed, so a caller
/// can tell "cleared" from "there was nothing to clear". An absent sidecar is
/// success, not an error: the requested end state already holds.
pub(crate) fn clear_session_token(name: &ProfileName) -> Result<bool> {
    let path = profile_dir(name)?.join("session-token.json");
    let (removed, plan) = with_state_lock(|_held| {
        let plan = setup_token_plan(name, None);
        // The sidecar can hold the account's design login; `credentials.json`
        // becomes the install source once it goes, so the keys move there first,
        // and a design login the live file alone holds is saved into the
        // install source before that: the sidecar, while its token is still
        // the live one.
        sync_live_extra_into_install_source(name);
        hand_sidecar_keys_to_store(&path);
        let removed = match std::fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(anyhow::Error::new(e).context("remove session-token.json")),
        };
        // As in `write_session_token`: the readings go once the token does.
        forget_disk_plan(name, plan);
        Ok((removed, plan))
    })?;
    note_forget_plan(name, plan);
    Ok(removed)
}

/// Remove `name`'s preserved mint backup (`session-token.static.json`), the
/// clear's second file: "cleared the long-lived token" with a year-scale mint
/// still sitting in the backup slot would be false — on a rolling profile the
/// sidecar holds an hours-scale bearer and the backup holds the actual
/// long-lived credential the operator asked to remove. Same contract as
/// [`clear_session_token`]: returns whether a file was removed, absent is
/// success. A plain delete, not a quarantine — quarantine preserves EVIDENCE of
/// an anomaly, and an operator-confirmed removal of their own credential is the
/// one path where keeping the bytes on disk would defeat the command.
pub(crate) fn clear_static_backup(name: &ProfileName) -> Result<bool> {
    let path = profile_dir(name)?.join("session-token.static.json");
    with_state_lock(|_held| match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(anyhow::Error::new(e).context("remove session-token.static.json")),
    })
}

/// Where `name`'s preserved mint backup sits. One derivation for both readers,
/// so they cannot disagree about WHICH file answers the question. They differ
/// only on an unresolvable home, deliberately: the restore verb propagates that
/// as a failure, the render paths below cannot fail and take the absence.
pub(crate) fn static_backup_path(name: &ProfileName) -> Result<PathBuf> {
    Ok(profile_dir(name)?.join("session-token.static.json"))
}

/// Whether `name` holds a preserved mint backup (`session-token.static.json`).
/// A single stat: the Setup tab's clear row uses it to DISCLOSE that the
/// backup goes with a clear, and to stay reachable while the backup is the
/// only long-lived piece left.
pub(crate) fn has_static_backup(name: &ProfileName) -> bool {
    static_backup_path(name).is_ok_and(|p| p.exists())
}

/// An identity of `name`'s on-disk logins: per file of `credentials.json`,
/// `session-token.json`, and `session-token.static.json`, a hash of the login
/// it holds (its `claudeAiOauth` block; the whole bytes of a file that does not
/// parse), `None` per absent or unreadable file. Every recovery the
/// re-login-shaped scheduler leashes prescribe lands as a new login in one of
/// these three (a browser re-login replaces `credentials.json`, a
/// `--setup-token` re-mint or a hand-restore replaces the sidecar or the
/// backup), and every writer in this codebase goes through an atomic
/// tempfile and rename, so a read sees the old or the new bytes. Keyed on the login, not
/// on the file's mtime or length: a rewrite that left the login alone (the MCP
/// login sync's `mcpOAuth` write) is no recovery and moves nothing. No locks:
/// a read racing a write just changes again on the next look, which is the
/// correct answer anyway.
pub(crate) fn credential_fingerprint(name: &ProfileName) -> [Option<u64>; 3] {
    use std::hash::{Hash, Hasher};
    let Ok(dir) = profile_dir(name) else {
        return [None, None, None];
    };
    [
        "credentials.json",
        "session-token.json",
        "session-token.static.json",
    ]
    .map(|f| {
        let bytes = std::fs::read(dir.join(f)).ok()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => value
                .get("claudeAiOauth")
                .map(ToString::to_string)
                .hash(&mut hasher),
            Err(_) => bytes.hash(&mut hasher),
        }
        Some(hasher.finish())
    })
}

/// Documented lifetime of a `claude setup-token` mint (~1 year). The minted
/// string carries no expiry of its own, so the capture flow stamps this
/// assumed horizon into the sidecar — the Setup-tab countdown and
/// `ensure_installable`'s clock gate both read that stamp, and a re-mint
/// refreshes it. An operator who knows better can edit `expiresAt` by hand.
pub(crate) const SETUP_TOKEN_ASSUMED_LIFETIME_MS: i64 = 365 * 24 * 60 * 60 * 1000;

/// Scopes a `claude setup-token` mint carries (verified live in the #52 root
/// cause: `/api/oauth/usage` 403s them, which is exactly why the rotating
/// usage pair stays separate). Recorded in the sidecar for the record.
const SETUP_TOKEN_SCOPES: [&str; 2] = ["user:inference", "user:sessions:claude_code"];

/// CLA-ROLL: what `session-token.json` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidecarKind {
    /// A `claude setup-token` mint: year-scale, the setup-token scope pair,
    /// worth preserving.
    Mint,
    /// A bearer stamped from the usage chain: hours-scale, the chain's full
    /// grant, and never to be snapshotted as a backup.
    Rolling,
    /// A rotating pair — a mis-fill, the one state the split exists to detect.
    /// Checked FIRST, because a mis-fill is by construction a copy of
    /// `credentials.json` and so carries the chain's full scopes: without this
    /// arm the scope test would read it `Rolling`, and every surface keying on
    /// that (`status.json` above all, where a reader has no second source)
    /// would publish routine-maintenance truth over the exact failure the
    /// DANGER rendering exists for.
    Misfilled,
}

/// CLA-ROLL: classify a sidecar's content EXACTLY, from the one signal every
/// sidecar ever written carries — its scope set. [`write_session_token`] stamps
/// [`SETUP_TOKEN_SCOPES`]; [`stamp_rolling_token`] clones the usage chain's
/// grant, and a chain fit to BE a usage chain can never carry the mint's set:
/// `/api/oauth/usage` 403s exactly those scopes (the #52 root cause), so a
/// chain that has polled usage even once proves it holds something more. This
/// is the same discrimination the split itself rests on, read back.
///
/// Rolling ⇔ a plan stamp (`subscriptionType`, which no mint write ever sets)
/// or any scope beyond the setup pair. Everything else — the pair, a subset,
/// an absent list — reads `Mint`, because THIS classifier's failure direction
/// decides what gets overwritten without a backup, and only
/// [`stamp_rolling_token`] (which refuses to write a mint-classifying bearer)
/// can put rolling content on disk. Expiry is deliberately not consulted: a
/// hand-edited `expiresAt` (which `SETUP_TOKEN_ASSUMED_LIFETIME_MS`'s doc
/// invites) must never reclassify a credential.
pub(crate) fn sidecar_kind_of(oauth: &crate::profile::OAuthToken) -> SidecarKind {
    // A refresh token is a content FACT that pre-empts the scope inference: a
    // mis-fill carries the chain's scopes and must classify as what it is,
    // never as a rolling bearer.
    if oauth.refresh_token.is_some() {
        return SidecarKind::Misfilled;
    }
    if oauth.subscription_type.is_some() {
        return SidecarKind::Rolling;
    }
    let beyond_mint = oauth.scopes.as_ref().is_some_and(|s| {
        s.iter()
            .any(|sc| !SETUP_TOKEN_SCOPES.contains(&sc.as_str()))
    });
    if beyond_mint {
        SidecarKind::Rolling
    } else {
        SidecarKind::Mint
    }
}

/// Shape-check a pasted `claude setup-token` mint before anything is written:
/// trimmed, non-empty, `sk-ant-` prefixed, no interior whitespace (a partial
/// paste or a paste-with-prompt both fail loud here instead of producing a
/// sidecar that signs sessions out on first use). Returns the trimmed token.
/// Never logs the value — the error names the failure, not the paste.
pub(crate) fn validate_setup_token(raw: &str) -> Result<String> {
    let token = raw.trim();
    if token.is_empty() {
        anyhow::bail!("no token pasted");
    }
    if !token.starts_with("sk-ant-") {
        anyhow::bail!(
            "that doesn't look like a `claude setup-token` mint (expected an sk-ant-... value)"
        );
    }
    if token.starts_with("sk-ant-api") {
        anyhow::bail!(
            "that looks like an API key (sk-ant-api...), not a `claude setup-token` mint. \
             Installing it as the session bearer signs sessions out on first use. Capture an \
             API key with `clauth login <name> --base-url <url> --api-key <key>` instead"
        );
    }
    if token.chars().any(char::is_whitespace) {
        anyhow::bail!("the pasted token contains whitespace, likely a partial or padded paste");
    }
    if token.len() < 40 {
        anyhow::bail!("the pasted token is too short to be a real mint");
    }
    Ok(token.to_string())
}

/// Reject an api key that can't be a well-formed HTTP header value. CC forwards
/// the `apiKeyHelper` stdout verbatim as `X-Api-Key` / `Authorization: Bearer`,
/// so an interior control char (a CRLF from a bad paste or a hand-edited
/// `config.toml`) would inject or malform a header. Callers trim first, so any
/// remaining whitespace or control char is a real defect.
pub(crate) fn validate_api_key(key: &str) -> Result<()> {
    validate_credential_chars(key, "api key")
}

/// [`validate_api_key`]'s check for the OAuth access token `clauth __oauth-token`
/// prints: the same header-injection boundary, with the noun the surface names.
pub(crate) fn validate_oauth_token(token: &str) -> Result<()> {
    validate_credential_chars(token, "oauth token")
}

/// The shared check behind [`validate_api_key`] and [`validate_oauth_token`]:
/// refuse a credential holding whitespace or a control char, since CC forwards
/// the helper's stdout verbatim as a header value and an interior CRLF would
/// inject one. `noun` is caller-specific — the two surfaces name the credential
/// they print differently.
fn validate_credential_chars(value: &str, noun: &str) -> Result<()> {
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        anyhow::bail!(
            "{noun} contains whitespace or control characters, likely a bad paste or an edited config"
        );
    }
    Ok(())
}

/// Write `name`'s `session-token.json` from a validated mint, stamping the
/// assumed one-year expiry. 0600 like every credential file. Returns the
/// stamped epoch-ms expiry for the caller's summary line. A proxy account is
/// refused under the flock, writing nothing
/// ([`crate::actions::refuse_relogin_off_proxy`]).
pub(crate) fn write_session_token(name: &ProfileName, token: &str, now_ms: i64) -> Result<i64> {
    let expires_at = now_ms + SETUP_TOKEN_ASSUMED_LIFETIME_MS;
    let sidecar = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at: Some(expires_at),
            scopes: Some(SETUP_TOKEN_SCOPES.iter().map(|s| s.to_string()).collect()),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let bytes = serde_json::to_vec_pretty(&sidecar).context("serialize session token")?;
    let path = profile_dir(name)?.join("session-token.json");
    let plan = with_state_lock(|_held| {
        crate::actions::refuse_relogin_off_proxy(name)?;
        let plan = setup_token_plan(name, Some(token));
        // A re-mint relinks nothing, so a live file Claude Code wrote beside
        // the mint this replaces stops matching any store; saved first, the
        // keep below carries it onto the new mint. Over a mis-fill, whose keys
        // the keep never takes, it waits in `credentials.json` instead.
        sync_live_extra_into_install_source(name);
        let bytes = keep_non_login_in_sidecar(&bytes, &path);
        atomic_write_600(&path, bytes).context("write session-token.json")?;
        // The old token's readings go once the new one is on disk: a failed
        // write keeps the token, and its readings with it. Still inside the
        // hold, so a reload that re-seeds from disk finds them gone.
        forget_disk_plan(name, plan);
        Ok(plan)
    })?;
    note_forget_plan(name, plan);
    Ok(expires_at)
}

/// CLA-ROLL: write `name`'s `session-token.json` from the usage chain's
/// just-persisted OAuth fields — the access token as a plan-gated-model-capable bearer
/// with the chain's REAL expiry, full scopes, and `subscriptionType`, and NO
/// refresh token (the classifier stays [`SessionTokenStatus::LongLived`], so
/// every split guard keeps working unmodified; sessions get nothing to rotate,
/// the refresh chain stays clauth-private). The honest expiry is deliberate: a
/// dead roll must LOOK dead on every surface, never a far-future stamp sitting
/// over a token that died hours ago — a display that reads comfortable while
/// the credential behind it is gone is how one of these goes unnoticed.
///
/// Before the FIRST roll overwrites a genuine static mint, the mint is
/// preserved at `session-token.static.json` ([`preserve_static_mint`]) so
/// switching back to the static token — or a terminally dead chain — can restore Sonnet-cap
/// service instead of signing sessions out.
///
/// A chain whose recorded grant reads as a mint is refused first, before the
/// hold and whatever the account claims. Past that refusal, an account with a
/// proxy claim gets no stamp and no error: every caller's next step is the one
/// a chain clauth never spends takes.
pub(crate) fn stamp_rolling_token(
    name: &ProfileName,
    chain: &crate::profile::OAuthToken,
) -> Result<()> {
    stamp_rolling_token_synced(name, chain, || {})
}

/// [`stamp_rolling_token`] running `pre_hold` just before it takes the state
/// flock, the window a proxy record can land in.
fn stamp_rolling_token_synced(
    name: &ProfileName,
    chain: &crate::profile::OAuthToken,
    pre_hold: impl FnOnce(),
) -> Result<()> {
    let rolled = rolling_projection(chain);
    // [`sidecar_kind_of`]'s totality is enforced HERE, at the only writer of
    // rolling content: a chain whose recorded grant would classify as a mint
    // (no plan stamp AND nothing beyond the setup scope pair) cannot produce a
    // bearer this code could later tell from a real mint — and a chain shaped
    // like that could never have polled usage anyway (#52: those scopes 403),
    // so refusing to roll it costs nothing real.
    if sidecar_kind_of(&rolled) == SidecarKind::Mint {
        anyhow::bail!(
            "'{name}' usage chain's recorded grant is indistinguishable from a setup-token \
             mint (no scope beyond the setup pair, no subscription type). Refusing to stamp \
             a rolling bearer that could later be preserved as the static mint. Re-run \
             `clauth login {name}` to record the chain's real grant"
        );
    }
    let sidecar = ClaudeCredentials {
        claude_ai_oauth: Some(rolled),
    };
    let bytes = serde_json::to_vec_pretty(&sidecar).context("serialize rolling session token")?;
    let path = profile_dir(name)?.join("session-token.json");
    pre_hold();
    with_state_lock(|_held| {
        // The proxy record's writers take this flock, so a read under it
        // cannot miss one that landed before the stamp.
        if crate::profile::stored_proxy_claim_failing_closed(name)
            != crate::profile::ProxyClaim::None
        {
            return Ok(());
        }
        // While the sidecar still holds the bearer this stamp replaces, a live
        // file Claude Code wrote beside that bearer (a `/design-login`) is still
        // recognisably this account's; after the stamp no sync matches it again.
        // Saved first into the install source (`credentials.json` before the
        // first roll), the keep below carries it onto the new bearer.
        sync_live_extra_into_install_source(name);
        // The bearer this stamp replaces, read in the same hold as the write:
        // the one a session's per-session item may hold a copy of.
        let replaced = read_json_file::<ClaudeCredentials>(&path)
            .ok()
            .and_then(|c| c.claude_ai_oauth);
        preserve_static_mint(name)?;
        let bytes = keep_non_login_in_sidecar(&bytes, &path);
        atomic_write_600(&path, bytes).context("write rolling session-token.json")?;
        if let Some(revoked) = revoked_by_stamp(
            replaced.as_ref(),
            sidecar
                .claude_ai_oauth
                .as_ref()
                .map_or("", |o| o.access_token.as_str()),
        ) {
            crate::runtime::note_revoked_rolling_bearer(name, revoked);
        }
        Ok(())
    })
}

/// The refresh-less projection of a usage chain — the EXACT content a rolling
/// stamp writes: the chain's bearer, scopes, plan stamp, and rate-limit tier
/// with the refresh token dropped. One constructor, so the pre-stamp
/// classification (`roll_from_stored_chain`'s `GrantUnusable` verdict) and the
/// stamp itself can never drift apart on what "rolled" means.
pub(crate) fn rolling_projection(chain: &crate::profile::OAuthToken) -> crate::profile::OAuthToken {
    let mut rolled = crate::profile::OAuthToken {
        access_token: chain.access_token.clone(),
        refresh_token: None,
        expires_at: chain.expires_at,
        scopes: chain.scopes.clone(),
        subscription_type: chain.subscription_type.clone(),
        // A fresh mint from clauth's own chain, not a rewrite over a prior
        // store, so it starts with no outside-written keys to keep. Claude
        // Code adds its own on its first save into the sidecar, and the
        // rolling re-stamp replaces them until that next save. The one key
        // carried over is the rate-limit tier: Claude Code reads it at startup
        // (#78), so a bearer without it runs as an untiered account.
        ..crate::profile::OAuthToken::default_extra()
    };
    if let Some(tier) = chain.rate_limit_tier() {
        rolled.set_rate_limit_tier(tier.to_string());
    }
    rolled
}

/// Copy a genuine static mint aside to `session-token.static.json` before the
/// roll overwrites it. Idempotent across rolls: once preserved, later sidecar
/// contents are rolling values and touch nothing. A live backup stands unless
/// the sidecar holds a genuinely FRESHER mint (a later stamped expiry — the
/// shape only an explicit re-mint produces), which replaces it; a sidecar
/// that is absent or holds a rolling/mis-filled value has no mint to
/// preserve. Callers hold the state flock.
fn preserve_static_mint(name: &ProfileName) -> Result<()> {
    let dir = profile_dir(name)?;
    let sidecar = dir.join("session-token.json");
    let backup = dir.join("session-token.static.json");
    // ONE read backs both the decision and the bytes written. Reading twice
    // let a mis-fill land in between, so a rotating pair could be validated as
    // absent and then snapshotted as "the mint".
    //
    // Only NotFound reads as "no mint to preserve". Any other read failure is
    // LOUD and aborts the caller's roll: this function's verdict decides
    // whether `stamp_rolling_token` may overwrite the sidecar, and a transient
    // `EIO`/`EACCES` swallowed here would destroy a genuine mint with no
    // backup written and nothing left for `clauth static-token` to restore —
    // the one direction that is unrecoverable.
    let raw = match std::fs::read(&sidecar) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("read session-token.json before overwriting it"),
    };
    // Parse failures stay quiet by design: bytes that don't hold a login have
    // no mint to preserve (`session_token_status` disengages the split on the
    // same read), and preserving them as "the mint" would make the degrade
    // ladder restore garbage.
    let Ok(creds) = serde_json::from_slice::<ClaudeCredentials>(&raw) else {
        return Ok(());
    };
    let Some(oauth) = creds.claude_ai_oauth.as_ref() else {
        return Ok(());
    };
    // Exactly one kind is worth keeping. A mint is preserved whatever its
    // remaining life (under the old horizon heuristic a mint in its final
    // month was destroyed with nothing kept, precisely when a backup was about
    // to matter most); a rolling bearer is never snapshotted whatever its
    // stamped expiry; and a mis-fill classifies as itself — the classifier's
    // refresh-token arm, not a sibling check here — so a rotating pair can
    // never become "the mint" either.
    if sidecar_kind_of(oauth) != SidecarKind::Mint {
        return Ok(());
    }
    // Whether the slot's current holder stands. A LIVE backup whose stamped
    // expiry is AT LEAST the sidecar mint's stands (idempotence: rolls after
    // the first change nothing); anything else is REPLACED by the mint about
    // to be superseded. Two failure shapes taught this rule its two halves:
    // a DEAD file left in the slot permanently blocked every future mint from
    // being preserved (re-mint, re-arm, and the fresh mint was destroyed on
    // the next roll with only the dead backup left to restore) — and a live
    // but OLDER backup did the same thing one notch subtler: with the flag
    // off, `clauth login --setup-token` writes the sidecar alone, so the
    // fresh year-scale mint sat only there, and "an existing backup is never
    // replaced" let the next roll destroy it while preserving the stale one.
    // Liveness comes from [`classify_backup_bytes`], the SAME rule every
    // restore path reads the file with; the freshness comparison treats a
    // missing expiry stamp as unbounded. Read errors other than NotFound are
    // loud, same rule as the sidecar read above.
    let sidecar_exp = oauth.expires_at;
    match std::fs::read(&backup) {
        Ok(bytes) => {
            let now = crate::usage::now_ms() as i64;
            let stands = matches!(classify_backup_bytes(&bytes, now), BackupVerdict::LiveMint)
                && serde_json::from_slice::<ClaudeCredentials>(&bytes)
                    .ok()
                    .and_then(|c| c.claude_ai_oauth)
                    .is_some_and(|held| match (held.expires_at, sidecar_exp) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(held_exp), Some(new_exp)) => held_exp >= new_exp,
                    });
            if stands {
                return Ok(());
            }
            // A displaced holder that never was a mint is EVIDENCE (whatever
            // wrote it, the disposal rule matches `live_backup_bytes`); a
            // displaced dead or stale mint is just a superseded credential
            // and is overwritten in place.
            if matches!(classify_backup_bytes(&bytes, now), BackupVerdict::NoMint) {
                quarantine_file_locked(name, &backup, "session-token.static.json")?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).context("read session-token.static.json before replacing it"),
    }
    atomic_write_600(&backup, raw).context("write session-token.static.json")
}

/// CLA-ROLL: capture a fresh mint into the sidecar AND stamp it as the static
/// backup, in ONE state-flock section from the SAME serialized bytes — the
/// re-mint path on a rolling-token profile. A two-step (write sidecar, then
/// read it back into the backup) leaves a window where a concurrent rotation
/// roll replaces the mint with an hours-horizon token that then gets
/// snapshotted as "the mint", which a later restore would then install as a
/// dead credential. Returns the stamped expiry like [`write_session_token`],
/// and refuses a proxy account the same way.
pub(crate) fn write_session_token_with_backup(
    name: &ProfileName,
    token: &str,
    now_ms: i64,
) -> Result<i64> {
    let expires_at = now_ms + SETUP_TOKEN_ASSUMED_LIFETIME_MS;
    let sidecar = ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at: Some(expires_at),
            scopes: Some(SETUP_TOKEN_SCOPES.iter().map(|s| s.to_string()).collect()),
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    let bytes = serde_json::to_vec_pretty(&sidecar).context("serialize session token")?;
    let dir = profile_dir(name)?;
    let plan = with_state_lock(|_held| {
        crate::actions::refuse_relogin_off_proxy(name)?;
        let plan = setup_token_plan(name, Some(token));
        // As in `write_session_token`: what the live file holds beside the
        // bearer this replaces is saved before it stops matching.
        sync_live_extra_into_install_source(name);
        // Both files from the SAME bytes, the sidecar's non-login keys
        // included: the backup is this account's own file too, and the roll's
        // `preserve_static_mint` already copies the sidecar into it raw.
        let sidecar = dir.join("session-token.json");
        let bytes = keep_non_login_in_sidecar(&bytes, &sidecar);
        atomic_write_600(&sidecar, &bytes).context("write session-token.json")?;
        // As in `write_session_token`: the readings go once the sidecar holds
        // the new token.
        forget_disk_plan(name, plan);
        atomic_write_600(&dir.join("session-token.static.json"), &bytes)
            .context("write session-token.static.json")?;
        Ok(plan)
    })?;
    note_forget_plan(name, plan);
    Ok(expires_at)
}

/// What [`heal_misfilled_sidecar`] found — distinguished because the caller
/// acts differently on each, and one `false` folding them made the install
/// gate send a sidecar a concurrent repair had already fixed down the vanilla
/// path, and its log claim "no static backup exists" cover a backup that was
/// sitting right there, expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HealOutcome {
    /// Evidence quarantined, preserved mint restored over the pair.
    Healed,
    /// Re-checked under the lock and the sidecar is not mis-filled — a
    /// concurrent repair (or whatever writes the sidecar) beat us. Nothing to
    /// heal; the sidecar's current content decides what happens next.
    NotMisfilled,
    /// The sidecar IS mis-filled and no live mint backup exists to restore:
    /// absent, expired, or not a mint at all ([`live_backup_bytes`] logged
    /// which). The split stays disengaged until an operator re-captures.
    NoLiveBackup,
    /// Read under the lock, `config.toml` claims or may claim a proxy account
    /// ([`crate::profile::stored_proxy_claim_failing_closed`]): its sidecar is
    /// never written, so nothing was healed.
    ProxyClaimed,
}

/// CLA-ROLL: heal a mis-filled sidecar on a rolling-token profile — quarantine
/// the evidence (the profile's own `quarantine/` dir), restore the preserved
/// static mint over it.
pub(crate) fn heal_misfilled_sidecar(name: &ProfileName) -> Result<HealOutcome> {
    heal_misfilled_sidecar_synced(name, || {})
}

/// The injected closure runs immediately before the state flock is taken — a
/// sync point for the regression test that lands a proxy record after the
/// caller's lock-free claim read, so "the hold's read decides" is pinned by
/// construction. Production passes a no-op.
fn heal_misfilled_sidecar_synced(
    name: &ProfileName,
    pre_hold: impl FnOnce(),
) -> Result<HealOutcome> {
    let dir = profile_dir(name)?;
    let sidecar = dir.join("session-token.json");
    let backup = dir.join("session-token.static.json");
    pre_hold();
    let (outcome, plan) = with_state_lock(|_held| {
        // The proxy record's writers take this flock, so a claim read here
        // cannot miss one landing after the caller's own read.
        if crate::profile::stored_proxy_claim_failing_closed(name)
            != crate::profile::ProxyClaim::None
        {
            return Ok((HealOutcome::ProxyClaimed, ForgetPlan::default()));
        }
        if !matches!(
            session_token_status(name),
            Some(SessionTokenStatus::NotLongLived)
        ) {
            return Ok((HealOutcome::NotMisfilled, ForgetPlan::default()));
        }
        // The clock gate matters here too: healing a mis-fill by installing an
        // EXPIRED mint trades a disengaged-but-working vanilla posture for a
        // credential that signs sessions out on first use. No live backup →
        // the mis-fill stays, loudly, exactly as if there were no backup.
        let Some(bytes) = live_backup_bytes(name, &backup)? else {
            return Ok((HealOutcome::NoLiveBackup, ForgetPlan::default()));
        };
        // Without a pair the mint is the OAuth half's identity, so putting it
        // back forgets what the mis-fill's identity read, as a re-mint does.
        let plan = setup_token_plan(name, mint_token(&bytes).as_deref());
        // A mis-fill is never installed, so the live file holds the login of
        // `credentials.json`, which stops being installed once the mint is
        // back: what the live file holds beside it is saved there first.
        sync_live_extra_into_install_source(name);
        // The backup goes back whole and nothing of the mis-fill joins it: the
        // keys beside a mis-filled login can be another account's (its org id,
        // device token, gateway), and they are evidence, quarantined with it.
        quarantine_file_locked(name, &sidecar, "session-token.json")?;
        atomic_write_600(&sidecar, bytes).context("restore session-token.json")?;
        // As in `write_session_token`: the readings go once the mint is back.
        forget_disk_plan(name, plan);
        std::fs::remove_file(&backup).context("remove consumed static backup")?;
        Ok((HealOutcome::Healed, plan))
    })?;
    note_forget_plan(name, plan);
    Ok(outcome)
}

/// The access token a preserved mint's bytes hold, for the forget plan of a
/// writer that puts it back.
fn mint_token(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<ClaudeCredentials>(bytes)
        .ok()?
        .access_token()
        .map(str::to_string)
}

/// CLA-ROLL: quarantine a mis-filled sidecar and REMOVE it (leaving the
/// sidecar absent) — the CLI `clauth rolling-token <p>` pre-clear, where overwriting
/// is explicit operator intent but the evidence still goes to quarantine
/// first. `Ok(true)` when a mis-fill was cleared.
pub(crate) fn quarantine_misfilled_sidecar(name: &ProfileName) -> Result<bool> {
    let dir = profile_dir(name)?;
    let sidecar = dir.join("session-token.json");
    with_state_lock(|_held| {
        if !matches!(
            session_token_status(name),
            Some(SessionTokenStatus::NotLongLived)
        ) {
            return Ok(false);
        }
        quarantine_file_locked(name, &sidecar, "session-token.json")?;
        std::fs::remove_file(&sidecar).context("remove mis-filled session-token.json")?;
        Ok(true)
    })
}

/// Copy a credential file's bytes into the profile's own `quarantine/` dir
/// before the caller overwrites or removes it — timestamp + sequence, suffixed
/// with the quarantined file's basename, so the evidence of whatever
/// mis-filled it survives the repair. Callers hold the state flock.
fn quarantine_file_locked(name: &ProfileName, path: &Path, suffix: &str) -> Result<()> {
    let bytes = std::fs::read(path).context("read credential file for quarantine")?;
    // UNDER THE PROFILE, not a global `~/.clauth/quarantine/`. What lands here
    // can be a rotating pair — that is what makes a sidecar a mis-fill — and
    // a global dir means `clauth delete <name>` leaves that profile's refresh
    // tokens on disk after removing everything else it owns. Here
    // `delete_profile`'s existing `remove_dir_all` sweeps it with the rest, and
    // the profile name stops being part of a filename that has to be parsed
    // back out.
    //
    // NOT `create_dir_all`: it would land 0755 at the usual umask.
    // `atomic_write_600` below `mkdir_700`s a missing parent for exactly this.
    let dir = profile_dir(name)?.join("quarantine");
    static QUARANTINE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = QUARANTINE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dest = dir.join(format!("{}-{seq:04}.{suffix}", crate::usage::now_ms()));
    atomic_write_600(&dest, bytes).context("write quarantined credential file")
}

/// CLA-ROLL: best-effort arming at session start (`clauth start` resolves its
/// credentials through [`install_source_path`], never `ensure_installable`) —
/// a rolling-token profile whose sidecar is absent or stale is stamped from the
/// DISK-loaded chain when comfortably live, so a session launched inside an
/// arming window never copies the rotating pair. A stamp of the active
/// account's sidecar goes on to the live slots
/// ([`carry_stamp_to_live_slots`]). Never touches a
/// NotLongLived mis-fill, never
/// spends a refresh, and never fails the caller — a stamping hiccup must not
/// block a session start (the vanilla fallback still works; the daemon heals
/// the sidecar on its next rotation).
pub(crate) fn arm_rolling_from_disk(name: &ProfileName) {
    arm_rolling_from_disk_synced(name, || {});
}

/// The injected closure runs after the pre-guard pre-filter and immediately
/// before `RotationGuard::acquire` — a sync point for the regression test that
/// holds the guard while this thread parks, so "the write uses the post-guard
/// re-read" is pinned by construction rather than by a sleep long enough to
/// probably lose a race. Production passes a no-op.
fn arm_rolling_from_disk_synced(name: &ProfileName, pre_guard_done: impl FnOnce()) {
    // A CHEAP PRE-FILTER on a pre-guard read — it decides only whether this is
    // worth serializing for, never what gets written.
    if !rolling_stamp_due(name) {
        return;
    }
    pre_guard_done();
    // `RotationGuard::acquire` BLOCKS on the flock, so arriving at the `else`
    // is a filesystem or permissions problem under `~/.clauth`, not contention:
    // the ordinary interleaving is that we WAIT here while the daemon's
    // rotation lands, and only then proceed.
    let guard = match crate::runtime::RotationGuard::acquire(name) {
        Ok(guard) => guard,
        Err(e) => {
            // `acquire` BLOCKS, so failing is a filesystem or permissions
            // fault under ~/.clauth, never contention — the one situation an
            // operator has to hear about, because every later arming attempt
            // fails the same way.
            crate::logline::logline!(
                "clauth: start-time rolling-token arming for '{name}' skipped (rotation lock: {e:#})"
            );
            return;
        }
    };
    // A `[proxy]` record that landed while this thread parked stops the leg
    // before anything of the account moves: a waiting stage stays a stage.
    match crate::profile::load_profile(name) {
        Ok(fresh) if fresh.spends_oauth_chain() => {}
        Ok(_) => return,
        Err(e) => {
            crate::logline::logline!(
                "clauth: start-time rolling-token arming for '{name}' skipped (post-guard profile re-read failed: {e:#})"
            );
            return;
        }
    }
    // The stamp below reads the stored chain: a staged pair lands first.
    if let Err(refused) = crate::oauth::land_stage_for_install(name, &guard) {
        crate::logline::logline!(
            "clauth: start-time rolling-token arming for '{name}' skipped ({})",
            refused.text_with_status()
        );
        return;
    }
    // So the token the pre-filter judged is now potentially the one that
    // rotation just superseded. Re-read under the guard and stamp from THAT —
    // the same rule `oauth.rs` states for the refresher: a pre-guard snapshot
    // can go stale the moment a sibling rotation runs, and the value it would
    // install here is a bearer with less life than the sidecar it replaces (or,
    // if a refresh invalidates its predecessor, a dead one with no refresh path
    // behind it).
    let fresh = match crate::profile::load_profile(name) {
        Ok(fresh) => fresh,
        Err(e) => {
            crate::logline::logline!(
                "clauth: start-time rolling-token arming for '{name}' skipped (post-guard profile re-read failed: {e:#})"
            );
            return;
        }
    };
    // The FLAG is part of that re-read: a `static-token --clear` can hold this
    // same guard, disarm the profile, take the sidecar and the preserved mint,
    // and release — all while this thread parks. Stamping from the pre-guard
    // routing would land a fresh rolling bearer on the profile the operator
    // just cleared, with the flag now off so nothing ever re-stamps it: a
    // dies-in-hours credential with no exit. The record is checked again: its
    // writer takes no rotation guard, so it can land during the landing.
    if !fresh.rolling_token || !fresh.spends_oauth_chain() {
        return;
    }
    let Some(oauth) = fresh
        .credentials
        .as_ref()
        .and_then(|c| c.claude_ai_oauth.as_ref())
    else {
        return;
    };
    // The clock is re-taken with the state: `acquire` can block for a full
    // rotation round trip, and judging post-guard freshness against the
    // pre-guard `now` biases toward "fresh" by exactly that wait.
    let now = crate::usage::now_ms() as i64;
    // Re-check the freshness gate too: the rotation we waited for may have
    // already re-stamped the sidecar through the rotation hook, in which case
    // there is nothing left to do and no reason to write.
    if matches!(
        session_token_status(name),
        Some(SessionTokenStatus::LongLived(exp)) if exp.is_none_or(|e| now + ROLLING_ARM_GRACE_MS < e)
    ) {
        return;
    }
    // And the chain-staleness gate: the pre-guard pass proved a comfortable
    // chain existed THEN. The chain re-read under the guard is the one about
    // to be stamped, and stamping a bearer already inside the grace window
    // installs a token with less life than a session can rely on — the
    // daemon's guarded refresh owns that case.
    if oauth
        .expires_at
        .is_none_or(|e| now + ROLLING_ARM_GRACE_MS >= e)
    {
        return;
    }
    // What the live slots of the active account hold until the carry below.
    let replaced = install_source_bearer(name);
    if let Err(e) = stamp_rolling_token(name, oauth) {
        crate::logline::logline!(
            "clauth: start-time rolling-token arming for '{name}' failed: {e:#}"
        );
        return;
    }
    // The daemon's re-stamp leg finds this sidecar fresh and carries nothing.
    carry_stamp_to_live_slots(name, replaced.as_deref(), &guard);
}

/// How much life a sidecar must have left to need no stamp, and a stored login
/// to be stamped from.
const ROLLING_ARM_GRACE_MS: i64 = 30 * 60 * 1000;

/// Whether [`arm_rolling_from_disk`] has a stamp to make for `name`: a
/// rolling-token account whose sidecar is absent or stale over a comfortably
/// live stored login.
fn rolling_stamp_due(name: &ProfileName) -> bool {
    let profile = match crate::profile::load_profile(name) {
        Ok(profile) => profile,
        Err(e) => {
            // Loud, not a bare return: never-fail-the-start is the contract,
            // but a session that silently runs on the rotating pair because
            // ~/.clauth could not be read is the failure the arming exists to
            // prevent, and it deserves a trace.
            crate::logline::logline!(
                "clauth: start-time rolling-token arming for '{name}' skipped (could not load the profile: {e:#}); the session runs on whatever the sidecar holds"
            );
            return false;
        }
    };
    if !profile.rolling_token || !profile.spends_oauth_chain() {
        return false;
    }
    let comfortable_until = crate::usage::now_ms() as i64 + ROLLING_ARM_GRACE_MS;
    let sidecar_due = match session_token_status(name) {
        // Mis-fill: evidence stays; NotLongLived semantics apply elsewhere.
        Some(SessionTokenStatus::NotLongLived) => false,
        // A comfortably live rolling token (or a healthy mint) needs nothing.
        Some(SessionTokenStatus::LongLived(exp)) => exp.is_some_and(|e| e <= comfortable_until),
        None => true,
    };
    // A stale chain is stamped by the daemon's guarded refresh.
    sidecar_due
        && profile
            .credentials
            .as_ref()
            .and_then(|c| c.claude_ai_oauth.as_ref()?.expires_at)
            .is_some_and(|e| comfortable_until < e)
}

/// The access token in the file a switch onto `name` installs
/// ([`install_source_path`]): what `name`'s live slots hold until something
/// writes that file again.
fn install_source_bearer(name: &ProfileName) -> Option<String> {
    let path = install_source_path(name).ok()?;
    let held = read_json_file::<ClaudeCredentials>(&path).ok()?;
    held.access_token().map(str::to_string)
}

/// The login a re-login replaced. The live slots hold it until the relink that
/// follows, and no store holds it any more, so that relink can tell by this
/// alone whose the keys beside it are, and that it is no unsaved login.
pub(crate) struct ReplacedLogin {
    /// The bearer the install source held.
    access: String,
    /// The refresh token `credentials.json` held, `None` where nobody confirmed
    /// that the new login takes its place: a live slot then holds that login's
    /// only copy.
    superseded: Option<String>,
    /// Whether the keys beside it stay with the new login.
    keeps_keys: bool,
}

impl ReplacedLogin {
    /// The login `name` has now, read before a re-login writes over it.
    pub(crate) fn before(name: &ProfileName) -> Option<Self> {
        Some(Self {
            access: install_source_bearer(name)?,
            superseded: crate::profile::stored_credentials(name)
                .and_then(|stored| stored.refresh_token().map(str::to_string))
                .filter(|refresh| !refresh.is_empty()),
            keeps_keys: false,
        })
    }

    /// This login once the re-login has stored its own: `restamped` is
    /// [`stamp_rolling_token_after_login`]'s answer, `same_account` whether the
    /// new login is proven the same account's, `confirmed` whether the user
    /// agreed that it replaces this one. The keys beside it stay with a login
    /// of the same account, and with any login over a sidecar, where every
    /// stamp keeps them. `None` where neither holds that would let the relink
    /// treat it as replaced.
    pub(crate) fn replaced_by(
        self,
        restamped: bool,
        same_account: bool,
        confirmed: bool,
    ) -> Option<Self> {
        (restamped || confirmed).then(|| Self {
            superseded: self.superseded.filter(|_| confirmed),
            keeps_keys: restamped || same_account,
            ..self
        })
    }

    /// Whether `slot` still holds this login.
    fn is_in(&self, slot: &serde_json::Value) -> bool {
        login_access_token(slot) == Some(self.access.as_str()) || self.is_superseded_in(slot)
    }

    /// Whether `slot` still holds this login, and the keys beside it stay.
    #[cfg(target_os = "macos")]
    pub(crate) fn keeps_keys_in(&self, slot: &serde_json::Value) -> bool {
        self.keeps_keys && self.is_in(slot)
    }

    /// Whether `slot` holds this login as the pair the re-login took out of
    /// `credentials.json`, which its refresh token alone names.
    fn is_superseded_in(&self, slot: &serde_json::Value) -> bool {
        self.superseded.is_some() && login_refresh_token(slot) == self.superseded.as_deref()
    }
}

/// Stamp `profile`'s sidecar from the login a re-login just stored, so a
/// rolling account installs the new bearer and not the one that login
/// replaced. A no-op on an account that rolls nothing, on a mis-filled sidecar,
/// whose bytes are evidence, and for a login already expired, which the
/// daemon's guarded refresh stamps from. A failed stamp is one line: the login
/// is saved, and a later stamp retries. The caller holds the state flock its
/// store write ran in, so no rotation's stamp lands between the two.
///
/// Whether it stamped over a sidecar the account already ran on. With none
/// there, or none stamped, the live slots held the stored pair or still hold
/// the install source's login.
pub(crate) fn stamp_rolling_token_after_login(profile: &Profile) -> bool {
    let name = &profile.name;
    if !profile.rolling_token || !profile.spends_oauth_chain() {
        return false;
    }
    let sidecar = session_token_status(name);
    if matches!(sidecar, Some(SessionTokenStatus::NotLongLived)) {
        return false;
    }
    let Some(oauth) = profile
        .credentials
        .as_ref()
        .and_then(|creds| creds.claude_ai_oauth.as_ref())
    else {
        return false;
    };
    let now = crate::usage::now_ms() as i64;
    if oauth.expires_at.is_none_or(|expires_at| expires_at <= now) {
        return false;
    }
    if let Err(e) = stamp_rolling_token(name, oauth) {
        logline!(
            "clauth: saved the new login for '{name}' but saving session-token.json failed: {e:#}"
        );
        return false;
    }
    sidecar.is_some()
}

/// How much life a backup must keep to be worth restoring. Claude Code starts
/// refreshing a credential once it is inside FIVE minutes of expiry, and a
/// refresh-less mint cannot answer that — a backup restored with less life
/// than CC's own threshold lands in a client already trying to refresh it,
/// consuming the backup only to sign the session out moments later.
pub(crate) const BACKUP_EXPIRY_GRACE_MS: i64 = 5 * 60 * 1000;

/// What preserved-backup bytes hold — THE one rule every consumer of
/// `session-token.static.json` shares. [`preserve_static_mint`]'s
/// keep-or-replace guard and [`live_backup_bytes`]'s restore verdict read the
/// same file, and two hand-rolled checks let a shape one side treated as live
/// and the other as dead fall between them: a parseable file with no
/// `claudeAiOauth` block restored as "the mint", after which
/// `has_session_token` went false and sessions got the rotating pair.
enum BackupVerdict {
    /// A genuine mint with life left. No stamped expiry reads as alive — the
    /// writers always stamp one, but a hand-placed mint without a clock is
    /// still a mint.
    LiveMint,
    /// A genuine mint whose stamped `expiresAt` is inside
    /// [`BACKUP_EXPIRY_GRACE_MS`] of now.
    Expired,
    /// Not a mint: unparseable bytes, no `claudeAiOauth` block, or content
    /// that classifies as anything but a mint ([`sidecar_kind_of`]) — a
    /// rotating pair or a rolling bearer must never be restorable as "the
    /// mint", whatever wrote it into the slot.
    NoMint,
}

fn classify_backup_bytes(bytes: &[u8], now: i64) -> BackupVerdict {
    let Ok(creds) = serde_json::from_slice::<ClaudeCredentials>(bytes) else {
        return BackupVerdict::NoMint;
    };
    let Some(oauth) = creds.claude_ai_oauth else {
        return BackupVerdict::NoMint;
    };
    if sidecar_kind_of(&oauth) != SidecarKind::Mint {
        return BackupVerdict::NoMint;
    }
    if oauth
        .expires_at
        .is_some_and(|exp| exp <= now + BACKUP_EXPIRY_GRACE_MS)
    {
        BackupVerdict::Expired
    } else {
        BackupVerdict::LiveMint
    }
}

/// The preserved backup's bytes — IF it still holds a live mint. `Ok(None)`
/// otherwise, with the file's fate depending on what it holds:
///
///   * absent → nothing to do;
///   * a mint aged past its stamped `expiresAt` → left on disk as evidence
///     (restoring it installs a credential that signs every session out on
///     first use — the Incident C shape — and CONSUMING the backup to do it
///     also destroys whatever life the sidecar's current bearer has left);
///   * not a mint at all → QUARANTINED to the profile's `quarantine/` dir and
///     the slot cleared. A slot-holder that can never restore is worse than an
///     empty slot: `clauth static-token` flips the flag off before it reads
///     the file, so a permanent error here left the operator's prescribed
///     re-mint running with the flag off — the no-backup write path — and the
///     file survived to fail the next attempt identically.
///
/// Read failures are loud: this file is the mint's only other copy, and
/// "could not read it" must never be reported as "it does not exist". Callers
/// hold the state flock (the quarantine move needs it).
fn live_backup_bytes(name: &ProfileName, backup: &Path) -> Result<Option<Vec<u8>>> {
    let bytes = match std::fs::read(backup) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("read session-token.static.json"),
    };
    match classify_backup_bytes(&bytes, crate::usage::now_ms() as i64) {
        BackupVerdict::LiveMint => Ok(Some(bytes)),
        BackupVerdict::Expired => {
            crate::logline::logline!(
                "clauth: '{name}' preserved static mint has itself expired. Not restoring it. \
                 Re-mint with `clauth login {name} --setup-token`"
            );
            Ok(None)
        }
        BackupVerdict::NoMint => {
            quarantine_file_locked(name, backup, "session-token.static.json")?;
            std::fs::remove_file(backup).context("remove quarantined static backup")?;
            crate::logline::logline!(
                "clauth: '{name}' preserved static backup does not hold a mint. Quarantined \
                 under the profile's quarantine/ dir. Re-mint with \
                 `clauth login {name} --setup-token`"
            );
            Ok(None)
        }
    }
}

/// Restore the preserved static mint over the rolling sidecar (the rolling token switched off, or
/// the usage chain died terminally). `Ok(true)` when a backup existed and was
/// restored; `Ok(false)` when there was nothing to restore (the sidecar is
/// left as-is — a last rolling token keeps serving until its real expiry).
pub(crate) fn restore_static_mint(name: &ProfileName) -> Result<bool> {
    let dir = profile_dir(name)?;
    let backup = dir.join("session-token.static.json");
    let sidecar = dir.join("session-token.json");
    let plan = with_state_lock(|_held| {
        let Some(bytes) = live_backup_bytes(name, &backup)? else {
            return Ok(None);
        };
        // Without a pair the sidecar's token is the OAuth half's identity, so
        // putting the mint back forgets the rolling token's readings, as a
        // re-mint does.
        let plan = setup_token_plan(name, mint_token(&bytes).as_deref());
        // What the live file holds beside the login this replaces stops
        // matching once the mint is back, so it is saved first, into the
        // install source: the sidecar's bearer, or over a mis-fill (quarantined
        // below, never written into) `credentials.json`, where it waits, since
        // the keep takes nothing there.
        sync_live_extra_into_install_source(name);
        // A mis-filled sidecar about to be overwritten is EVIDENCE, exactly
        // as it is on the heal and CLI pre-clear paths — this was the one
        // repair that destroyed the rotating pair silently instead of moving
        // it aside first.
        if matches!(
            session_token_status(name),
            Some(SessionTokenStatus::NotLongLived)
        ) {
            quarantine_file_locked(name, &sidecar, "session-token.json")?;
        }
        // Over a mis-fill this keeps nothing, like the heal. A mis-fill is a
        // login that parses as a rotating pair; a sidecar whose login does not
        // parse is not recognised as one, here or by the quarantine above, and
        // its keys are kept like the account's own. Over this account's
        // own rolling bearer it keeps the bearer's non-login keys over the
        // backup's: the backup is the sidecar as the first roll or the last
        // re-mint found it, and every sync since landed in the sidecar, so the
        // sidecar's copy is the newer one. Ceiling: a key the backup holds and
        // the sidecar lost comes back with the backup.
        let bytes = keep_non_login_in_sidecar(&bytes, &sidecar);
        atomic_write_600(&sidecar, bytes).context("restore session-token.json")?;
        // As in `write_session_token`: the readings go once the mint is back.
        forget_disk_plan(name, plan);
        std::fs::remove_file(&backup).context("remove consumed static backup")?;
        Ok(Some(plan))
    })?;
    if let Some(plan) = plan {
        note_forget_plan(name, plan);
    }
    Ok(plan.is_some())
}

/// CLA-ROLL: what the sidecar holds right now, with the token behind it, for
/// the arming report and every rendering surface. `None` when there is no
/// readable sidecar at all.
///
/// The kind comes from [`sidecar_kind_of`] — the same exact classification
/// every other reader uses — so the CLI can tell "armed a rolling bearer" from
/// "the gate degraded and left the mint in place", two outcomes that both
/// arrive as `AuthGate::Ready` and both leave `has_session_token` true. A
/// mis-fill comes back as [`SidecarKind::Misfilled`], never laundered into
/// `Rolling` by its chain-shaped scopes — the state agrees with
/// [`session_token_status`]'s `NotLongLived` on the same bytes.
pub(crate) fn sidecar_summary(
    name: &ProfileName,
) -> Option<(SidecarKind, crate::profile::OAuthToken)> {
    let path = profile_dir(name).ok()?.join("session-token.json");
    let creds = read_json_file::<ClaudeCredentials>(&path).ok()?;
    let oauth = creds.claude_ai_oauth?;
    Some((sidecar_kind_of(&oauth), oauth))
}

/// CLA-ROLL: whether a rolling sidecar's bearer has fallen behind its usage
/// chain: the sidecar classifies as a rolling bearer, the chain holds a
/// rotating pair whose access token is still live at `now`, and the two
/// access tokens differ. Every stamp copies the
/// chain's access token, so after any landed rotation they are equal; a
/// difference means the chain rotated without the stamp reaching the sidecar,
/// and the server revoked the bearer the sidecar still serves. PURE.
pub(crate) fn rolling_bearer_behind_chain(
    sidecar: &crate::profile::OAuthToken,
    chain: &crate::profile::OAuthToken,
    now: i64,
) -> bool {
    sidecar_kind_of(sidecar) == SidecarKind::Rolling
        && chain.refresh_token.is_some()
        && chain.expires_at.is_some_and(|exp| exp > now)
        && !chain.access_token.is_empty()
        && sidecar.access_token != chain.access_token
}

/// The rolling bearer a stamp writing `stamped` revoked: the one it replaced
/// (`replaced`, the sidecar's block before the write), when that was a rolling
/// bearer clauth wrote ([`SidecarKind::Rolling`]) and differs from the new
/// one. A mint, a mis-fill, an absent sidecar or an unchanged bearer yields
/// `None`: nothing a session can hold a copy of was revoked by this stamp.
/// PURE.
pub(crate) fn revoked_by_stamp(
    replaced: Option<&crate::profile::OAuthToken>,
    stamped: &str,
) -> Option<String> {
    let replaced = replaced?;
    (sidecar_kind_of(replaced) == SidecarKind::Rolling
        && !replaced.access_token.is_empty()
        && replaced.access_token != stamped)
        .then(|| replaced.access_token.clone())
}

/// The item side of [`copied_bearer_repoint`]'s rule: whether the item's
/// `claudeAiOauth` is exactly `revoked` and refreshless ([`sidecar_kind_of`]
/// is not [`SidecarKind::Misfilled`], so `refreshToken: ""` counts as a
/// refresh token). An item failing this has nothing to re-point, now or
/// later. PURE.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS copied-bearer re-point; the rule is pinned on every platform"
    )
)]
pub(crate) fn item_holds_revoked(item: &serde_json::Value, revoked: &str) -> bool {
    if revoked.is_empty() {
        return false;
    }
    let Some(held) = item
        .get("claudeAiOauth")
        .and_then(|b| serde_json::from_value::<crate::profile::OAuthToken>(b.clone()).ok())
    else {
        return false;
    };
    held.access_token == revoked && sidecar_kind_of(&held) != SidecarKind::Misfilled
}

/// Whether a session's per-session Keychain item holds a copy of `revoked`,
/// the rolling bearer its member's last stamp replaced, and should take the
/// sidecar's current one. True only when the item holds that exact bearer
/// ([`item_holds_revoked`]), and the sidecar now holds a live rolling bearer
/// that differs from it and is not itself behind its chain
/// (`sidecar_behind_chain`, from [`rolling_sidecar_behind_chain`]). Matching
/// the exact revoked bearer, not any differing one, leaves alone a static
/// mint, another account's bearer and anything clauth did not write for this
/// member. PURE.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS copied-bearer re-point; the rule is pinned on every platform"
    )
)]
pub(crate) fn copied_bearer_repoint(
    item: &serde_json::Value,
    revoked: &str,
    sidecar: &serde_json::Value,
    now: i64,
    sidecar_behind_chain: bool,
) -> bool {
    if sidecar_behind_chain || !item_holds_revoked(item, revoked) {
        return false;
    }
    let Some(current) = sidecar
        .get("claudeAiOauth")
        .and_then(|b| serde_json::from_value::<crate::profile::OAuthToken>(b.clone()).ok())
    else {
        return false;
    };
    sidecar_kind_of(&current) == SidecarKind::Rolling
        && current.expires_at.is_some_and(|exp| exp > now)
        && !current.access_token.is_empty()
        && current.access_token != revoked
}

/// Replace `item`'s copied bearer with `sidecar`'s block when
/// [`copied_bearer_repoint`] holds, reporting whether it changed; every other
/// key of the item (`mcpOAuth` among them) is kept as it was. PURE.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS copied-bearer re-point; the rule is pinned on every platform"
    )
)]
pub(crate) fn repoint_copied_bearer(
    item: &mut serde_json::Value,
    revoked: &str,
    sidecar: &serde_json::Value,
    now: i64,
    sidecar_behind_chain: bool,
) -> bool {
    if !copied_bearer_repoint(item, revoked, sidecar, now, sidecar_behind_chain) {
        return false;
    }
    let (Some(obj), Some(block)) = (item.as_object_mut(), sidecar.get("claudeAiOauth")) else {
        return false;
    };
    obj.insert("claudeAiOauth".to_string(), block.clone());
    true
}

/// Whether `sidecar`, a member's `session-token.json` block, can stand in for
/// a stale copy right now: a live rolling bearer that is not behind its chain
/// (`sidecar_behind_chain`, from [`rolling_sidecar_behind_chain`]). The same
/// sidecar test [`copied_bearer_repoint`] makes before a write, checked early
/// so the stale-copy sweep reads no item it could not re-point. PURE.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS stale-copy sweep; the rule is pinned on every platform"
    )
)]
pub(crate) fn sidecar_can_replace_copy(
    sidecar: &crate::profile::OAuthToken,
    now: i64,
    sidecar_behind_chain: bool,
) -> bool {
    !sidecar_behind_chain
        && sidecar_kind_of(sidecar) == SidecarKind::Rolling
        && !sidecar.access_token.is_empty()
        && sidecar.expires_at.is_some_and(|exp| exp > now)
}

/// The bearer a live session's per-session item holds when it is a stale copy
/// of a member's rolling bearer that no queued stamp names, such as one an
/// earlier daemon, or a process that has since exited, re-stamped away. The
/// item's `claudeAiOauth` must classify as [`SidecarKind::Rolling`] (no
/// refresh token, not a mint), differ from the member's current `sidecar`
/// bearer, and be none of `foreign`, the other profiles' current sidecar and
/// chain bearers; the sidecar must pass [`sidecar_can_replace_copy`].
///
/// The caller vouches for where the copy came from: the session launched on
/// this member's sidecar and never ran on another member
/// (`runtime::row_copies_only_member_sidecar`), so a rolling bearer in its item
/// can only be one this member's sidecar held. That provenance, not "differs",
/// is what keeps a static mint, another account's login and anything clauth
/// did not write for this member out. PURE.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS stale-copy sweep; the rule is pinned on every platform"
    )
)]
pub(crate) fn stale_copied_bearer(
    item: &serde_json::Value,
    sidecar: &crate::profile::OAuthToken,
    now: i64,
    sidecar_behind_chain: bool,
    foreign: &[String],
) -> Option<String> {
    if !sidecar_can_replace_copy(sidecar, now, sidecar_behind_chain) {
        return None;
    }
    let held = item
        .get("claudeAiOauth")
        .and_then(|b| serde_json::from_value::<crate::profile::OAuthToken>(b.clone()).ok())?;
    (sidecar_kind_of(&held) == SidecarKind::Rolling
        && !held.access_token.is_empty()
        && held.access_token != sidecar.access_token
        && !foreign.contains(&held.access_token))
    .then_some(held.access_token)
}

/// [`rolling_bearer_behind_chain`] over `name`'s files on disk: the
/// `session-token.json` sidecar against the `credentials.json` chain, now.
/// Either one absent or unreadable reads `false`.
pub(crate) fn rolling_sidecar_behind_chain(name: &ProfileName) -> bool {
    let Ok(dir) = profile_dir(name) else {
        return false;
    };
    let read = |file: &str| {
        read_json_file::<ClaudeCredentials>(&dir.join(file))
            .ok()
            .and_then(|c| c.claude_ai_oauth)
    };
    match (read("session-token.json"), read("credentials.json")) {
        (Some(sidecar), Some(chain)) => {
            rolling_bearer_behind_chain(&sidecar, &chain, crate::usage::now_ms() as i64)
        }
        _ => false,
    }
}

/// The file a switch INSTALLS as the live login: the profile's
/// `session-token.json` when present ([`has_session_token`]), else its
/// `credentials.json` — which is exactly the pre-split behavior, so profiles
/// without the sidecar are byte-identical to before.
pub(crate) fn install_source_path(name: &ProfileName) -> Result<PathBuf> {
    let dir = profile_dir(name)?;
    // Content-aware, not a bare existence check (#53 review): a sidecar that
    // isn't genuinely long-lived must not become the install source — see
    // [`SessionTokenStatus::NotLongLived`].
    if has_session_token(name) {
        return Ok(dir.join("session-token.json"));
    }
    Ok(dir.join("credentials.json"))
}

/// Whether a switch to `name` would install an OAuth login once its long-lived
/// sidecar is gone: the `credentials.json` [`install_source_path`] falls back to.
///
/// Read off the FILE rather than `Profile::credentials`, because the file is what
/// the relink branches on. The clear paths (`clauth static-token --clear`, the
/// Setup tab's row) are refused only when clearing would strip a profile's last
/// credential — a stored piece with neither a login nor an api key behind it —
/// so an api-key profile clears fine and lands on an ABSENT install
/// source: the relink then removes the live slot and, on macOS, signs the Keychain
/// out. Their copy claimed a relink onto a stored OAuth login regardless, which is
/// why this exists rather than each surface guessing — a message derived from a
/// different fact than the action drifts from it silently.
pub(crate) fn has_stored_oauth_login(name: &ProfileName) -> bool {
    profile_dir(name).is_ok_and(|dir| dir.join("credentials.json").exists())
}

/// State of `~/.claude/.credentials.json` relative to a profile's stored credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkState {
    /// Symlink resolves to the profile's stored credentials, OR a regular file
    /// whose live OAuth access token matches the profile's stored one (macOS: Claude
    /// Code rewrites the file from the Keychain, replacing our symlink with an
    /// identical-content regular file — not divergence).
    LinkedTo,
    /// Path exists and its live credential differs from the profile's stored one —
    /// a genuine CC re-login / token rotation the user may want to capture.
    Diverged,
    /// Path does not exist.
    Missing,
}

pub(crate) fn classify_credentials_link(active: &ProfileName) -> Result<LinkState> {
    let link = claude_credentials_path()?;
    // CLA-SPLIT: the live slot is compared against what a switch INSTALLS —
    // for a session-token profile that's the static token, so a live slot
    // holding it classifies LinkedTo and the whole divergence machinery
    // stays dormant (a static token never rotates out from under us).
    let expected = install_source_path(active)?;
    classify_link_at(&link, &expected)
}

/// Classify a symlink at `link` against `expected`; canonical paths when resolvable.
pub(crate) fn classify_link_at(link: &Path, expected: &Path) -> Result<LinkState> {
    let meta = match link.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LinkState::Missing),
        Err(e) => return Err(e).context("failed to stat .credentials.json"),
    };
    if !meta.file_type().is_symlink() {
        // Not our symlink. On macOS, Claude Code rewrites ~/.claude/.credentials.json
        // as a regular-file mirror of the Keychain after every run, clobbering the
        // symlink we created. That is NOT divergence when the credential is unchanged
        // — only a genuine re-login / token rotation (different access token) is.
        // Compare content instead of trusting symlink identity so an ordinary switch
        // doesn't falsely prompt to capture credentials that already match the profile.
        return Ok(
            match (
                read_json_file::<ClaudeCredentials>(link),
                read_json_file::<ClaudeCredentials>(expected),
            ) {
                (Ok(live), Ok(stored))
                    if live.access_token().is_some_and(|t| !t.is_empty())
                        && live.access_token() == stored.access_token() =>
                {
                    LinkState::LinkedTo
                }
                _ => LinkState::Diverged,
            },
        );
    }
    let target = std::fs::read_link(link).context("failed to read .credentials.json link")?;
    if paths_equivalent(&target, expected) {
        Ok(LinkState::LinkedTo)
    } else {
        Ok(LinkState::Diverged)
    }
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    match (crate::canonical::identity(a), crate::canonical::identity(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The live slot's file-layer follower (#104): the Linux counterpart of the
/// macOS Keychain mirror. After a credential write changes what the live slot
/// should hold (a re-stamp, a rotation), a REGULAR-file live slot holding a
/// login clauth wrote is updated in place — Claude Code replaced the symlink
/// with a regular file (its temp+rename write), and without this the revoked
/// bearer keeps serving. A symlink needs nothing (the store write just
/// landed); `Missing` has nothing to write; a login clauth does not recognize
/// is left for the TUI — the same recognition gate as the Keychain mirror.
#[derive(Debug)]
pub(crate) enum LiveSlotFollow {
    /// The live login was one clauth wrote; the file now holds `incoming`.
    Followed,
    /// The live file holds a different login (a real CC re-login). Untouched.
    NotOurs,
    /// The live file exists but does not parse — possibly a mid-write login.
    /// Unlike the Keychain mirror (whose truncated bytes are almost always
    /// clauth's own cut-off write), clauth never writes this file
    /// non-atomically, so there is nothing of ours to heal. Untouched.
    /// Carries the position alone, never the values the parser would quote.
    Unreadable(Option<crate::format::ParsePosition>),
    /// No live file, or a live symlink (which follows the store write itself).
    Noop,
}

/// Follow `incoming` into a regular-file live slot when its login is one of
/// `candidates` (the bearer(s) clauth wrote or is replacing) or a logged-out
/// shell. The write replaces the `claudeAiOauth` block alone — every other
/// block (`mcpOAuth` included) survives, the file-layer `Keep::Everything`.
/// The write is atomic; callers hold their own locks, as with the mirror. The
/// recognize-then-write gap is the same accepted race the mirror carries: the
/// next poll's content check self-heals a lost interleaving with a publish.
pub(crate) fn follow_live_file_login(
    candidates: &[&str],
    incoming: &crate::profile::OAuthToken,
) -> Result<LiveSlotFollow> {
    let link = claude_credentials_path()?;
    let meta = match link.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LiveSlotFollow::Noop),
        Err(e) => return Err(e).context("failed to stat .credentials.json"),
    };
    if meta.file_type().is_symlink() {
        return Ok(LiveSlotFollow::Noop);
    }
    let bytes = std::fs::read(&link).context("failed to read .credentials.json")?;
    let live = match serde_json::from_slice::<ClaudeCredentials>(&bytes) {
        Ok(live) => live,
        Err(e) => {
            return Ok(LiveSlotFollow::Unreadable(
                crate::format::json_parse_position(&e),
            ));
        }
    };
    let recognized =
        live_login_is_empty(&live) || live.access_token().is_some_and(|t| candidates.contains(&t));
    if !recognized {
        return Ok(LiveSlotFollow::NotOurs);
    }
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        crate::format::parse_error(".credentials.json", crate::format::json_parse_position(&e))
    })?;
    value["claudeAiOauth"] =
        serde_json::to_value(incoming).context("failed to serialize the incoming login")?;
    atomic_write_600(
        &link,
        serde_json::to_vec(&value).context("failed to serialize .credentials.json")?,
    )
    .context("failed to follow the live login")?;
    Ok(LiveSlotFollow::Followed)
}

/// True when the profile has no stored credentials but the live path is a regular
/// file with a completed OAuth login — first login after blank profile creation.
/// clauth adopts this rather than treating it as divergence.
pub(crate) fn is_first_login(active: &ProfileName) -> Result<bool> {
    let link = claude_credentials_path()?;
    // CLA-SPLIT: a profile whose install source is its session token is never
    // "credential-less" — a live OAuth login must not be adopted over it.
    let expected = install_source_path(active)?;
    // A login another account already stores is that account's, never
    // `active`'s first: adopting it would put its chain in a second store.
    Ok(is_first_login_at(&link, &expected) && !live_login_saved_elsewhere(active))
}

/// Whether the live login's refresh token sits in the stored
/// `credentials.json` of a roster profile other than `active`: that login is
/// saved, so no unsaved-login gate guards it and no capture may copy it. Reads
/// the live file on every platform (on macOS, the Keychain mirror Claude Code
/// keeps there) and the stores without the state flock; a read that fails
/// answers "not saved", which keeps the gates armed.
pub(crate) fn live_login_saved_elsewhere(active: &ProfileName) -> bool {
    live_login_owner_elsewhere(active).is_some()
}

/// The account [`live_login_saved_elsewhere`] finds storing the live login.
pub(crate) fn live_login_owner_elsewhere(active: &ProfileName) -> Option<ProfileName> {
    let live = read_claude_credentials().ok()??;
    let store = profile_dir(active).ok()?.join("credentials.json");
    crate::profile::chain_holder_elsewhere(&store, &live)
        .ok()
        .flatten()
}

/// Path-based core of [`is_first_login`], split for testing. The OAuth check
/// rejects partial writes (e.g. `{}`) and a logged-out shell (blank tokens,
/// see [`live_login_is_empty`]) so adoption waits for a completed login —
/// otherwise a shell's `claudeAiOauth` block alone would pass, and adopting
/// it later strands `force_link_profile_credentials` with no install source
/// to relink, deleting the live file (and its unrelated `mcpOAuth`) outright.
fn is_first_login_at(link: &Path, expected: &Path) -> bool {
    if expected.exists() {
        return false;
    }
    let Ok(meta) = link.symlink_metadata() else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    std::fs::read(link)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ClaudeCredentials>(&bytes).ok())
        .is_some_and(|creds| !live_login_is_empty(&creds))
}

/// True when the live `.credentials.json` login is already saved in `active`'s
/// store — so the unsaved-credentials gates have nothing to protect and must
/// not defer a switch (or raise the divergence prompt) on it. Two ways to be
/// saved, one structural and one by content:
///
/// * The live slot is clauth's own symlink. CC writes a regular file; only a
///   switch symlinks the slot, so a symlink there points into a profile store
///   by construction — that login is saved whatever it resolves to, even if
///   the target is momentarily unreadable (a store file removed under a live
///   link).
/// * The live login's OAuth access token matches one of `active`'s stored
///   credential files (`credentials.json` or `session-token.json`). This is
///   the cross-platform half, and the one that matters on macOS: Claude Code
///   rewrites `~/.claude/.credentials.json` as a regular-file mirror of the
///   Keychain after every run, clobbering our symlink with an identical-content
///   regular file — `is_symlink()` then reads false, but the content is still
///   saved. On Windows the live slot is always a copy (no symlinks), so the
///   content half carries it there too — no unix-only footnote.
///
/// The `Diverged`-but-saved state this clears arises when a profile's INSTALL
/// SOURCE changes under the live slot: capturing a `setup-token` sidecar for
/// the ACTIVE profile flips [`install_source_path`] from `credentials.json` to
/// `session-token.json` ([`clear_session_token`] flips it back) while the live slot still
/// holds the previous source's content — a stale slot the next switch
/// re-installs, not an unsaved login. Both stores are checked because the flip
/// can leave the slot holding either the OAuth login or the static mint.
/// Without this exemption every unattended switch fails "unsaved credentials;
/// resolve in the TUI" until its retry TTL, and the TUI prompts about
/// credentials that are fully saved (observed live 2026-07-21 on the macOS
/// fork as a symlink; recurs there as a regular file after any CC session).
///
/// A third way: another account's store holds the live login's chain
/// ([`live_login_saved_elsewhere`]). It is saved there, and re-installing over
/// it loses nothing.
pub(crate) fn live_login_is_stored(active: &ProfileName) -> bool {
    live_login_in_own_store(active) || live_login_saved_elsewhere(active)
}

/// [`live_login_is_stored`]'s first two ways alone: clauth's own symlink, or
/// `active`'s own store holding the live login. The TUI's divergence verdict
/// asks this one, so a login a sibling account stores still raises the banner
/// naming that owner (the switch gates, through [`live_diverged_and_unsaved`],
/// let it pass as saved).
pub(crate) fn live_login_in_own_store(active: &ProfileName) -> bool {
    let Ok(link) = claude_credentials_path() else {
        return false;
    };
    // Structural half: a symlink at the live slot is clauth's own, pointing
    // into a store by construction — saved even if the target is unreadable.
    if link
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return true;
    }
    // Content half (the macOS regular-file mirror, the Windows copy): the live
    // login's token equals one the profile already stores. A blank/absent live
    // token can't "match" a real login — a logged-out shell is handled by
    // [`live_credentials_are_shell`], not here.
    let Ok(dir) = profile_dir(active) else {
        return false;
    };
    let Ok(live) = read_json_file::<ClaudeCredentials>(&link) else {
        return false;
    };
    if live.access_token().filter(|t| !t.is_empty()).is_none() {
        return false;
    }
    ["credentials.json", "session-token.json"]
        .into_iter()
        .any(|file| {
            read_json_file::<ClaudeCredentials>(&dir.join(file))
                .ok()
                .is_some_and(|stored| stored.access_token() == live.access_token())
        })
}

pub(crate) fn read_claude_credentials() -> Result<Option<ClaudeCredentials>> {
    let path = claude_credentials_path()?;
    if !path.exists() {
        return Ok(None);
    }
    read_json_file(&path).map(Some)
}

/// SipHash of the live access token — a cheap identity for "which login sits in
/// `~/.claude/.credentials.json` right now". It changes on every re-login and
/// every refresh, so the banner's owner lookup re-runs exactly when the creds
/// change, and a prompt about the live login can tell whether it is still the
/// one it asked about. `None` when no readable OAuth login is present.
pub(crate) fn live_creds_fingerprint() -> Option<u64> {
    creds_fingerprint(read_claude_credentials().ok().flatten().as_ref())
}

/// [`live_creds_fingerprint`]'s identity of one read of the live login, so a
/// snapshot taken after a prompt compares against the read the prompt made.
pub(crate) fn creds_fingerprint(creds: Option<&ClaudeCredentials>) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let token = creds?.access_token().filter(|t| !t.is_empty())?;
    let mut hasher = DefaultHasher::new();
    token.hash(&mut hasher);
    Some(hasher.finish())
}

/// The live file read once: its bytes' fingerprint and the login they parse
/// to, so a question names the same login it shows and answers for.
pub(crate) struct LiveLoginFile {
    /// SipHash of the bytes; `None` when there is no file to read or the live
    /// path cannot be resolved.
    pub(crate) fingerprint: Option<u64>,
    pub(crate) creds: Option<ClaudeCredentials>,
}

/// Identity of the live file's bytes: which login sits in
/// `~/.claude/.credentials.json`, for a question about removing it. Unlike
/// [`live_creds_fingerprint`] it needs no access token to name a login, so two
/// different refresh-only or unparseable logins never share an identity.
/// `None` when there is no file to read or the live path cannot be resolved;
/// a file that cannot be read hashes its error, so an answer about it cannot
/// cover a readable login landing later.
pub(crate) fn read_live_login_file() -> LiveLoginFile {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    let Ok(path) = claude_credentials_path() else {
        return LiveLoginFile {
            fingerprint: None,
            creds: None,
        };
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            bytes.hash(&mut hasher);
            LiveLoginFile {
                fingerprint: Some(hasher.finish()),
                creds: serde_json::from_slice(&bytes).ok(),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LiveLoginFile {
            fingerprint: None,
            creds: None,
        },
        Err(e) => {
            (e.raw_os_error(), e.kind()).hash(&mut hasher);
            LiveLoginFile {
                fingerprint: Some(hasher.finish()),
                creds: None,
            }
        }
    }
}

/// [`read_live_login_file`]'s fingerprint alone.
pub(crate) fn live_file_fingerprint() -> Option<u64> {
    read_live_login_file().fingerprint
}

/// True when the credentials hold NO usable login: no OAuth block, or one whose
/// access AND refresh tokens are both absent/blank — Claude Code's logged-out
/// shell (it blanks the tokens and zeroes `expiresAt` when its own refresh
/// dies, keeping unrelated keys like `mcpOAuth`). A shell still classifies
/// [`LinkState::Diverged`], but there is no login in it to protect.
pub(crate) fn live_login_is_empty(creds: &ClaudeCredentials) -> bool {
    creds.access_token().filter(|t| !t.is_empty()).is_none()
        && creds.refresh_token().filter(|t| !t.is_empty()).is_none()
}

/// True when the live `.credentials.json` currently parses to such a logged-out
/// shell. An unreadable or non-JSON file reads `false` — it may be a Claude
/// Code write in progress, and "possibly a login" keeps the same protection as
/// a real one (the divergence guards stay armed).
pub(crate) fn live_credentials_are_shell() -> bool {
    matches!(
        read_claude_credentials(),
        Ok(Some(live)) if live_login_is_empty(&live)
    )
}

/// The unsaved-credentials gate shared by every switch / defer / divergence-prompt
/// path: the live login diverges from what a switch to `active` installs AND holds
/// a login worth protecting. Three diverging states carry nothing unsaved and are
/// exempt — a first-login adoption (captured on switch, not stranded), a logged-out
/// shell (blank tokens, see [`live_credentials_are_shell`]), and a login already
/// saved in the profile's store or in another account's (its content is
/// captured, so re-installing loses no login, see [`live_login_is_stored`]). A
/// first login another account stores is no first login ([`is_first_login`]),
/// so it reaches the stored exemption rather than a capture. Routing every gate through this one
/// predicate keeps the exemptions from drifting apart. The underlying reads
/// propagate their error; a boolean gate maps that to `false` with `.unwrap_or(false)`.
/// The delete and log out gate on [`live_login_would_be_lost`] instead: they
/// capture nothing, so a first login is no exemption for them.
pub(crate) fn live_diverged_and_unsaved(active: &ProfileName) -> Result<bool> {
    Ok(
        matches!(classify_credentials_link(active)?, LinkState::Diverged)
            && !is_first_login(active)?
            && !live_credentials_are_shell()
            && !live_login_is_stored(active),
    )
}

/// The destroy-path gate for a delete or log out of `active`: whether clearing
/// the live slot would remove a login no account stores. It is
/// [`live_diverged_and_unsaved`] without the first-login exemption — a switch
/// adopts a first login, while a delete or log out captures nothing, so the
/// login's only copy would go with it.
pub(crate) fn live_login_would_be_lost(active: &ProfileName) -> Result<bool> {
    Ok(
        matches!(classify_credentials_link(active)?, LinkState::Diverged)
            && !live_credentials_are_shell()
            && !live_login_is_stored(active),
    )
}

/// What the Keychain mirror does when the profile's install source holds no
/// readable login (an api-key or third-party profile, or a store that does not
/// parse or cannot be read). Chosen by the caller, because only the caller knows
/// whether it meant to change which account is live.
pub(crate) enum AbsentSource {
    /// Sign the item out. The forcing relink alone: its caller has decided this
    /// profile's credentials are what the live slot must hold, and it deletes
    /// that slot a few lines up. CC resolves the Keychain FIRST, so leaving the
    /// item there kept the operator authenticated as the account they just
    /// switched away from, with the file layer reading switched while every
    /// request still spent the old account.
    SignOut,
    /// Leave the item alone, which is what every relink did before the mirror
    /// learned to sign out. The guarded relink alone, and it is not a
    /// conservatism: `rename_profile`, the first-ever `login` capture, and the
    /// daemon's and TUI's boot reconcile all reach that path with nothing
    /// switching, so a sign-out there would destroy a bare `claude` login clauth
    /// never captured and cannot put back. `switch_profile`'s uncaptured-relogin
    /// branch routes here too, deliberately: refusing beats dropping when a live
    /// login is unsaved.
    Leave,
}

/// What the macOS Keychain mirror does for one resolved install source, as a
/// pure decision split from the macOS-only side effects so the routing is
/// testable on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeychainMirrorAction {
    /// The source holds a login: install it into the Keychain item.
    Install,
    /// The source holds no readable login and the caller may sign the item out.
    SignOut,
    /// The source holds no readable login and the caller must leave the item.
    Leave,
}

/// Route one (linkable, absent) input to the mirror's action: a linkable
/// source installs whatever the read boundary accepts, and an unreadable one
/// takes the same absent arm a missing store does under the caller's
/// [`AbsentSource`] — so a switch to a torn store never reaches the
/// parse-refusing read boundary. The mirror's write and both settle queries
/// take their arm from this one decision, so the settle and the write cannot
/// drift.
fn keychain_mirror_verdict(linkable: bool, absent: AbsentSource) -> KeychainMirrorAction {
    if linkable {
        KeychainMirrorAction::Install
    } else {
        match absent {
            AbsentSource::SignOut => KeychainMirrorAction::SignOut,
            AbsentSource::Leave => KeychainMirrorAction::Leave,
        }
    }
}

/// The settle writer of a relink-shaped write whose absent arm signs the item
/// out — the forcing relink every switch takes. It is `installs_as` where the
/// write's install source is linkable, `signs_out_as` where it holds no
/// login: both arms touch the item, so the write always settles. The arm is
/// [`keychain_mirror_verdict`]'s, the same decision the write's mirror takes,
/// so the settle and the write cannot disagree with no time passing.
/// `signs_out_as` is the route's sign-out carrier
/// ([`BareItemWriter::SignOut`] where the write's snapshot adopts a pending
/// first login, [`BareItemWriter::SignOutOnly`] where it adopts nothing).
/// `target` is the install source the write resolves — the post-clear store
/// for a clear; `None` reads as linkable, which asks more, never less.
pub(crate) fn sign_out_settle_writer(
    target: Option<&Path>,
    installs_as: BareItemWriter,
    signs_out_as: BareItemWriter,
) -> BareItemWriter {
    match keychain_mirror_verdict(
        target.is_none_or(linkable_install_source),
        AbsentSource::SignOut,
    ) {
        KeychainMirrorAction::Install => installs_as,
        // A sign-out-shaped route names its sign-out carrier on every absent
        // arm; its own kind cannot choose the leaving one.
        KeychainMirrorAction::SignOut | KeychainMirrorAction::Leave => signs_out_as,
    }
}

/// The settle writer of a relink-shaped write whose absent arm leaves the
/// item alone — the guarded relinks. It is `Some(installs_as)` where the
/// write's install source is linkable, and `None` where it holds no login:
/// the write then settles nothing. The arm is [`keychain_mirror_verdict`]'s,
/// the same decision the write's mirror takes, so the settle and the write
/// cannot disagree with no time passing. `target` is the install source the
/// write resolves — the pre-move store for a rename; `None` reads as
/// linkable, which asks more, never less.
pub(crate) fn leave_settle_writer(
    target: Option<&Path>,
    installs_as: BareItemWriter,
) -> Option<BareItemWriter> {
    match keychain_mirror_verdict(
        target.is_none_or(linkable_install_source),
        AbsentSource::Leave,
    ) {
        KeychainMirrorAction::Install => Some(installs_as),
        // A leaving route settles nothing on either absent arm; its own kind
        // cannot choose the sign-out one.
        KeychainMirrorAction::SignOut | KeychainMirrorAction::Leave => None,
    }
}

/// macOS: mirror what the file layer just installed into the Keychain, which is
/// where Claude Code actually reads its login. `path` is the install source the
/// swap resolved: its whole JSON object becomes the item, so the incoming
/// account's own blocks travel with its login and the outgoing account's do not
/// (`keychain::keychain_install` carries the MCP-server logins across).
///
/// Runs BEFORE the symlink swap. A running Claude Code notices a switch by the
/// link target's mtime changing, then re-reads the Keychain and memoizes the
/// new mtime; it never looks again until the mtime moves once more. Swapping
/// the link first opened a window (seconds, for a switch under load) in which a
/// session that sent a request saw the new mtime, read the OLD login out of the
/// item, and stayed on the account the switch left for the rest of its life
/// (2026-09-24: two busy sessions kept spending a 5h-spent account). With the
/// item written first, any reload the link triggers reads the new login.
///
/// `?`-fatal: a failure here leaves both layers on the old account, and every
/// write is idempotent, so retrying the switch re-runs it. The inverse - this
/// write landing and the publish below failing - leaves the item switched
/// while the link is not: live sessions never re-read (no mtime moved), fresh
/// ones resolve the item, and a retry completes the switch.
///
/// The item it replaces may hold a login no store has saved (a bare `claude`
/// refreshed the account it runs on there): the write then leaves the item in
/// place and says so ([`bare_item_may_take_source`] for an install, which
/// replaces an item holding its source's own login either way,
/// [`bare_item_may_be_replaced`] for a sign-out, which has no incoming store;
/// `placed` is the key of an item the caller settled), returning
/// [`ItemWrite::Refused`], which the caller turns into a failed switch before
/// it publishes the link.
///
/// `replaced` is the login a re-login took out of the source: the pair it
/// superseded is no unsaved login ([`ReplacedLogin::is_superseded_in`]), and an
/// item still holding it keeps the keys beside it where they stay the
/// account's ([`ReplacedLogin::keeps_keys_in`]), as under a rotation's mirror
/// (`keychain::keychain_mirror_rotation`).
#[cfg(target_os = "macos")]
fn keychain_mirror_source(
    path: &Path,
    linkable: bool,
    absent: AbsentSource,
    preserve: bool,
    placed: Option<&[u8; 32]>,
    replaced: Option<&ReplacedLogin>,
) -> Result<ItemWrite> {
    // CLA-SPLIT: callers pass the already-resolved install source and its
    // linkability, so the symlink target, the Keychain content and the absent
    // arm all come from ONE resolution: a session-token.json vanishing between
    // two stats can't split them.
    let refused = std::cell::Cell::new(false);
    let verdict = |may: bool| {
        refused.set(!may);
        may
    };
    let written = match keychain_mirror_verdict(linkable, absent) {
        KeychainMirrorAction::Install => {
            let store = checked_store_at(path)?;
            // What the install replaces belongs to the account whose login it
            // holds: the outgoing one on a switch, this one on a relink. Its
            // non-login keys are saved there before the write, whether or not
            // the write then lands.
            let on_replaced = |item: &serde_json::Value| {
                if preserve {
                    if replaced.is_some_and(|login| login.keeps_keys_in(item)) {
                        save_own_item_keys(item, path);
                    } else {
                        sync_item_into_its_store(item, Some(path));
                    }
                }
                verdict(
                    replaced.is_some_and(|login| login.is_superseded_in(item))
                        || bare_item_may_take_source(item, &store, placed),
                )
            };
            match replaced {
                Some(login) => {
                    crate::keychain::keychain_install_after_login(&store, login, on_replaced)?
                }
                None => crate::keychain::keychain_install(&store, on_replaced)?,
            }
        }
        // Both outcomes complete the switch: an actually-signed-out item, and
        // the locked-keychain skip, whose event line `sign_out_at` already
        // raised — the item keeps serving the departed account until the switch
        // is re-run on an unlocked keychain, which is recoverable where the
        // pre-fix blind delete was not. An item no read reached refuses through
        // the `?`.
        KeychainMirrorAction::SignOut => {
            let may_replace =
                |item: &serde_json::Value| verdict(bare_item_may_be_replaced(item, placed));
            crate::keychain::keychain_sign_out(preserve, may_replace, |item| {
                preserve && sync_item_into_its_store(item, None)
            })?
        }
        KeychainMirrorAction::Leave => false,
    };
    Ok(match (refused.get(), written) {
        (true, _) => ItemWrite::Refused,
        (false, true) => ItemWrite::Landed,
        (false, false) => ItemWrite::Left,
    })
}

/// What [`keychain_mirror_source`] did to the bare item.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemWrite {
    /// The item holds the source's login now, or is signed out for an absent
    /// source under [`AbsentSource::SignOut`].
    Landed,
    /// Left as it was: a locked keychain, or [`AbsentSource::Leave`] over an
    /// absent source.
    Left,
    /// The writer guard found a login no store saved and left it whole.
    Refused,
}

/// macOS: install the store `path` holds into the NAMESPACED Keychain item for
/// `config_dir` — the multi-session swap executor's Keychain half. The executor
/// repoints the session's credential link and this writes what a session's CC
/// actually reads (it resolves the Keychain first, namespaced per
/// `CLAUDE_CONFIG_DIR`). Same typed boundary check as the bare-item mirror
/// ([`keychain_mirror_source`]); no absent-source arm, because the swap's own
/// precondition already refused a member with no credential store.
///
/// Runs AFTER the state-flock hold that moved the link (a `security` subprocess
/// must never span the flock) and is loud-not-fatal on failure: the file layer
/// is swapped and the write is idempotent. A transient failure (a locked
/// keychain) is retried: the swap's write on the session's swap polls, spaced
/// by a doubling backoff, and the start seed's write on its credential ticks;
/// any other failure waits for a later swap onto another member. Callers pair
/// it with [`carry_session_item_into`] first.
#[cfg(target_os = "macos")]
pub(crate) fn keychain_mirror_source_for_config_dir(
    path: &Path,
    config_dir: &Path,
    owned: &crate::runtime::namespaced_keychain_ledger::OwnedKeychainWrite,
) -> Result<()> {
    let store = checked_store_at(path)?;
    crate::keychain::keychain_install_for_config_dir(&store, config_dir, owned)
}

/// macOS: carry the pair the session's Claude Code left in its per-config-dir
/// Keychain item back into `store`, the install source of the member the
/// session is leaving — the Keychain twin of the file drain
/// (`sync_credentials_unlocked`), run before a swap overwrites that item. CC
/// keeps its refreshed pair ONLY in the item: it deletes the runtime file once
/// it has migrated, so the swap's item write would otherwise destroy the
/// outgoing member's only live pair.
///
/// The item is not unconditionally fresher: the STORE moves too (a `clauth
/// login` recapture, a switch-away snapshot), so the winner is the side whose
/// login expires later — CC's refresh and a recapture both advance expiry —
/// and a tie keeps the store. The compare and the write share ONE state-flock
/// hold, so a store write landing between them cannot be reverted. The file
/// drain's CLA-SPLIT guard carries over unchanged: a differing item over a
/// static session token is a session-side re-login, never adopted over the
/// token. So does the file drain's proxy skip: a proxy account's store never
/// takes the item's login, which raises the not-saved warning once per login
/// ([`crate::runtime::keeps_login_off_proxy_store`]). An unparseable item
/// carries nothing and heals instead: the swap's write replaces the truncated
/// bytes rather than skipping inertly.
///
/// The read (a `security` subprocess) runs OUTSIDE the state flock.
///
/// Ownership of the item's login is never proven first: neither clauth-written
/// stores nor CC-written items carry a top-level account anchor on real blobs,
/// and a skipped rescue overwrites the account's only live refresh token — so
/// any item whose login expires later is adopted.
///
/// Returns the item as read, carried or not; `None` for one that is absent or
/// unparseable.
#[cfg(target_os = "macos")]
pub(crate) fn carry_session_item_into(
    store: &Path,
    config_dir: &Path,
    row: Option<&crate::live_sessions::LiveSession>,
) -> Result<Option<serde_json::Value>> {
    let blob = match crate::keychain::read_config_dir_item(config_dir) {
        Ok(Some(blob)) => blob,
        Ok(None) => return Ok(None),
        Err(e) if crate::keychain::read_failed_unparseable(&e) => {
            logline!(
                "clauth: the per-session Keychain item is not valid JSON; the swap's write \
                 replaces it rather than carrying its bytes"
            );
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let bytes = serde_json::to_vec(&blob).context("failed to serialize the Keychain item")?;
    let parsed: ClaudeCredentials = serde_json::from_slice(&bytes).map_err(|e| {
        crate::format::parse_refusal(
            format!(
                "the Keychain item for {} is not Claude credentials",
                config_dir.display()
            ),
            crate::format::json_parse_position(&e),
        )
    })?;
    if parsed.claude_ai_oauth.is_none() {
        return Ok(Some(blob));
    }
    let mut copied = false;
    crate::lock::with_state_lock(|held| {
        let store_bytes = std::fs::read(store).ok();
        if store_bytes.as_deref() == Some(bytes.as_slice()) {
            return Ok(());
        }
        if crate::runtime::keeps_login_off_proxy_store(Some(config_dir), store, &parsed) {
            return Ok(());
        }
        // Another account's store holds the item's chain: it is saved, and a
        // carry would put it in a second store.
        match crate::profile::refuse_chain_held_elsewhere(store, &parsed, held) {
            Err(e) if crate::profile::ChainHeldElsewhere::find(&e).is_some() => return Ok(()),
            other => other?,
        }
        if store.file_name().is_some_and(|f| f == "session-token.json") {
            logline!(
                "clauth: kept the static session token (a session-side re-login \
                 found in the per-session Keychain item is never adopted over it)"
            );
            return Ok(());
        }
        let store_value = store_bytes
            .as_deref()
            .and_then(|sb| serde_json::from_slice::<serde_json::Value>(sb).ok());
        if !item_login_outranks_store(&blob, store_value.as_ref()) {
            // The store moved after the item was last written (a recapture, a
            // switch-away snapshot): keep it, the carry must not revert it.
            return Ok(());
        }
        if !session_item_carry_gate(store, &parsed)? {
            return Ok(());
        }
        let store_creds = store_bytes
            .as_deref()
            .and_then(|sb| serde_json::from_slice::<ClaudeCredentials>(sb).ok());
        crate::profile::atomic_write_600(store, &bytes)
            .with_context(|| format!("failed to write {}", store.display()))?;
        // Mark the `/profile` reading stale only when the carried LOGIN changed,
        // never for a rewrite that touched only other keys. The carry keeps
        // the anchor when the session's own `.claude.json` names the anchored
        // account, or when the row's recorded member-and-account pair still
        // holds; any other carry drops it in this same hold, so no window
        // lets the displaced account's id vouch for the new login. A dropped
        // anchor's login is looked up and anchored by a worker spawned after
        // the hold.
        if crate::profile::login_changed(store_creds.as_ref(), &parsed) {
            let anchor = crate::actions::settle_copyback_anchor(store, Some(config_dir), row);
            crate::usage::mark_profile_read_stale(store);
            copied = anchor == crate::actions::CopybackAnchor::Dropped;
        }
        Ok(())
    })?;
    // The carry copied a session-side login whose anchor it dropped (the
    // session's own `.claude.json` named another or no account): look it up
    // after the hold (never under it), on a thread that may block; the
    // worker anchors the store's login while the store still holds it.
    if copied {
        crate::actions::spawn_copyback_anchor(store);
    }
    Ok(Some(blob))
}

/// The spent-token gate of `carry_session_item_into`: `Ok(true)` lets the
/// item's login be written over `store`, `Ok(false)` keeps the store (an item
/// still holding a token the server consumed is a rewind, the rule the file
/// drain keeps), and `Err` refuses the carry when the record beside the store
/// cannot be read: the swap then stays inert instead of writing the incoming
/// member's pair over an item that may hold the account's only live refresh
/// token. PURE of the Keychain so it is pinned on every platform.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS session-item carry; the rule is pinned on every platform"
    )
)]
pub(crate) fn session_item_carry_gate(store: &Path, item: &ClaudeCredentials) -> Result<bool> {
    match crate::oauth::session_login_copy(store, item) {
        crate::oauth::SessionLoginCopy::Copyable => Ok(true),
        crate::oauth::SessionLoginCopy::Spent => Ok(false),
        crate::oauth::SessionLoginCopy::Unknown => anyhow::bail!(
            "cannot read the spent-token record beside {}, so whether the per-session Keychain \
             item's refresh token was already consumed is unknown: the item is left as it is; \
             check permissions on ~/.clauth",
            store.display()
        ),
    }
}

/// Whether the per-session Keychain item's login outranks the store's for the
/// carry: strictly-later expiry decides alone — no real blob carries a
/// top-level account anchor to gate on, and rescue wins over wrong-account
/// refusal — so a side that parses to no login or no expiry reads as zero,
/// which the other side beats. PURE so the rule is pinned on every platform;
/// the gated carry that consults it is macOS-only.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS session-item carry; the rule is pinned on every platform"
    )
)]
pub(crate) fn item_login_outranks_store(
    item: &serde_json::Value,
    store: Option<&serde_json::Value>,
) -> bool {
    let expiry = |side: Option<&serde_json::Value>| {
        side.and_then(|v| serde_json::from_value::<ClaudeCredentials>(v.clone()).ok())
            .and_then(|c| c.claude_ai_oauth)
            .and_then(|o| o.expires_at)
            .unwrap_or(0)
    };
    expiry(Some(item)) > expiry(store)
}

// ── the bare Keychain item holding another account's login (GH #106) ──────
//
// A bare `claude` still running on an account clauth switched away from keeps
// refreshing it and writes the successor pair into the bare item. That pair is
// the account's only live refresh token: no store holds it, and an item write
// over it strands the account until a browser re-login. Everything below but
// the `security` glue is platform-neutral, so the rules are pinned on every
// platform; the macOS callers are the daemon leg and the three item writers.

/// Whose login the bare item holds, by token equality against the profile
/// stores alone (no network, no `security` call).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BareItemLogin {
    /// No login, or a blank logged-out shell: nothing to save or restore.
    Inert,
    /// The active profile's store alone holds the item's login.
    ActiveOwn,
    /// One other profile's store alone holds the item's login.
    Foreign { owner: ProfileName },
    /// No store holds it, or two do. A Claude Code refresh mints a whole
    /// successor pair, so the active account's own successor lands here too:
    /// only the `/profile` probe can name its account.
    Unmatched,
}

/// What the daemon leg does about the bare item ([`bare_item_correction`]).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BareItemCorrection {
    /// The item holds the active login, or none.
    Nothing,
    /// Save the item's login into `owner`, then put the active login back.
    Rescue { owner: ProfileName },
    /// The item holds the active account's own successor: save it into the
    /// active store and never write the store's older pair over it.
    AdoptIntoActive,
    /// No single owner: write nothing anywhere and say so.
    Warn,
}

/// What [`carry_bare_item_login_into`] did to the owner's store.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BareItemCarry {
    /// The store holds the item's login now.
    Saved,
    /// The store keeps its own login: it expires no earlier than the item's,
    /// or the store's spent record names the item's refresh token.
    Kept,
    /// The carry cannot tell whether the item's refresh token is live (an
    /// unreadable spent record, a rotation staged or pending beside the store,
    /// no refresh token to carry): the item may hold the account's only live
    /// login.
    Refused,
    /// The owner is a proxy account ([`adopt_skips_proxy_account`]), whose
    /// login is its proxy's: nothing is written.
    ProxyAccount,
}

/// [`BareItemLogin`] for `item` over `stores`, `(profile, store value)` pairs
/// where one profile may appear once per store file it keeps. With no active
/// profile, every saved login is another account's.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn classify_bare_item_login<'a>(
    item: &serde_json::Value,
    active: impl Into<Option<&'a ProfileName>>,
    stores: &[(ProfileName, serde_json::Value)],
) -> BareItemLogin {
    let active = active.into();
    match bare_item_token_holders(item, stores).as_deref() {
        None => BareItemLogin::Inert,
        Some([only]) if Some(*only) == active => BareItemLogin::ActiveOwn,
        Some([only]) => BareItemLogin::Foreign {
            owner: (*only).clone(),
        },
        Some(_) => BareItemLogin::Unmatched,
    }
}

/// The login key and token a store must hold to hold `item`'s login, or `None`
/// when the item holds no login. The `find_matching_oauth_profile` tiers: a
/// rotating pair matches on its refresh token alone (its access token
/// rotates), a mint, which carries no refresh token, on its access token.
fn bare_item_login_tier(item: &serde_json::Value) -> Option<(&'static str, &str)> {
    let access = login_access_token(item)?;
    Some(match login_refresh_token(item) {
        Some(refresh) => ("refreshToken", refresh),
        None => ("accessToken", access),
    })
}

/// Whether `store`'s login holds the [`bare_item_login_tier`] token.
fn store_holds_login_tier(store: &serde_json::Value, (key, token): (&str, &str)) -> bool {
    store
        .get("claudeAiOauth")
        .and_then(|login| login.get(key))
        .and_then(serde_json::Value::as_str)
        == Some(token)
}

/// The profiles whose store holds the item's login, each once, or `None` when
/// the item holds no login.
fn bare_item_token_holders<'a>(
    item: &serde_json::Value,
    stores: &'a [(ProfileName, serde_json::Value)],
) -> Option<Vec<&'a ProfileName>> {
    let tier = bare_item_login_tier(item)?;
    let mut holders: Vec<&ProfileName> = Vec::new();
    for (name, store) in stores {
        if store_holds_login_tier(store, tier) && !holders.contains(&name) {
            holders.push(name);
        }
    }
    Some(holders)
}

/// Whether an install of `source` may replace the bare `item`. `source`
/// holding the item's login ([`bare_item_login_tier`]) answers `true` and
/// logs nothing: the write puts back the login it replaces and strands
/// nothing, and the roster cannot say so, since a first account's create links
/// its store before its roster write names it (#158). Any other item takes
/// [`bare_item_may_be_replaced`]'s answer and its log line.
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(
        dead_code,
        reason = "the caller is the macOS item mirror; the rule is pinned on every platform"
    )
)]
fn bare_item_may_take_source(
    item: &serde_json::Value,
    source: &serde_json::Value,
    placed: Option<&[u8; 32]>,
) -> bool {
    bare_item_login_tier(item).is_some_and(|tier| store_holds_login_tier(source, tier))
        || bare_item_may_be_replaced(item, placed)
}

/// The non-empty refresh token of `store`'s login.
pub(crate) fn login_refresh_token(store: &serde_json::Value) -> Option<&str> {
    store
        .get("claudeAiOauth")?
        .get("refreshToken")?
        .as_str()
        .filter(|token| !token.is_empty())
}

/// The one profile whose cached account id is `id`. A blank id never matches
/// (two blanks are no identity), and two profiles cached with one id name
/// nobody: neither store can be told apart as the login's home.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn profile_for_account_id<'a>(
    id: &str,
    anchors: &'a [(ProfileName, Option<crate::profile::AccountId>)],
) -> Option<&'a ProfileName> {
    let mut owners = bare_item_claimants(id, anchors);
    match (owners.next(), owners.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

/// Every profile cached with account id `id`, in roster order. A blank id
/// names nobody.
fn bare_item_claimants<'a>(
    id: &str,
    anchors: &'a [(ProfileName, Option<crate::profile::AccountId>)],
) -> impl Iterator<Item = &'a ProfileName> {
    let id = id.trim().to_string();
    anchors
        .iter()
        .filter(move |(_, anchor)| {
            !id.is_empty() && anchor.as_deref().is_some_and(|a| a.trim() == id)
        })
        .map(|(name, _)| name)
}

/// The correction for `login`, given the profile the `/profile` probe named
/// for an [`BareItemLogin::Unmatched`] item (`None`: no probe, a failed one,
/// or an id no single profile is cached with).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_correction<'a>(
    login: &BareItemLogin,
    probed: Option<&ProfileName>,
    active: impl Into<Option<&'a ProfileName>>,
) -> BareItemCorrection {
    match (login, probed) {
        (BareItemLogin::Inert | BareItemLogin::ActiveOwn, _) => BareItemCorrection::Nothing,
        (BareItemLogin::Foreign { owner }, _) => BareItemCorrection::Rescue {
            owner: owner.clone(),
        },
        (BareItemLogin::Unmatched, Some(owner)) if Some(owner) == active.into() => {
            BareItemCorrection::AdoptIntoActive
        }
        (BareItemLogin::Unmatched, Some(owner)) => BareItemCorrection::Rescue {
            owner: owner.clone(),
        },
        (BareItemLogin::Unmatched, None) => BareItemCorrection::Warn,
    }
}

/// The line after a writer saved the bare item's login into `owner`, which
/// had not saved it.
fn bare_item_saved_line(owner: &str) -> String {
    format!("saved the Keychain login Claude Code wrote into {owner}")
}

/// The daemon leg's line after it saved another account's login out of the
/// bare item and put the active one back.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn foreign_item_rescued_line(owner: &str, active: &str) -> String {
    format!("{} and put {active} back", bare_item_saved_line(owner))
}

/// What the daemon leg's restore leaves in the bare item, as its lines end.
fn bare_item_restore_tail(active: Option<&ProfileName>) -> String {
    match active {
        None => "signed the Keychain out, since no clauth account is active".to_string(),
        Some(active) if !bare_item_active_has_login(active) => {
            format!("signed the Keychain out, since {active} has no login to put back")
        }
        Some(active) => format!("put {active} back"),
    }
}

/// Whether `active` stores a login the restore can put back, rather than
/// sign the item out (an api-key or third-party profile, or a store that
/// does not parse): the restore's own [`linkable_install_source`] verdict.
fn bare_item_active_has_login(active: &ProfileName) -> bool {
    install_source_path(active).is_ok_and(|path| linkable_install_source(&path))
}

/// The line for a bare item holding a login no single clauth account claims,
/// from the daemon leg and from a writer that left the item in place.
const BARE_ITEM_UNCLAIMED_LINE: &str =
    "the macOS Keychain holds a login no clauth account claims; left it in place";

/// The line for a bare item whose owner's store cannot take its login now.
fn bare_item_owner_busy_line(owner: &str) -> String {
    format!(
        "the macOS Keychain holds {owner}'s login, but {owner}'s saved login is mid-rotation or \
         unreadable; left it in place, trying again in 15 minutes"
    )
}

fn log_bare_item_unclaimed() {
    logline!(
        "{}: {BARE_ITEM_UNCLAIMED_LINE}",
        crate::logline::role(crate::logline::stamped())
    );
}

/// The refusal of a writer that would overwrite a login no store saved, and
/// whose owner the lookup could not name: `cause` says why.
fn bare_item_unplaced_refusal(
    writer: BareItemWriter,
    cause: impl std::fmt::Display,
) -> anyhow::Error {
    anyhow::anyhow!(
        "the macOS Keychain holds a login no clauth account has saved yet, and clauth could not \
         look up its owner ({cause}); not {}, so that login is not lost{}",
        writer.verb(),
        writer.retry_tail("once online")
    )
}

/// The refusal of a writer whose guard found the bare item holding a login no
/// store saved: the item changed after the entry's settle, or the entry never
/// settled (a startup or poll relink nobody is there to ask about).
#[derive(Debug)]
struct BareItemChangedRefusal {
    writer: BareItemWriter,
}

impl std::fmt::Display for BareItemChangedRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the macOS Keychain holds a login no clauth account has saved; not {}, so that login \
             is not lost; save it first with:  clauth capture <name>",
            self.writer.verb()
        )
    }
}

impl std::error::Error for BareItemChangedRefusal {}

/// [`BareItemChangedRefusal`] as the error a writer returns.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the text is pinned on every platform"
    )
)]
pub(crate) fn bare_item_changed_refusal(writer: BareItemWriter) -> anyhow::Error {
    anyhow::Error::new(BareItemChangedRefusal { writer })
}

/// The line every surface opens on when the bare item could not be read.
const UNREAD_ITEM_LINE: &str =
    "could not read the macOS Keychain, and it may hold a login no clauth account has saved";

/// The refusal of a writer over a bare item it could not read and cannot prove
/// its own, with nobody to ask.
#[derive(Debug)]
struct BareItemUnreadRefusal {
    writer: BareItemWriter,
    /// Whether the refusal ends with the terminal advice: `false` where a
    /// rerun never asks (a capture or reconcile-save whose store already
    /// took the login), whose placement enters without it.
    terminal_advice: bool,
}

impl std::fmt::Display for BareItemUnreadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{UNREAD_ITEM_LINE}; not {}, so that login is not lost",
            self.writer.verb()
        )?;
        if self.terminal_advice {
            write!(f, "; run the command again from a terminal to choose")?;
        }
        Ok(())
    }
}

impl std::error::Error for BareItemUnreadRefusal {}

/// The sink's refusal of an unread item: [`BareItemUnplaced::refusal`]'s
/// words, with the terminal advice only while the enclosing placement keeps
/// it. A placement entered [`BareItemPlacement::without_terminal_advice`]
/// serves a route whose rerun never asks: a capture or reconcile-save whose
/// store already took the login.
#[cfg_attr(
    not(target_os = "macos"),
    expect(
        dead_code,
        reason = "the caller is the macOS item sink; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_sink_refusal(writer: BareItemWriter) -> anyhow::Error {
    anyhow::Error::new(BareItemUnreadRefusal {
        writer,
        terminal_advice: BARE_ITEM_UNREAD_ADVICE.get(),
    })
}

/// Whether a writer's error is [`BareItemUnreadRefusal`].
pub(crate) fn is_bare_item_unread_refusal(e: &anyhow::Error) -> bool {
    e.is::<BareItemUnreadRefusal>()
}

/// A writer's [`BareItemUnreadRefusal`] as its own sentence, which names no
/// path, so a remote surface may show it.
pub(crate) fn bare_item_unread_refusal_text(e: &anyhow::Error) -> Option<String> {
    e.downcast_ref::<BareItemUnreadRefusal>()
        .map(ToString::to_string)
}

/// Whether a writer's error is [`BareItemChangedRefusal`].
pub(crate) fn is_bare_item_changed_refusal(e: &anyhow::Error) -> bool {
    e.is::<BareItemChangedRefusal>()
}

/// The roster the bare-item rules search: profiles.toml's, or every profile
/// directory on disk when it does not load (the `sync_item_into_its_store`
/// fallback). The fallback serves the search alone: claiming an owner's
/// [`crate::profile::ProfileId`], which every carry needs, reads profiles.toml
/// and refuses while it does not load.
fn bare_item_roster() -> Vec<ProfileName> {
    crate::profile::load_app_state().map_or_else(
        |_| crate::profile::profile_names_on_disk(),
        |state| state.profiles,
    )
}

/// Every store file each roster profile keeps, as JSON: the rotating pair's
/// `credentials.json` and a mint's `session-token.json`. A file that does not
/// read or parse is left out, which can only make the item look unsaved.
fn bare_item_stores(roster: &[ProfileName]) -> Vec<(ProfileName, serde_json::Value)> {
    let mut stores = Vec::new();
    for name in roster {
        let Ok(dir) = profile_dir(name) else {
            continue;
        };
        for file in ["credentials.json", "session-token.json"] {
            if let Some(value) = std::fs::read(dir.join(file))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            {
                stores.push((name.clone(), value));
            }
        }
    }
    stores
}

/// Whether any roster profile's spent record names `refresh`: a token the
/// server consumed is dead, so writing over it strands nothing.
fn bare_item_refresh_spent(roster: &[ProfileName], refresh: &str) -> bool {
    roster
        .iter()
        .any(|name| crate::oauth::SpentRecord::read(name).spent(refresh) == Some(true))
}

/// The cached account id of every roster profile, for the `/profile` probe's
/// answer to name its owner ([`profile_for_account_id`]).
fn bare_item_anchors(
    roster: &[ProfileName],
) -> Vec<(ProfileName, Option<crate::profile::AccountId>)> {
    roster
        .iter()
        .map(|name| {
            let anchor = crate::profile_cache::load_profile_cache::<crate::profile::AccountId>(
                name,
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            );
            (name.clone(), anchor)
        })
        .collect()
}

/// Whether `store`, one of `name`'s store files, holds a login while `name`
/// has no cached account id: that profile may be the owner of any login.
fn bare_item_uncached_holder(
    name: &ProfileName,
    store: &serde_json::Value,
    anchors: &[(ProfileName, Option<crate::profile::AccountId>)],
) -> bool {
    login_access_token(store).is_some()
        && anchors.iter().any(|(anchored, anchor)| {
            anchored == name && anchor.as_deref().is_none_or(|a| a.trim().is_empty())
        })
}

/// Look up the account of each login-holding profile with no cached id
/// through its own unexpired access token, and cache what `probe` answers in
/// `anchors` and on disk ([`cache_looked_up_anchor`]). A failed lookup, or a
/// login replaced since `stores` was read, leaves the profile uncached; a
/// [`BareItemLookupPending`] stops the walk and passes through for the
/// caller to retry. Answers each cached profile with the
/// [`crate::profile::ProfileId`] it held as its anchor was cached (`None` for
/// a proxy account, never claimed), for [`bare_item_owner_account`].
fn bare_item_fill_anchors(
    stores: &[(ProfileName, serde_json::Value)],
    anchors: &mut [(ProfileName, Option<crate::profile::AccountId>)],
    probe: &mut impl FnMut(&str) -> Result<crate::profile::AccountId>,
) -> Result<Vec<(ProfileName, Option<crate::profile::ProfileId>)>> {
    let mut filled = Vec::new();
    for (name, store) in stores {
        let Some(access) = login_access_token(store) else {
            continue;
        };
        if bare_item_expired(store) || !bare_item_uncached_holder(name, store, anchors) {
            continue;
        }
        let id = match probe(access) {
            Ok(id) if !id.trim().is_empty() => id,
            Ok(_) => continue,
            Err(e) if is_bare_item_lookup_pending(&e) => return Err(e),
            Err(_) => continue,
        };
        let Some(account) = cache_looked_up_anchor(name, access, &id) else {
            continue;
        };
        for (anchored, anchor) in anchors.iter_mut() {
            if anchored == name {
                *anchor = Some(id.clone());
            }
        }
        filled.push((name.clone(), account));
    }
    Ok(filled)
}

/// Write `id`, the account `/profile` answered for `access`, as `name`'s
/// identity anchor under the state flock, and only while `access` is still
/// one of `name`'s stored logins: a re-login since the lookup must never
/// inherit the old login's account. The same hold claims `name`'s
/// [`crate::profile::ProfileId`] ([`claim_unless_proxy_account`]: a proxy
/// account caches its anchor alone, `Some(None)`), so the anchor and the
/// account a carry lands by are one profile's even if `name` is recreated
/// before the carry. `None` when it wrote nothing, a failed claim and a
/// refused or timed-out flock wait included.
fn cache_looked_up_anchor(
    name: &ProfileName,
    access: &str,
    id: &str,
) -> Option<Option<crate::profile::ProfileId>> {
    with_state_lock(|held| {
        let still_held = bare_item_stores(std::slice::from_ref(name))
            .iter()
            .any(|(_, store)| login_access_token(store) == Some(access));
        if !still_held {
            return Ok(None);
        }
        let account = claim_unless_proxy_account(name)?;
        crate::usage::reconcile_identity_anchor_to_held(name, id, held);
        Ok(Some(account))
    })
    .ok()
    .flatten()
}

/// The [`crate::profile::ProfileId`] a carry into `owner` lands by: the one
/// `owner` held when the fill cached its anchor, since the fill's later
/// lookups give a delete and recreate time to land; else the one it holds
/// now, since no lookup ran after its anchor was read. `None` for a proxy
/// account ([`claim_unless_proxy_account`]).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
fn bare_item_owner_account(
    owner: &ProfileName,
    filled: &[(ProfileName, Option<crate::profile::ProfileId>)],
) -> Result<Option<crate::profile::ProfileId>> {
    match filled.iter().find(|(name, _)| name == owner) {
        Some((_, account)) => Ok(account.clone()),
        None => claim_unless_proxy_account(owner),
    }
}

thread_local! {
    /// The key of the bare-item login an entry point's settle found safe to
    /// replace, for every writer guard that entry then runs on this thread
    /// ([`BareItemPlacement`]). The writers sit under shared switch, sign-out
    /// and relink code with many callers that never settle; this hands the
    /// verdict down without threading it through each of them.
    static BARE_ITEM_PLACED: std::cell::Cell<Option<[u8; 32]>> = const { std::cell::Cell::new(None) };
    /// The [`UnreadPermit`] a [`BareItemPlacement`] leaves on this thread.
    /// Per thread, so a REST or MCP request thread in the daemon's process
    /// never inherits a drain's permit.
    static BARE_ITEM_REPLACING_UNREAD: std::cell::RefCell<UnreadPermit> =
        const { std::cell::RefCell::new(UnreadPermit::Unanswered) };
    /// The writer a placement's settle judged, for the sink's refusal verb.
    /// Per thread, like the permit.
    static BARE_ITEM_WRITER: std::cell::Cell<BareItemWriter> =
        const { std::cell::Cell::new(BareItemWriter::Switch) };
    /// Whether a sink's [`BareItemUnreadRefusal`] carries the terminal
    /// advice: [`BareItemPlacement::without_terminal_advice`] clears it for
    /// a route whose rerun never asks. Per thread, like the permit.
    static BARE_ITEM_UNREAD_ADVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// What a placement's replace permit lets a write do over an item it could
/// not read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum UnreadPermit {
    /// No answer stands: the sink proves the item by its record.
    #[default]
    Unanswered,
    /// The daemon's permit: replaces or deletes whatever the item holds.
    Unconditional,
    /// A person answered `replace` for the item whose modified time the
    /// question read. The sink goes on while the item's modified time still
    /// equals it or the record proves the item clauth's own. `None` when that
    /// read gave nothing: the answer binds to nothing, and the record alone
    /// decides.
    Answer(Option<String>),
}

/// While alive, every [`bare_item_may_be_replaced`] on this thread also lets
/// the writer replace the login `placed` names: the item an entry point's
/// [`settle_bare_item_before_write`] judged before it took any lock. Restores
/// the enclosing placement on drop, a panic unwind included. Not `Send`: the
/// thread that enters it is the thread it guards.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the entry points settle the macOS Keychain item only"
    )
)]
#[derive(Debug)]
pub(crate) struct BareItemPlacement {
    prior: Option<[u8; 32]>,
    prior_replacing_unread: UnreadPermit,
    prior_writer: BareItemWriter,
    prior_unread_advice: bool,
    created: Vec<ProfileName>,
    on_this_thread: std::marker::PhantomData<*const ()>,
}

#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the entry points settle the macOS Keychain item only"
    )
)]
impl BareItemPlacement {
    pub(crate) fn enter(placed: Option<[u8; 32]>) -> Self {
        Self::enter_for(placed, BareItemWriter::Switch)
    }

    /// [`Self::enter`] with the writer the sink's refusal names: the settle's
    /// own, or `Relink` for a capture whose store write landed before its
    /// relink.
    pub(crate) fn enter_for(placed: Option<[u8; 32]>, writer: BareItemWriter) -> Self {
        Self {
            prior: BARE_ITEM_PLACED.replace(placed),
            // A nested enter keeps the enclosing permit: only the drop
            // restores it.
            prior_replacing_unread: BARE_ITEM_REPLACING_UNREAD.with(|p| p.borrow().clone()),
            prior_writer: BARE_ITEM_WRITER.replace(writer),
            prior_unread_advice: BARE_ITEM_UNREAD_ADVICE.get(),
            created: Vec::new(),
            on_this_thread: std::marker::PhantomData,
        }
    }

    /// This placement, also letting a write on this thread replace or delete
    /// an item it could not read: the writer is the daemon, so the permit is
    /// unconditional. Ends with this placement, and a placement entered inside
    /// it keeps it.
    pub(crate) fn replacing_unread(self) -> Self {
        BARE_ITEM_REPLACING_UNREAD.replace(UnreadPermit::Unconditional);
        self
    }

    /// This placement, carrying a person's `replace` answer, bound to the
    /// item's modified time as the question read it (`as_of`): the sink lets
    /// the write go while the item's modified time still equals it, or the
    /// record proves the item clauth's own. A read that gave nothing
    /// (`None`) leaves the record as the only proof.
    pub(crate) fn replacing_unread_as_of(self, as_of: Option<String>) -> Self {
        BARE_ITEM_REPLACING_UNREAD.replace(UnreadPermit::Answer(as_of));
        self
    }

    /// This placement, whose sink's unread refusal ends at "not <verb>, so
    /// that login is not lost": its rerun never asks (a capture or
    /// reconcile-save whose store already took the login), so the terminal
    /// advice names a question that will not come. Ends with this placement,
    /// and a placement entered inside it keeps it.
    pub(crate) fn without_terminal_advice(self) -> Self {
        BARE_ITEM_UNREAD_ADVICE.set(false);
        self
    }

    /// This placement, naming the profiles the settle's prompt created.
    pub(crate) fn having_created(mut self, created: Vec<ProfileName>) -> Self {
        self.created = created;
        self
    }

    /// The profiles the settle's prompt created for the login it saved.
    pub(crate) fn created(&self) -> &[ProfileName] {
        &self.created
    }
}

impl Drop for BareItemPlacement {
    fn drop(&mut self) {
        BARE_ITEM_PLACED.set(self.prior);
        BARE_ITEM_REPLACING_UNREAD.replace(std::mem::replace(
            &mut self.prior_replacing_unread,
            UnreadPermit::Unanswered,
        ));
        BARE_ITEM_WRITER.set(self.prior_writer);
        BARE_ITEM_UNREAD_ADVICE.set(self.prior_unread_advice);
    }
}

/// Whether a [`BareItemPlacement`]'s replace permit lives on this thread: the
/// daemon's unconditional one, or a person's answer.
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(
        dead_code,
        reason = "the callers are the macOS item writers and settle; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_replacing_unread() -> bool {
    !matches!(bare_item_replace_permit(), UnreadPermit::Unanswered)
}

/// The permit a [`BareItemPlacement`] leaves on this thread, so the sink can
/// judge an answer-bound write by the item's modified time.
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(
        dead_code,
        reason = "the caller is the macOS item sink; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_replace_permit() -> UnreadPermit {
    BARE_ITEM_REPLACING_UNREAD.with(|p| p.borrow().clone())
}

/// The writer a [`BareItemPlacement`] carries for a sink refusal's verb: the
/// settle's own, or `Relink` for a capture whose store write landed before
/// its relink. `Switch` where no placement stands and in the daemon's
/// switch-off drain; the daemon's switch drain carries its settle's writer,
/// which follows [`switch_settle_writer`], and the daemon's and the TUI's
/// boot relinks enter [`BareItemWriter::Relink`]. The daemon legs' permit
/// leaves only their changed-item refusals reachable.
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(
        dead_code,
        reason = "the callers are the macOS item sinks; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_writer() -> BareItemWriter {
    BARE_ITEM_WRITER.get()
}

/// Whether an item writer may replace the bare item it just read: `false`
/// only when the item carries a refresh token no store holds, no spent record
/// names, and neither the caller (`placed`, the
/// [`crate::usage::identity_key`] of the item's access token) nor the
/// enclosing [`BareItemPlacement`] settled. An item with no refresh token has
/// nothing single-use to strand. Logs the unclaimed line on `false`. Callers
/// hold the state flock: this reads store files only.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_may_be_replaced(
    item: &serde_json::Value,
    placed: Option<&[u8; 32]>,
) -> bool {
    let (Some(access), Some(refresh)) = (login_access_token(item), login_refresh_token(item))
    else {
        return true;
    };
    let key = crate::usage::identity_key(access);
    let roster = bare_item_roster();
    let held = bare_item_token_holders(item, &bare_item_stores(&roster))
        .is_some_and(|holders| !holders.is_empty());
    if held
        || bare_item_refresh_spent(&roster, refresh)
        || placed == Some(&key)
        || BARE_ITEM_PLACED.get() == Some(key)
    {
        return true;
    }
    log_bare_item_unclaimed();
    false
}

/// Save the bare item's login into `owner`'s `credentials.json` under one
/// state-flock hold, only while `owner` still holds `account`, the
/// [`crate::profile::ProfileId`] claimed when the owner was named (`None`: a
/// proxy account then, never claimed, so a name no longer one was re-created
/// since): the bare-item twin of `carry_session_item_into`'s store side, its gates in
/// its order (an equal login, [`item_login_outranks_store`], the spent
/// record), behind the stand-down every other writer of that file keeps for
/// a rotation staged (`credentials.json.staged`) or pending (`.pending`)
/// beside it: a stage's minted pair is lost once its base changes under it.
/// Writes the login alone: the item is whatever account's Claude Code last
/// wrote it, so the keys beside its login may be another account's, and the
/// store keeps its own. Takes the item as already read, so it spends no
/// `security` call.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn carry_bare_item_login_into(
    owner: &ProfileName,
    account: Option<&crate::profile::ProfileId>,
    item: &serde_json::Value,
) -> Result<BareItemCarry> {
    let Ok(parsed) = serde_json::from_value::<ClaudeCredentials>(item.clone()) else {
        return Ok(BareItemCarry::Refused);
    };
    if parsed.refresh_token().is_none_or(str::is_empty) {
        return Ok(BareItemCarry::Refused);
    }
    let store = &profile_dir(owner)?.join("credentials.json");
    let mut copied = false;
    let carry = with_state_lock(|held| {
        if adopt_skips_proxy_account(owner) {
            return Ok(BareItemCarry::ProxyAccount);
        }
        let Some(account) = account else {
            anyhow::bail!("profile '{owner}' no longer exists");
        };
        crate::profile::require_profile_id(owner, account, held)?;
        if crate::profile::rotation_staged_beside(store)
            || store
                .with_file_name(crate::oauth::STAGE_FILE)
                .symlink_metadata()
                .is_ok()
        {
            return Ok(BareItemCarry::Refused);
        }
        let store_value = std::fs::read(store)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let held_login = store_value.as_ref().and_then(|v| v.get("claudeAiOauth"));
        if held_login.is_some() && held_login == item.get("claudeAiOauth") {
            return Ok(BareItemCarry::Saved);
        }
        if !item_login_outranks_store(item, store_value.as_ref()) {
            return Ok(BareItemCarry::Kept);
        }
        match crate::oauth::session_login_copy(store, &parsed) {
            crate::oauth::SessionLoginCopy::Copyable => {}
            crate::oauth::SessionLoginCopy::Spent => return Ok(BareItemCarry::Kept),
            crate::oauth::SessionLoginCopy::Unknown => return Ok(BareItemCarry::Refused),
        }
        crate::profile::refuse_chain_held_elsewhere(store, &parsed, held)?;
        let store_creds =
            store_value.and_then(|v| serde_json::from_value::<ClaudeCredentials>(v).ok());
        let bytes = crate::profile::serialize_credentials_preserving_extra(&parsed, store)?;
        atomic_write_600(store, bytes)
            .with_context(|| format!("failed to write {}", store.display()))?;
        // No anchor removal here, unlike the session copy-back drains: the
        // settle places the item only on a probe or an anchor match, so the
        // carried login is proven and the anchor stays; the worker's lookup
        // re-affirms it (the settle's probe memo answers it, so no request).
        if crate::profile::login_changed(store_creds.as_ref(), &parsed) {
            crate::usage::mark_profile_read_stale(store);
            copied = true;
        }
        Ok(BareItemCarry::Saved)
    })?;
    // The carry copied a session-side login into the store: look it up after
    // the hold (never under it), on a thread that may block; the worker
    // anchors the store's login while the store still holds it.
    if copied {
        crate::actions::spawn_copyback_anchor(store);
    }
    Ok(carry)
}

/// Which writer settles the bare item before it writes: its refusals name
/// the operation they stopped.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BareItemWriter {
    /// A switch, and the guarded relink's own refusal for a first-account
    /// create.
    Switch,
    /// A sign-out whose write first adopts a first login the active account's
    /// live file holds ([`snapshot_active_credentials`]): a switch-off's, and
    /// a switch's onto an account storing no login.
    SignOut,
    /// A sign-out whose write adopts nothing: a delete's or a log-out's. It
    /// reads as [`Self::SignOut`] in every refusal and prompt.
    SignOutOnly,
    /// The startup relink of the active account and a logged-out shell's
    /// heal.
    Relink,
    /// A rename's relink: reads as a relink in every refusal and prompt, but
    /// its retryable settle refusals say to rename again.
    Rename,
    /// A capture whose install replaces the item. It reads as a switch in
    /// every refusal and prompt, but a failed read refuses it outright, where
    /// a switch asks or proves: a capture exists to save the login, and an
    /// unread one cannot be saved.
    Capture,
    /// A write of a login its caller already holds: a stashed capture, or a
    /// reconcile's saved answer. A failed read refuses it as a [`Self::Capture`];
    /// a readable item settles with nothing to place, leaving it to the writer
    /// guard.
    HeldCapture,
}

impl BareItemWriter {
    /// The operation a refusal says it stopped.
    fn verb(self) -> &'static str {
        match self {
            Self::Switch | Self::Capture | Self::HeldCapture => "switching",
            Self::SignOut | Self::SignOutOnly => "signing out",
            Self::Relink | Self::Rename => "relinking",
        }
    }

    /// The operation a prompt offers to go on with.
    pub(crate) fn action(self) -> &'static str {
        match self {
            Self::Switch | Self::Capture | Self::HeldCapture => "switch",
            Self::SignOut | Self::SignOutOnly => "sign out",
            Self::Relink | Self::Rename => "relink",
        }
    }

    /// A refusal's retry advice: a sign-out runs no switch, so it says to try
    /// again; a rename keeps its field open, so it says to rename again; a
    /// startup relink retries on its own, with no switch to run again.
    fn retry_tail(self, when: &str) -> String {
        match self {
            Self::Switch | Self::Capture | Self::HeldCapture => {
                format!("; run the switch again {when}")
            }
            Self::SignOut | Self::SignOutOnly => format!("; try again {when}"),
            Self::Rename => format!("; rename it again {when}"),
            Self::Relink => String::new(),
        }
    }
}

/// What [`settle_bare_item_before_write`] leaves the writer: a line to show
/// the user, the owner it saved the login into (`saved_into`, the `notice`'s
/// own data, so a consumer composes its copy instead of re-parsing the
/// line), and the key of an item it may replace though no store holds it
/// ([`bare_item_may_be_replaced`]'s `placed`).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BareItemSettled {
    pub(crate) notice: Option<BareItemNotice>,
    pub(crate) saved_into: Option<ProfileName>,
    pub(crate) placed: Option<[u8; 32]>,
}

/// The line a settle leaves the user, typed by what its carry did so a
/// surface can head a skipped save; it displays as the sentence alone.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BareItemNotice {
    /// The carry saved the item's login into its owner.
    Saved(String),
    /// The owner is a proxy account, so the login was not saved
    /// ([`unsaved_bare_item_warning`]).
    NotSaved(String),
}

impl std::fmt::Display for BareItemNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saved(line) | Self::NotSaved(line) => f.write_str(line),
        }
    }
}

/// What [`settle_bare_item_before_write`] decided: the writer may go on, or
/// the item holds a login no store saved that the settle cannot place, so
/// only the user can say what happens to it.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BareItemSettle {
    Settled(BareItemSettled),
    NeedsChoice(BareItemUnplaced),
}

/// Why the settle could not place an unsaved bare-item login.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BareItemUnplaced {
    /// A login-holding profile has no cached account id, so it may be the
    /// owner.
    NotCached,
    /// The first two profiles, in roster order, cached with the item's
    /// account id.
    SharedBy(ProfileName, ProfileName),
    /// Every login-holding profile is cached, none with the item's account.
    UnknownAccount,
    /// The access token expired by its own clock, or `/profile` refused it
    /// (401): the owner cannot be looked up until Claude Code refreshes it.
    Expired,
    /// The item could not be read, and it changed since clauth last wrote it,
    /// or clauth holds no record of writing it.
    Unread,
}

#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
impl BareItemUnplaced {
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::NotCached => "its account's id is not cached yet".to_string(),
            Self::SharedBy(first, second) => {
                format!("two profiles share its account ({first}, {second})")
            }
            Self::Expired => "its access token expired or was revoked".to_string(),
            Self::UnknownAccount => "no clauth account is logged in to its account".to_string(),
            Self::Unread => "it could not be read".to_string(),
        }
    }

    /// Whether the prompt offers to save the login. An unread one cannot be.
    pub(crate) fn offers_save(&self) -> bool {
        !matches!(self, Self::Unread)
    }

    /// What a prompt's `replace` costs.
    pub(crate) fn replace_cost(&self) -> &'static str {
        match self {
            Self::Unread => "a login only the Keychain holds is lost for good",
            Self::NotCached | Self::SharedBy(..) | Self::UnknownAccount | Self::Expired => {
                "that account will need a browser login again"
            }
        }
    }

    /// The line a prompt shows under its choices, if any: a refreshed login
    /// can be looked up, an expired one cannot.
    pub(crate) fn tip(&self) -> Option<&'static str> {
        match self {
            Self::Expired => {
                Some("tip: start `claude` once so it refreshes the login, then run this again")
            }
            Self::Unread => Some(
                "tip: run this on the Mac's own screen and allow the Keychain dialog, then clauth \
                 can read it",
            ),
            Self::NotCached | Self::SharedBy(..) | Self::UnknownAccount => None,
        }
    }

    pub(crate) fn question(&self) -> String {
        if matches!(self, Self::Unread) {
            return UNREAD_ITEM_LINE.to_string();
        }
        format!(
            "the macOS Keychain holds a login no clauth account has saved ({}); what should \
             clauth do with it?",
            self.reason()
        )
    }

    /// The refusal of a caller with nobody to ask.
    pub(crate) fn refusal(&self, writer: BareItemWriter) -> anyhow::Error {
        if matches!(self, Self::Unread) {
            return anyhow::Error::new(BareItemUnreadRefusal {
                writer,
                terminal_advice: true,
            });
        }
        anyhow::anyhow!(
            "the macOS Keychain holds a login no clauth account has saved ({}); not {}, so that \
             login is not lost; save it first with:  clauth capture <name>",
            self.reason(),
            writer.verb()
        )
    }
}

/// The bare item's login, alone, when it carries a refresh token no store
/// holds and no spent record names (an expired one included): the login a
/// capture saves. The keys beside it may be another account's, so they stay
/// out.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS capture and item writers; the rule is pinned on every platform"
    )
)]
pub(crate) fn unsaved_bare_item_login(item: &serde_json::Value) -> Option<ClaudeCredentials> {
    let refresh = login_refresh_token(item)?;
    let roster = bare_item_roster();
    let held = !bare_item_token_holders(item, &bare_item_stores(&roster))?.is_empty();
    if held || bare_item_refresh_spent(&roster, refresh) {
        return None;
    }
    let login = serde_json::json!({ "claudeAiOauth": item.get("claudeAiOauth")? });
    serde_json::from_value(login).ok()
}

/// Whether the item's access token expired by its own `expiresAt` (epoch
/// ms). An absent or unparseable one reads as live, so the probe decides.
fn bare_item_expired(item: &serde_json::Value) -> bool {
    let Some(expires_at) = item
        .get("claudeAiOauth")
        .and_then(|login| login.get("expiresAt"))
        .and_then(serde_json::Value::as_i64)
    else {
        return false;
    };
    i64::try_from(crate::usage::now_ms()).is_ok_and(|now| expires_at <= now)
}

/// The `/profile` lookup of an off-loop settle is still running on its
/// worker: the caller retries later, and the next attempt settles off the
/// memoized answer. Never shown: the drain that gets it defers quietly.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS daemon drain; the rule is pinned on every platform"
    )
)]
#[derive(Debug)]
pub(crate) struct BareItemLookupPending;

impl std::fmt::Display for BareItemLookupPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the macOS Keychain login's owner lookup is still running")
    }
}

impl std::error::Error for BareItemLookupPending {}

/// Whether a settle error is [`BareItemLookupPending`].
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS daemon drain; the rule is pinned on every platform"
    )
)]
pub(crate) fn is_bare_item_lookup_pending(e: &anyhow::Error) -> bool {
    e.is::<BareItemLookupPending>()
}

/// Save an unsaved bare-item login into its owner before a switch, sign-out
/// or guarded relink writes over it. The caller holds no state flock: `probe`
/// is the `/profile` lookup (HTTP), and the carry takes its own short hold.
///
/// An item no store needs to save first (no refresh token, a spent one, one
/// a store holds) settles with no probe. An expired one asks with no probe,
/// as does one `/profile` refuses (401: revoked, or a clock behind the
/// server's). Otherwise the probe names the owner: its store takes the login,
/// or already holds a later one (the writer may then replace the item,
/// `placed`); a store mid-rotation, or a failed lookup, refuses the write so
/// the login is not lost. A login-holding profile with no cached account id
/// may be the owner, so before asking, the probe looks up each such
/// profile's own unexpired access token and caches the id it answers. With
/// no single owner the settle asks ([`BareItemSettle::NeedsChoice`]):
/// replacing the item could kill the account it belongs to. A probe
/// answering [`BareItemLookupPending`] passes through as itself.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
pub(crate) fn settle_bare_item_before_write(
    item: &serde_json::Value,
    writer: BareItemWriter,
    mut probe: impl FnMut(&str) -> Result<crate::profile::AccountId>,
) -> Result<BareItemSettle> {
    let settled = |settled: BareItemSettled| Ok(BareItemSettle::Settled(settled));
    let (Some(access), Some(refresh)) = (login_access_token(item), login_refresh_token(item))
    else {
        return settled(BareItemSettled::default());
    };
    let roster = bare_item_roster();
    let stores = bare_item_stores(&roster);
    let held = bare_item_token_holders(item, &stores).is_some_and(|holders| !holders.is_empty());
    if held || bare_item_refresh_spent(&roster, refresh) {
        return settled(BareItemSettled::default());
    }
    if bare_item_expired(item) {
        return Ok(BareItemSettle::NeedsChoice(BareItemUnplaced::Expired));
    }
    let id = match probe(access) {
        Ok(id) => id,
        Err(e) if is_bare_item_lookup_pending(&e) => return Err(e),
        Err(e) if e.is::<crate::usage::ProfileUnauthorized>() => {
            return Ok(BareItemSettle::NeedsChoice(BareItemUnplaced::Expired));
        }
        Err(e) => return Err(bare_item_unplaced_refusal(writer, format!("{e:#}"))),
    };
    let key = crate::usage::identity_key(access);
    let mut anchors = bare_item_anchors(&roster);
    let filled = if bare_item_claimants(&id, &anchors).next().is_none() {
        bare_item_fill_anchors(&stores, &mut anchors, &mut probe)?
    } else {
        Vec::new()
    };
    let mut claimants = bare_item_claimants(&id, &anchors);
    let owner = match (claimants.next(), claimants.next()) {
        (Some(owner), None) => owner,
        (Some(first), Some(second)) => {
            return Ok(BareItemSettle::NeedsChoice(BareItemUnplaced::SharedBy(
                first.clone(),
                second.clone(),
            )));
        }
        (None, _) => {
            let uncached = stores
                .iter()
                .any(|(name, store)| bare_item_uncached_holder(name, store, &anchors));
            return Ok(BareItemSettle::NeedsChoice(if uncached {
                BareItemUnplaced::NotCached
            } else {
                BareItemUnplaced::UnknownAccount
            }));
        }
    };
    let carried = bare_item_owner_account(owner, &filled)
        .and_then(|account| carry_bare_item_login_into(owner, account.as_ref(), item))
        .with_context(|| format!("saving the macOS Keychain login into {owner}"))?;
    match carried {
        BareItemCarry::Saved => settled(BareItemSettled {
            notice: Some(BareItemNotice::Saved(bare_item_saved_line(owner.as_str()))),
            saved_into: Some(owner.clone()),
            placed: None,
        }),
        BareItemCarry::Kept => settled(BareItemSettled {
            notice: None,
            saved_into: None,
            placed: Some(key),
        }),
        // As a session's carry skips a proxy store: the writer replaces the
        // item, and the login is not saved.
        BareItemCarry::ProxyAccount => settled(BareItemSettled {
            notice: unsaved_bare_item_warning(
                owner,
                crate::profile::active_profile_name().as_ref(),
                UnsavedLogin::bare_item(&id, item),
            )
            .map(BareItemNotice::NotSaved),
            saved_into: None,
            placed: Some(key),
        }),
        BareItemCarry::Refused => Err(bare_item_owner_refusal(owner, writer)),
    }
}

/// The refusal of a writer whose item belongs to `owner`, whose store cannot
/// take the login now.
fn bare_item_owner_refusal(owner: &ProfileName, writer: BareItemWriter) -> anyhow::Error {
    anyhow::anyhow!(
        "the macOS Keychain holds {owner}'s login, but {owner}'s saved login is mid-rotation or \
         unreadable; not {}, so that login is not lost{}",
        writer.verb(),
        writer.retry_tail("in a minute")
    )
}

/// What the save a user picked for an unsaved bare-item login does: carry it
/// into the profile already cached with its account, or capture it into a
/// new profile, with the account id the lookup proved for it, if any.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS prompt and TUI modal; the rule is pinned on every platform"
    )
)]
#[derive(Debug, Clone)]
pub(crate) enum BareItemSave {
    /// Nothing to save: the item's login is saved, spent, or gone.
    Nothing,
    /// The one profile cached with the login's account.
    Owner(ProfileName),
    /// The first two profiles, in roster order, cached with the login's
    /// account: the user picks which one takes it, since the login may be
    /// either one's chain.
    Owners(ProfileName, ProfileName),
    /// No profile is cached with the login's account: a new one takes it.
    NewProfile {
        login: ClaudeCredentials,
        account: Option<crate::profile::AccountId>,
    },
}

/// [`BareItemSave`] for `item`. The account id comes from the probe memo
/// alone (a token's account never changes), so this spends no HTTP: an item
/// never probed, or whose probe failed, saves into a new unproven profile.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS prompt and TUI modal; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_save(item: &serde_json::Value) -> BareItemSave {
    let (Some(login), Some(access)) = (unsaved_bare_item_login(item), login_access_token(item))
    else {
        return BareItemSave::Nothing;
    };
    let account = match bare_item_probe_memo(&crate::usage::identity_key(access)) {
        Some(Ok(id)) => Some(id),
        Some(Err(_)) | None => None,
    };
    if let Some(id) = &account {
        let anchors = bare_item_anchors(&bare_item_roster());
        let mut claimants = bare_item_claimants(id, &anchors);
        match (claimants.next(), claimants.next()) {
            (Some(owner), None) => return BareItemSave::Owner(owner.clone()),
            (Some(first), Some(second)) => {
                return BareItemSave::Owners(first.clone(), second.clone());
            }
            (None, _) => {}
        }
    }
    BareItemSave::NewProfile { login, account }
}

/// Carry the item's login into `owner` for [`BareItemSave::Owner`], or the
/// one the user picked of [`BareItemSave::Owners`], while `owner` still holds
/// `account`, the [`crate::profile::ProfileId`] claimed when the save named
/// it: a store that already holds a later login keeps it, and one that
/// cannot take it refuses as the settle would. A kept store answers the key
/// the writer may replace the item by, as the settle's own carry does (the
/// item strands nothing), since settling again cannot place an item two
/// profiles claim; a saved one answers `None`, and the settle again finds the
/// item held. `writer` is the settle writer the question that asked for the
/// save was raised under; only the refusal's words read it.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS prompt and TUI modal; the rule is pinned on every platform"
    )
)]
pub(crate) fn save_bare_item_into(
    owner: &ProfileName,
    account: &crate::profile::ProfileId,
    item: &serde_json::Value,
    writer: BareItemWriter,
) -> Result<Option<[u8; 32]>> {
    crate::actions::refuse_relogin_off_proxy(owner)?;
    let carried = carry_bare_item_login_into(owner, Some(account), item)
        .with_context(|| format!("saving the macOS Keychain login into {owner}"))?;
    match carried {
        BareItemCarry::Saved => Ok(None),
        BareItemCarry::Kept => Ok(bare_item_login_key(item)),
        // Re-created as a proxy account since the check above.
        BareItemCarry::ProxyAccount => crate::actions::refuse_relogin_off_proxy(owner)
            .and(Err(bare_item_owner_refusal(owner, writer))),
        BareItemCarry::Refused => Err(bare_item_owner_refusal(owner, writer)),
    }
}

/// [`save_bare_item_into`] by the claim [`claim_bare_item_owner`] answered for
/// `owner`: no claim (a proxy account when the save named it) refuses with
/// the re-login refusal, or, once the name is no proxy account, as a save
/// into a name re-created since.
pub(crate) fn save_bare_item_into_claimed(
    owner: &ProfileName,
    account: Option<&crate::profile::ProfileId>,
    item: &serde_json::Value,
    writer: BareItemWriter,
) -> Result<Option<[u8; 32]>> {
    match account {
        Some(account) => save_bare_item_into(owner, account, item, writer),
        None => {
            crate::actions::refuse_relogin_off_proxy(owner)?;
            Err(bare_item_owner_unclaimed(owner))
        }
    }
}

/// The refusal of a save into `owner` with no claim, once `owner` is no proxy
/// account: the name was re-created since the save named it, as
/// [`crate::profile::require_profile_id`] refuses one.
pub(crate) fn bare_item_owner_unclaimed(owner: &ProfileName) -> anyhow::Error {
    anyhow::anyhow!("profile '{owner}' no longer exists")
        .context(format!("saving the macOS Keychain login into {owner}"))
}

/// The [`crate::profile::ProfileId`] a bare-item save into `owner` lands by,
/// claimed as the save names `owner`, before any wait. A proxy account is
/// never claimed, since a claim may mint an id into its `config.toml`: it
/// answers `None`, and a save into it is refused
/// ([`save_bare_item_into_claimed`]).
pub(crate) fn claim_bare_item_owner(
    owner: &ProfileName,
) -> Result<Option<crate::profile::ProfileId>> {
    claim_unless_proxy_account(owner)
        .with_context(|| format!("saving the macOS Keychain login into {owner}"))
}

/// `name`'s [`crate::profile::ProfileId`], claimed under one state-flock hold
/// unless `name` is a proxy account ([`adopt_skips_proxy_account`]), which
/// answers `None`: a claim may mint an id into its `config.toml`. Every
/// bare-item claim goes through here.
fn claim_unless_proxy_account(name: &ProfileName) -> Result<Option<crate::profile::ProfileId>> {
    with_state_lock(|_held| {
        if adopt_skips_proxy_account(name) {
            return Ok(None);
        }
        crate::profile::claim_profile_id(name).map(Some)
    })
}

/// The [`crate::usage::identity_key`] of the item's access token: which
/// login the item holds, for a writer guard or a question about it.
pub(crate) fn bare_item_login_key(item: &serde_json::Value) -> Option<[u8; 32]> {
    login_access_token(item).map(crate::usage::identity_key)
}

/// The key a writer guard needs to replace `item` once the user chose to
/// ([`BareItemPlacement::enter`]); `None` when the item holds nothing to
/// strand.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS prompt and TUI modal; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_replacement(item: &serde_json::Value) -> Option<[u8; 32]> {
    unsaved_bare_item_login(item)?;
    bare_item_login_key(item)
}

/// The settle without HTTP, for a caller that must not wait on the network
/// (the daemon's run loop): `/profile` answers come from the probe memo, and
/// a token with none kicks `kick` (a detached lookup that fills the memo)
/// and answers [`BareItemLookupPending`] for the caller to retry. A memoized
/// failure refuses as a failed lookup does.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS daemon drain; the rule is pinned on every platform"
    )
)]
pub(crate) fn settle_bare_item_off_loop(
    item: &serde_json::Value,
    writer: BareItemWriter,
    mut kick: impl FnMut(&str),
) -> Result<BareItemSettle> {
    settle_bare_item_before_write(item, writer, |access| {
        match bare_item_probe_memo(&crate::usage::identity_key(access)) {
            Some(Ok(id)) => Ok(id),
            Some(Err(failure)) => Err(failure.into_error()),
            None => {
                kick(access);
                Err(BareItemLookupPending.into())
            }
        }
    })
}

/// How long a found account id for a bare-item token is kept for
/// [`settle_bare_item_off_loop`] and [`bare_item_save`]: the leg's window. An
/// account id never changes for a token.
const BARE_ITEM_PROBE_MEMO_TTL_MS: u64 = BARE_ITEM_PROBE_SUPPRESS_TTL_MS;

/// How long a failed lookup is kept: long enough that the daemon's drain,
/// retrying every few seconds, refuses off it instead of kicking a lookup per
/// attempt, short enough that one transient failure (a network blip, a 5xx)
/// is looked up again inside the drain's retry window rather than blocking
/// every auto-switch for the found-id window.
const BARE_ITEM_PROBE_FAILURE_TTL_MS: u64 = 30 * 1000;

/// A memoized failed `/profile` lookup: its cause, and whether the endpoint
/// refused the token (401), which the settle asks about rather than refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BareItemProbeFailure {
    cause: String,
    unauthorized: bool,
}

impl BareItemProbeFailure {
    fn of(e: &anyhow::Error) -> Self {
        Self {
            cause: format!("{e:#}"),
            unauthorized: e.is::<crate::usage::ProfileUnauthorized>(),
        }
    }

    fn into_error(self) -> anyhow::Error {
        if self.unauthorized {
            crate::usage::ProfileUnauthorized.into()
        } else {
            anyhow::anyhow!("{}", self.cause)
        }
    }
}

/// A memoized `/profile` answer: the account id, or the failure.
type BareItemProbed = std::result::Result<crate::profile::AccountId, BareItemProbeFailure>;

/// Per item access-token hash, the epoch-ms its answer expires at, then the
/// answer.
type BareItemProbeMemo = HashMap<[u8; 32], (u64, BareItemProbed)>;

/// [`BareItemProbeMemo`] for the process. Same leaf rank as the oauth probe
/// memos; never held with another lock.
static BARE_ITEM_PROBED: LazyLock<RankedMutex<BareItemProbeMemo, rank::IdentityMemo>> =
    LazyLock::new(|| RankedMutex::new(HashMap::new()));

fn bare_item_probe_memo(key: &[u8; 32]) -> Option<BareItemProbed> {
    let now = crate::usage::now_ms();
    let probed = BARE_ITEM_PROBED.lock().ok()?;
    probed
        .get(key)
        .filter(|(until, _)| now < *until)
        .map(|(_, answer)| answer.clone())
}

fn memoize_bare_item_probe(key: [u8; 32], answer: BareItemProbed) {
    let now = crate::usage::now_ms();
    let ttl = if answer.is_ok() {
        BARE_ITEM_PROBE_MEMO_TTL_MS
    } else {
        BARE_ITEM_PROBE_FAILURE_TTL_MS
    };
    if let Ok(mut probed) = BARE_ITEM_PROBED.lock() {
        probed.retain(|_, (until, _)| now < *until);
        probed.insert(key, (now + ttl, answer));
    }
}

/// The `/profile` lookup for a bare-item token, recorded in the probe memo.
/// A remembered account id is reused (it cannot change); a remembered
/// failure is tried again, since a user retrying asks for a fresh lookup.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers; the rule is pinned on every platform"
    )
)]
fn probe_bare_item_memoized(
    access: &str,
    probe: impl FnOnce(&str) -> Result<crate::profile::AccountId>,
) -> Result<crate::profile::AccountId> {
    let key = crate::usage::identity_key(access);
    if let Some(Ok(id)) = bare_item_probe_memo(&key) {
        return Ok(id);
    }
    let answer = probe(access);
    memoize_bare_item_probe(
        key,
        match &answer {
            Ok(id) => Ok(id.clone()),
            Err(e) => Err(BareItemProbeFailure::of(e)),
        },
    );
    answer
}

/// How long a bare-item login the leg could not place waits before the leg
/// spends another `/profile` probe or warns about it again: the
/// `STORED_PROBE_SUPPRESS_TTL_MS` window, for the same reason (a token that
/// proved nothing once proves nothing every 30 s).
const BARE_ITEM_PROBE_SUPPRESS_TTL_MS: u64 = 15 * 60 * 1000;

/// Per item access-token hash, the earliest epoch-ms the leg may handle that
/// login again. Same leaf rank as the oauth probe memos; never held with
/// another lock.
static BARE_ITEM_PROBE_SUPPRESSED: LazyLock<
    RankedMutex<HashMap<[u8; 32], u64>, rank::IdentityMemo>,
> = LazyLock::new(|| RankedMutex::new(HashMap::new()));

fn bare_item_probe_due(key: &[u8; 32]) -> bool {
    let now = crate::usage::now_ms();
    let Ok(suppressed) = BARE_ITEM_PROBE_SUPPRESSED.lock() else {
        return true;
    };
    suppressed
        .get(key)
        .is_none_or(|not_before| now >= *not_before)
}

fn suppress_bare_item_probe(key: &[u8; 32]) {
    if let Ok(mut suppressed) = BARE_ITEM_PROBE_SUPPRESSED.lock() {
        suppressed.insert(
            *key,
            crate::usage::now_ms() + BARE_ITEM_PROBE_SUPPRESS_TTL_MS,
        );
    }
}

/// The daemon leg over the bare item, as already read: save another account's
/// login into its owner, then put `active`'s back through `restore` (which
/// signs the item out for a keyless or absent `active`); adopt the active
/// account's own successor into its store and restore nothing; restore over
/// a login a store already holds or the server already consumed; with no
/// single owner, write nothing and say so. A login-holding profile with no
/// cached account id may be the owner, so before calling the item
/// unclaimed the leg looks up each such profile's own unexpired access token
/// as the settle does ([`bare_item_fill_anchors`]). `probe` resolves an access token
/// to its account id (`usage::probe_account_uuid`); `restore` writes the
/// active login into the item, handed the key of an item it may replace
/// though no store holds it ([`bare_item_may_be_replaced`]), and reports
/// whether it landed.
///
/// One token is handled at most once per [`BARE_ITEM_PROBE_SUPPRESS_TTL_MS`]
/// unless its item was put right: every arm that leaves it as it was spends
/// the window, so a standing item costs one probe and one line per window.
///
/// Runs with no state flock held: the probe is HTTP, and each store write
/// takes its own short hold ([`carry_bare_item_login_into`]).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn correct_bare_item(
    item: &serde_json::Value,
    active: Option<&ProfileName>,
    mut probe: impl FnMut(&str) -> Result<crate::profile::AccountId>,
    restore: impl Fn(Option<&[u8; 32]>) -> Result<bool>,
) {
    let role = crate::logline::role(crate::logline::stamped());
    let Some(access) = login_access_token(item) else {
        return;
    };
    let roster = bare_item_roster();
    let stores = bare_item_stores(&roster);
    let login = classify_bare_item_login(item, active, &stores);
    if matches!(login, BareItemLogin::Inert | BareItemLogin::ActiveOwn) {
        return;
    }
    let key = crate::usage::identity_key(access);
    if !bare_item_probe_due(&key) {
        return;
    }
    let tail = bare_item_restore_tail(active);
    let putting_back = active.filter(|active| bare_item_active_has_login(active));
    let put_back = |placed: Option<&[u8; 32]>| {
        let restored = match putting_back {
            Some(active) => restore(placed)
                .with_context(|| format!("putting {active}'s login back into the macOS Keychain")),
            None => restore(placed),
        };
        match restored {
            Ok(true) => return true,
            Ok(false) => {}
            Err(e) => logline!("{role}: {e:#}"),
        }
        suppress_bare_item_probe(&key);
        false
    };
    let left_as_saved = |owner: &ProfileName| {
        logline!(
            "{role}: the macOS Keychain held {owner}'s login, which {owner} already has saved or \
             has replaced with a newer one; {tail}"
        );
    };
    let leave = |line: &str| {
        suppress_bare_item_probe(&key);
        logline!("{role}: {line}");
    };
    if let BareItemLogin::Foreign { owner } = &login {
        if put_back(None) {
            left_as_saved(owner);
        }
        return;
    }
    let holders = bare_item_token_holders(item, &stores).unwrap_or_default();
    // Two stores hold it: it is saved, though neither can be told apart as
    // its home, so nothing is carried and the restore strands nothing.
    if holders.len() > 1 {
        put_back(None);
        return;
    }
    // A mint no store holds carries nothing single-use to strand. The macOS
    // leg repairs a rolling bearer before it gets here, unless no account is
    // active to take its place.
    let Some(refresh) = login_refresh_token(item) else {
        return;
    };
    if bare_item_refresh_spent(&roster, refresh) {
        if put_back(None) {
            logline!(
                "{role}: the macOS Keychain held a login that no longer works (its token was \
                 already rotated); {tail}"
            );
        }
        return;
    }
    // `/profile` answers 401 for an expired access token for good, and the
    // login may be its account's only live one: Claude Code's next refresh
    // makes it lookable again.
    if bare_item_expired(item) {
        return leave(
            "the macOS Keychain holds an expired login no clauth account has saved; left it in \
             place until Claude Code refreshes it",
        );
    }
    let id = match probe(access) {
        Ok(id) => id,
        Err(e) => {
            return leave(&format!(
                "the macOS Keychain holds a login no clauth account has saved, and clauth could \
                 not look up its owner ({e:#}); left it in place, trying again in 15 minutes"
            ));
        }
    };
    let mut anchors = bare_item_anchors(&roster);
    let filled = if bare_item_claimants(&id, &anchors).next().is_none() {
        // The leg's lookup runs inline and never answers pending, the fill's
        // only error; a holder whose lookup failed stays uncached.
        bare_item_fill_anchors(&stores, &mut anchors, &mut probe).unwrap_or_default()
    } else {
        Vec::new()
    };
    let probed = profile_for_account_id(&id, &anchors);
    let (owner, adopt) = match bare_item_correction(&login, probed, active) {
        BareItemCorrection::Rescue { owner } => (owner, false),
        BareItemCorrection::AdoptIntoActive => match active {
            Some(active) => (active.clone(), true),
            None => return leave(BARE_ITEM_UNCLAIMED_LINE),
        },
        BareItemCorrection::Nothing | BareItemCorrection::Warn => {
            return leave(BARE_ITEM_UNCLAIMED_LINE);
        }
    };
    let carried = bare_item_owner_account(&owner, &filled)
        .and_then(|account| carry_bare_item_login_into(&owner, account.as_ref(), item))
        .with_context(|| format!("saving the macOS Keychain login into {owner}"));
    match (carried, adopt) {
        (Err(e), _) => leave(&format!("{e:#}")),
        (Ok(BareItemCarry::Refused), _) => leave(&bare_item_owner_busy_line(owner.as_str())),
        // As a session's carry skips a proxy store: the item stays where
        // Claude Code left it, and nothing is restored over it.
        (Ok(BareItemCarry::ProxyAccount), _) => {
            match unsaved_bare_item_warning(&owner, active, UnsavedLogin::bare_item(&id, item)) {
                Some(warning) => leave(&warning),
                None => suppress_bare_item_probe(&key),
            }
        }
        (Ok(BareItemCarry::Saved), true) => {
            logline!(
                "{role}: the macOS Keychain holds {owner}'s own login, refreshed by Claude Code; \
                 saved it into {owner}"
            );
        }
        (Ok(BareItemCarry::Kept), true) => {
            if put_back(Some(&key)) {
                logline!(
                    "{role}: the macOS Keychain held an older login of {owner}'s; put its \
                     current one back"
                );
            }
        }
        (Ok(BareItemCarry::Saved), false) => match putting_back {
            Some(active) if put_back(None) => {
                logline!(
                    "{role}: {}",
                    foreign_item_rescued_line(owner.as_str(), active.as_str())
                );
            }
            None if put_back(None) => {
                logline!(
                    "{role}: {} and {tail}",
                    bare_item_saved_line(owner.as_str())
                );
            }
            // The save landed though the restore did not: say so on its own.
            Some(_) | None => logline!("{role}: {}", bare_item_saved_line(owner.as_str())),
        },
        (Ok(BareItemCarry::Kept), false) => {
            if put_back(Some(&key)) {
                left_as_saved(&owner);
            }
        }
    }
}

/// macOS: the bare item as it is now, read outside any state-flock hold under
/// its own `security` budget; `Ok(None)` for no item, `Err` for a read that
/// failed (a locked keychain, a spent budget), for a caller that must tell
/// the two apart.
#[cfg(target_os = "macos")]
pub(crate) fn try_read_bare_keychain_item() -> Result<Option<serde_json::Value>> {
    with_bare_item_budget(|| crate::keychain::read_blob_for_service(CLAUDE_KEYCHAIN_SERVICE))
}

/// macOS: `legs` on the bare item outside any state-flock hold, under their own
/// `security` budget.
#[cfg(target_os = "macos")]
fn with_bare_item_budget<T>(legs: impl FnOnce() -> T) -> T {
    crate::lock::with_keychain_budget(crate::lock::SUBPROCESS_BUDGET, legs)
}

/// macOS: [`try_read_bare_keychain_item`] for a writer about to find the item:
/// `None` for no item or a failed read, where the writer keeps its own
/// handling of an unreadable item.
#[cfg(target_os = "macos")]
pub(crate) fn read_bare_keychain_item() -> Option<serde_json::Value> {
    try_read_bare_keychain_item().ok().flatten()
}

/// macOS: the refusal of a capture whose install would replace an item that
/// failed to read, `read_err` as its cause.
#[cfg(target_os = "macos")]
pub(crate) fn unread_item_capture_refusal(read_err: anyhow::Error) -> anyhow::Error {
    read_err.context("could not read the macOS Keychain, so nothing was captured")
}

/// What `writer`'s settle found of the bare item.
#[cfg(target_os = "macos")]
enum BareItemRead {
    /// The item, or `None` for nothing a settle need judge: no item, or a
    /// failed read the write may go on over.
    Found(Option<serde_json::Value>),
    /// A failed read only the user can answer for.
    Unread,
}

/// macOS: the bare item for `writer`'s settle. A failed read refuses a capture
/// outright. Every other writer goes on with no item under a
/// [`BareItemPlacement::replacing_unread`] permit, over an item provably
/// clauth's own ([`crate::keychain::unread_bare_item_unchanged`]), over a read
/// that failed with bytes (an unparseable item, whose quarantine saves them),
/// and for a sign-out over exit 36, which leaves the item alone — unless the
/// writer says its write first adopts ([`BareItemWriter::SignOut`]) and a
/// first login is pending for it ([`first_login_adoption_pending`]), which
/// the settle must ask about; else the read is [`BareItemRead::Unread`]. This
/// early check is what lands a refusal ahead of a browser login, a token
/// refresh or a state change; the sinks in `keychain.rs` hold for the gap
/// between this read and the write's.
#[cfg(target_os = "macos")]
fn read_bare_item_for(writer: BareItemWriter) -> Result<BareItemRead> {
    let read_err = match try_read_bare_keychain_item() {
        Ok(item) => return Ok(BareItemRead::Found(item)),
        Err(read_err) => read_err,
    };
    if matches!(
        writer,
        BareItemWriter::Capture | BareItemWriter::HeldCapture
    ) {
        return Err(unread_item_capture_refusal(read_err));
    }
    // A read that failed WITH BYTES (an unparseable item) keeps the old rule
    // for every writer but a capture: the write goes on, and the sink
    // quarantines the bytes before it overwrites or deletes them.
    if crate::keychain::read_failed_with_bytes(&read_err) {
        return Ok(BareItemRead::Found(None));
    }
    let skips = !failed_read_degrades_to_delete(crate::keychain::classified_exit(&read_err))
        && match writer {
            BareItemWriter::SignOutOnly => true,
            BareItemWriter::SignOut => !first_login_adoption_pending(),
            BareItemWriter::Switch
            | BareItemWriter::Relink
            | BareItemWriter::Rename
            | BareItemWriter::Capture
            | BareItemWriter::HeldCapture => false,
        };
    Ok(
        if skips
            || bare_item_replacing_unread()
            || with_bare_item_budget(crate::keychain::unread_bare_item_unchanged)
        {
            BareItemRead::Found(None)
        } else {
            BareItemRead::Unread
        },
    )
}

/// Whether the active account's live file holds a first login for a
/// [`BareItemWriter::SignOut`] write to adopt: the [`is_first_login`] its
/// snapshot adopts on, over the account the state file names active, which
/// that write mirrors before it snapshots. Its sign-out over exit 36 skips
/// only while no login is pending, since the adoption would then refuse over
/// the unread item and a rerun meet the same refusal, so the settle asks. A
/// path that cannot resolve answers pending, so the settle asks; a state
/// file that cannot be read answers not pending, since the write fails on
/// that same read before it moves anything.
#[cfg(target_os = "macos")]
fn first_login_adoption_pending() -> bool {
    crate::profile::load_app_state()
        .ok()
        .and_then(|state| state.active_profile.as_ref().cloned())
        .is_some_and(|active| is_first_login(&active).unwrap_or(true))
}

/// macOS: [`settle_bare_item_before_write`] over the bare item as it is now,
/// for a switch, sign-out, capture or guarded-relink entry point to run before
/// it takes the config guard or the state flock. Hand a settled `placed` to the
/// write through [`BareItemPlacement::enter`] and show its `notice`; a
/// [`BareItemSettle::NeedsChoice`] is the caller's to ask about, or to refuse
/// with [`BareItemUnplaced::refusal`] where nobody can answer.
#[cfg(target_os = "macos")]
pub(crate) fn settle_bare_keychain_item(writer: BareItemWriter) -> Result<BareItemSettle> {
    let settled = Ok(BareItemSettle::Settled(BareItemSettled::default()));
    if !crate::keychain::enabled() {
        return settled;
    }
    let item = match read_bare_item_for(writer)? {
        BareItemRead::Found(Some(item)) if writer != BareItemWriter::HeldCapture => item,
        BareItemRead::Found(_) => return settled,
        BareItemRead::Unread => {
            return Ok(BareItemSettle::NeedsChoice(BareItemUnplaced::Unread));
        }
    };
    settle_bare_item_before_write(&item, writer, |access| {
        probe_bare_item_memoized(access, crate::usage::probe_account_uuid)
    })
}

/// Whether a drain may spend its item read out of the Keychain budget its
/// tick armed (`left`, `None` when none is armed): only while one `security`
/// call (`per_call`) still fits. The install mirror's own clamp refuses a
/// window the read spent.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS daemon drain; the rule is pinned on every platform"
    )
)]
pub(crate) fn bare_item_read_affordable(
    left: Option<std::time::Duration>,
    per_call: std::time::Duration,
) -> bool {
    left.is_none_or(|left| left >= per_call)
}

/// macOS: [`settle_bare_item_off_loop`] over the bare item as it is now, for
/// the daemon's run loop: its `/profile` lookup runs on
/// [`probe_bare_item_detached`]'s worker, and until it answers this fails
/// with [`BareItemLookupPending`], as it does without reading the item while
/// the tick's Keychain budget cannot afford the read
/// ([`bare_item_read_affordable`]). With nobody to ask, an item it cannot
/// place refuses ([`BareItemUnplaced::refusal`]).
#[cfg(target_os = "macos")]
pub(crate) fn settle_bare_keychain_item_off_loop(
    writer: BareItemWriter,
) -> Result<BareItemSettled> {
    if !crate::keychain::enabled() {
        return Ok(BareItemSettled::default());
    }
    if !bare_item_read_affordable(
        crate::lock::armed_budget_remaining(),
        crate::keychain::SECURITY_TIMEOUT,
    ) {
        return Err(BareItemLookupPending.into());
    }
    let item = match read_bare_item_for(writer)? {
        BareItemRead::Found(Some(item)) => item,
        BareItemRead::Found(None) => return Ok(BareItemSettled::default()),
        BareItemRead::Unread => return Err(BareItemUnplaced::Unread.refusal(writer)),
    };
    match settle_bare_item_off_loop(&item, writer, probe_bare_item_detached)? {
        BareItemSettle::Settled(settled) => Ok(settled),
        BareItemSettle::NeedsChoice(unplaced) => Err(unplaced.refusal(writer)),
    }
}

/// Clears its in-flight flag when a detached worker ends, a panic or a
/// failed spawn included, so one bad run never shuts the latch for good.
#[cfg(target_os = "macos")]
struct InFlight(&'static std::sync::atomic::AtomicBool);

#[cfg(target_os = "macos")]
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Set while a [`probe_bare_item_detached`] worker runs.
#[cfg(target_os = "macos")]
static BARE_ITEM_PROBE_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// macOS: the `/profile` lookup for `access` on a named detached worker,
/// its answer recorded in the probe memo, so the daemon's run loop never
/// waits on the request throttle or the HTTP deadline. A lookup still
/// running is left to finish: the caller retries off the memo.
#[cfg(target_os = "macos")]
fn probe_bare_item_detached(access: &str) {
    use std::sync::atomic::Ordering;

    if BARE_ITEM_PROBE_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let claim = InFlight(&BARE_ITEM_PROBE_IN_FLIGHT);
    let access = access.to_string();
    let spawned = std::thread::Builder::new()
        .name("clauth-bare-item-probe".to_string())
        .spawn(move || {
            let _claim = claim;
            let _ = probe_bare_item_memoized(&access, crate::usage::probe_account_uuid);
        });
    if let Err(e) = spawned {
        logline!(
            "{}: {}",
            crate::logline::role(crate::logline::stamped()),
            bare_item_probe_unstarted_line(&e)
        );
    }
}

/// The owner lookup's line when its worker thread cannot start.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS owner lookup; the text is pinned on every platform"
    )
)]
fn bare_item_probe_unstarted_line(e: &std::io::Error) -> String {
    format!("could not start the macOS Keychain owner lookup: {e}")
}

/// macOS: the daemon's ~30 s leg over the bare item ([`correct_bare_item`]):
/// read it fresh, outside any state-flock hold, against the active profile
/// on disk now. A read that fails (a locked keychain, a spent budget) skips
/// the leg until the next one. Runs on [`correct_bare_keychain_item_detached`]'s
/// worker.
#[cfg(target_os = "macos")]
fn correct_bare_keychain_item() {
    if !crate::keychain::enabled() {
        return;
    }
    let Ok(state) = crate::profile::load_app_state() else {
        return;
    };
    let active = state.active_profile;
    let Some(item) = read_bare_keychain_item() else {
        return;
    };
    // With no active account the leg below leaves such an item in place.
    if let Some(active) = active.as_ref()
        && holds_unsaved_rolling_copy(&item)
    {
        correct_rolling_copy(active, &item);
        return;
    }
    correct_bare_item(
        &item,
        active.as_ref(),
        |access| probe_bare_item_memoized(access, crate::usage::probe_account_uuid),
        |placed| restore_bare_item(active.as_ref(), placed),
    );
}

/// macOS: the leg over `item`, a rolling bearer no store holds
/// ([`holds_unsaved_rolling_copy`]): no `/profile` lookup, since nothing in it
/// needs saving, but `active`'s login back in its place. A failed write spends
/// the window [`correct_bare_item`]'s arms do; an item left because `active`'s
/// own login has expired is judged again on the next pass.
#[cfg(target_os = "macos")]
fn correct_rolling_copy(active: &ProfileName, item: &serde_json::Value) {
    let Some(key) = bare_item_login_key(item).filter(bare_item_probe_due) else {
        return;
    };
    if let Err(e) = repair_bare_item(active, SlotRepair::StaleCopy, Some(item), None) {
        suppress_bare_item_probe(&key);
        logline!("{}: {e:#}", crate::logline::role(crate::logline::stamped()));
    }
}

/// Set while a [`correct_bare_keychain_item_detached`] worker runs.
#[cfg(target_os = "macos")]
static BARE_ITEM_LEG_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// macOS: [`correct_bare_keychain_item`] on a named detached worker, so its
/// blocking calls (the `security` read, the `/profile` probe behind the
/// shared request throttle, the store and item writes) never hold the
/// daemon's run loop past its watchdog. A leg still running when the next is
/// due is left to finish: the next one starts on a later tick.
#[cfg(target_os = "macos")]
pub(crate) fn correct_bare_keychain_item_detached() {
    use std::sync::atomic::Ordering;

    if !crate::keychain::enabled() || BARE_ITEM_LEG_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let claim = InFlight(&BARE_ITEM_LEG_IN_FLIGHT);
    let spawned = std::thread::Builder::new()
        .name("clauth-bare-keychain-item".to_string())
        .spawn(move || {
            let _claim = claim;
            correct_bare_keychain_item();
        });
    if let Err(e) = spawned {
        logline!(
            "{}: {}",
            crate::logline::role(crate::logline::stamped()),
            bare_item_leg_unstarted_line(&e)
        );
    }
}

/// The daemon leg's line when its worker thread cannot start.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the caller is the macOS daemon leg; the text is pinned on every platform"
    )
)]
fn bare_item_leg_unstarted_line(e: &impl std::fmt::Display) -> String {
    format!("could not start the macOS Keychain check: {e}")
}

/// macOS: put `active`'s login back into the bare item, or sign the item out
/// when `active` stores no readable login (a torn store reads as none) or
/// there is no active profile, skipped when a switch landed since the leg read
/// the active profile.
///
/// A rotation staged for `active` lands first, under its rotation guard, so
/// the item never takes a pair whose refresh token was already sent. A stage
/// that cannot land (a torn store beside it, which
/// [`crate::oauth::land_stage_for_install`] refuses) fails the restore before
/// the mirror reads the store, leaving the item as it was. A read failing past
/// the leg's own goes on under the daemon's permit.
///
/// The `security` read, write and verify run inside the state-flock hold,
/// like a switch's: the hold is what orders this write against a switch's,
/// so a peer waits up to the subprocess budget on a stuck keychain, as it
/// does behind a switch.
#[cfg(target_os = "macos")]
pub(crate) fn restore_bare_item(
    active: Option<&ProfileName>,
    placed: Option<&[u8; 32]>,
) -> Result<bool> {
    let _permit = BareItemPlacement::enter(None).replacing_unread();
    // A stage beside the store must land before the mirror reads it; one over a
    // torn store fails here instead of letting the mirror read the torn bytes.
    let _rotation = match active {
        Some(active) if install_source_path(active).is_ok_and(|path| path.exists()) => {
            let guard = crate::runtime::RotationGuard::acquire(active)?;
            crate::oauth::land_stage_for_install(active, &guard)
                .map_err(|refused| anyhow::anyhow!("{}", refused.text_with_status()))?;
            Some(guard)
        }
        Some(_) | None => None,
    };
    with_state_lock(|_held| {
        let state = crate::profile::load_app_state()?;
        if state.active_profile.as_ref() != active {
            return Ok(false);
        }
        let preserve = preserve_non_login_keys();
        let Some(active) = active else {
            let refused = std::cell::Cell::new(false);
            let may_replace = |item: &serde_json::Value| {
                let may = bare_item_may_be_replaced(item, placed);
                refused.set(!may);
                may
            };
            let signed_out = crate::keychain::keychain_sign_out(preserve, may_replace, |item| {
                preserve && sync_item_into_its_store(item, None)
            })?;
            return Ok(signed_out && !refused.get());
        };
        let target = install_source_path(active)?;
        let linkable = linkable_install_source(&target);
        // `SignOut`: an active profile storing no login leaves the item
        // serving nobody, never the account it held.
        keychain_mirror_source(
            &target,
            linkable,
            AbsentSource::SignOut,
            preserve,
            placed,
            None,
        )
        .map(|written| written == ItemWrite::Landed)
    })
}

/// Which logins in a live slot (the bare Keychain item, a regular live file) a
/// repair may put the active account's login over.
#[derive(Debug, Clone, Copy)]
enum SlotRepair<'a> {
    /// A rolling bearer no store holds any more ([`holds_unsaved_rolling_copy`]).
    StaleCopy,
    /// The above, plus what a stamp of the active account's sidecar makes
    /// stale: `replaced`, the bearer the stamp took out of the install source,
    /// the pair whose bearer the stamp copied, and a slot holding no login.
    Stamp { replaced: Option<&'a str> },
}

/// Whose login a repair replaces, which decides what survives beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotLogin {
    /// The active account's own earlier login, or none: the keys beside it are
    /// that account's.
    Own,
    /// A rolling bearer of an account nothing names any more: the keys beside
    /// it may be another account's.
    StaleCopy,
}

impl SlotRepair<'_> {
    /// Whose login `held`, a slot's content, is when `source` may replace it,
    /// or `None` to leave the slot as it is. A login with a refresh token no
    /// store saved is never replaced, nor is an unexpired one by an expired
    /// `source`.
    fn judge(
        self,
        held: Option<&serde_json::Value>,
        source: &serde_json::Value,
    ) -> Option<SlotLogin> {
        let stamped = matches!(self, Self::Stamp { .. });
        let Some(held) = held else {
            return stamped.then_some(SlotLogin::Own);
        };
        let Some(access) = login_access_token(held) else {
            return (stamped && login_refresh_token(held).is_none()).then_some(SlotLogin::Own);
        };
        // One access token on both sides is the source's login, unless the slot
        // holds it as the pair whose refresh token is clauth's alone to spend.
        let same_bearer = login_access_token(source) == Some(access);
        if (same_bearer && login_refresh_token(held).is_none())
            || (bare_item_expired(source) && !bare_item_expired(held))
        {
            return None;
        }
        if let Self::Stamp { replaced } = self
            && (same_bearer || replaced == Some(access))
            && unsaved_bare_item_login(held).is_none()
        {
            return Some(SlotLogin::Own);
        }
        holds_unsaved_rolling_copy(held).then_some(SlotLogin::StaleCopy)
    }
}

/// Whether `slot` holds a rolling bearer ([`SidecarKind::Rolling`]) that no
/// store holds: a copy of a login that has moved on since. It carries no
/// refresh token, so nothing single-use goes with it. A session's item needs
/// proof of whose copy it is ([`stale_copied_bearer`]), because the session's
/// own account must go back in; here the active account's login belongs in the
/// slot whichever account the copy came from.
fn holds_unsaved_rolling_copy(slot: &serde_json::Value) -> bool {
    let rolling = slot
        .get("claudeAiOauth")
        .and_then(|login| serde_json::from_value::<crate::profile::OAuthToken>(login.clone()).ok())
        .is_some_and(|login| sidecar_kind_of(&login) == SidecarKind::Rolling);
    rolling
        && bare_item_token_holders(slot, &bare_item_stores(&bare_item_roster()))
            .is_some_and(|holders| holders.is_empty())
}

/// The login a repair puts into `name`'s live slots: its install source's path
/// and content. `None` where the source holds no readable login, and for a
/// rolling account with no sidecar, whose rotating pair never reaches a live
/// slot.
fn live_slot_source(name: &ProfileName) -> Option<(PathBuf, serde_json::Value)> {
    let path = install_source_path(name).ok()?;
    let source = checked_store_at(&path).ok()?;
    (!awaits_first_sidecar(name)).then_some((path, source))
}

/// Whether `name` rolls its token and nothing has stamped a sidecar yet. An
/// account whose config cannot be read is taken for one.
fn awaits_first_sidecar(name: &ProfileName) -> bool {
    session_token_status(name).is_none()
        && crate::profile::read_profile(name).map_or(true, |profile| profile.rolling_token)
}

/// The live file's content while it does not follow `target`, the active
/// account's install source: a regular file, or clauth's own link still on the
/// `credentials.json` a new sidecar has taken over from. `None` for any other
/// link, for no file, and for one that does not parse, which may be a login
/// Claude Code is writing.
fn live_file_beside(target: &Path) -> Option<serde_json::Value> {
    let live = claude_credentials_path().ok()?;
    let meta = live.symlink_metadata().ok()?;
    let store = target.with_file_name("credentials.json");
    let left_behind = meta.is_symlink() && store != target && paths_equivalent(&live, &store);
    (meta.is_file() || left_behind)
        .then(|| read_json_file(&live).ok())
        .flatten()
}

/// Run `write` with `name`'s [`live_slot_source`] inside the state-flock hold
/// that orders it against a switch's, only while `profiles.toml` names `name`
/// active there; `Ok(false)` otherwise, or whatever `write` answers. A
/// rotation staged for `name` lands first, as in the macOS leg's restore, under
/// a rotation guard taken here; a caller handing its own `guard` over has
/// landed that stage already.
fn put_active_login_back(
    name: &ProfileName,
    guard: Option<&crate::runtime::RotationGuard>,
    write: impl FnOnce(&Path, &serde_json::Value) -> Result<bool>,
) -> Result<bool> {
    let _rotation = match guard {
        Some(_) => None,
        None => {
            let guard = crate::runtime::RotationGuard::acquire(name)?;
            crate::oauth::land_stage_for_install(name, &guard)
                .map_err(|refused| anyhow::anyhow!("{}", refused.text_with_status()))?;
            Some(guard)
        }
    };
    // Test seam: a race test plants the peer write here, between the judgment
    // that called for the repair and the hold that re-checks it.
    #[cfg(test)]
    crate::testutil::switch_race_seam::run();
    with_state_lock(|_held| {
        if crate::profile::active_profile_name().as_ref() != Some(name) {
            return Ok(false);
        }
        let Some((target, source)) = live_slot_source(name) else {
            return Ok(false);
        };
        write(&target, &source)
    })
}

/// macOS: put `name`'s login into the bare item, last read as `item`, where
/// `repair` lets it. The write judges the item again on its own read, so a
/// login landing meanwhile stays. An item that read cannot reach is refused, as
/// every writer without a permit refuses it.
#[cfg(target_os = "macos")]
fn repair_bare_item(
    name: &ProfileName,
    repair: SlotRepair<'_>,
    item: Option<&serde_json::Value>,
    guard: Option<&crate::runtime::RotationGuard>,
) -> Result<()> {
    let Some(login) = live_slot_source(name).and_then(|(_, source)| repair.judge(item, &source))
    else {
        return Ok(());
    };
    let _placed =
        BareItemPlacement::enter_for(None, BareItemWriter::Relink).without_terminal_advice();
    let dropped = std::cell::RefCell::new(Vec::new());
    let repaired = put_active_login_back(name, guard, |_target, source| {
        let may_replace = |held: &serde_json::Value| {
            if repair.judge(Some(held), source) != Some(login) {
                return false;
            }
            // Every key beside the account's own login stays in the item.
            if login == SlotLogin::StaleCopy {
                *dropped.borrow_mut() = keys_dropped_with(held, source);
            }
            true
        };
        match login {
            SlotLogin::Own => crate::keychain::keychain_install_over_own(source, may_replace),
            SlotLogin::StaleCopy => crate::keychain::keychain_install(source, may_replace),
        }
    })
    .with_context(|| bare_item_put_back_context(name))?;
    if repaired && login == SlotLogin::StaleCopy {
        log_stale_copy_replaced("the macOS Keychain", name, &dropped.into_inner());
    }
    Ok(())
}

/// Put `name`'s login into the live file where `repair` lets it: the file half
/// of a switch's relink, its carry of the MCP logins included.
fn repair_live_file(
    name: &ProfileName,
    repair: SlotRepair<'_>,
    guard: Option<&crate::runtime::RotationGuard>,
) -> Result<()> {
    let judge = |target: &Path, source: &serde_json::Value| {
        let held = live_file_beside(target)?;
        let login = repair.judge(Some(&held), source)?;
        Some((login, held))
    };
    let Some((login, _)) =
        live_slot_source(name).and_then(|(target, source)| judge(&target, &source))
    else {
        return Ok(());
    };
    let mut dropped = Vec::new();
    let repaired = put_active_login_back(name, guard, |target, source| {
        let Some((_, held)) = judge(target, source).filter(|(now, _)| *now == login) else {
            return Ok(false);
        };
        let live = claude_credentials_path()?;
        carry_live_extra_best_effort(&live, target, name, preserve_non_login_keys());
        keep_repoint_visible(&live, target, name)?;
        publish_credential_link(&live, target)?;
        dropped = keys_dropped_with(&held, source);
        Ok(true)
    })?;
    if repaired && login == SlotLogin::StaleCopy {
        log_stale_copy_replaced("~/.claude/.credentials.json", name, &dropped);
    }
    Ok(())
}

/// The names of the keys that go with `held`, a stale copy `source` replaces:
/// what it kept beside its login, but for the MCP logins, which cross, the
/// keys that name its account, and what `source` holds as well. None with
/// `preserve_non_login_keys` off, where no store is owed them.
fn keys_dropped_with(held: &serde_json::Value, source: &serde_json::Value) -> Vec<String> {
    if !preserve_non_login_keys() {
        return Vec::new();
    }
    non_login_key_names(held)
        .into_iter()
        .filter(|key| !CARRIED_CREDENTIAL_KEYS.contains(key) && held.get(key) != source.get(key))
        .map(str::to_string)
        .collect()
}

/// The context of a failed write of `name`'s login into the bare item.
#[cfg(target_os = "macos")]
fn bare_item_put_back_context(name: &ProfileName) -> String {
    format!("putting {name}'s login back into the macOS Keychain")
}

/// The line after a repair replaced a stale rolling bearer in `slot`, naming
/// the keys that went with it: no store holds that bearer, so none of them was
/// saved.
fn log_stale_copy_replaced(slot: &str, name: &ProfileName, dropped: &[String]) {
    let lost = if dropped.is_empty() {
        String::new()
    } else {
        format!(", {} beside it is gone", dropped.join(", "))
    };
    logline!(
        "{}: replaced an old login in {slot} with {name}'s{lost}",
        crate::logline::role(crate::logline::stamped())
    );
}

/// Repair both live slots of `name` while it is the active account. Never
/// fails its caller: what could not be written is one line, and the slot stays
/// as it was. An unread item is worth that line only after a stamp, when the
/// item is known to be behind.
fn repair_live_slots(
    name: &ProfileName,
    repair: SlotRepair<'_>,
    guard: Option<&crate::runtime::RotationGuard>,
) {
    if crate::profile::active_profile_name().as_ref() != Some(name)
        || live_slot_source(name).is_none()
    {
        return;
    }
    let report = |repaired: Result<()>| {
        if let Err(e) = repaired {
            logline!("{}: {e:#}", crate::logline::role(crate::logline::stamped()));
        }
    };
    #[cfg(target_os = "macos")]
    if crate::keychain::enabled() {
        match (try_read_bare_keychain_item(), repair) {
            (Ok(item), _) => report(repair_bare_item(name, repair, item.as_ref(), guard)),
            (Err(e), SlotRepair::Stamp { .. }) => {
                report(Err(e.context(bare_item_put_back_context(name))));
            }
            (Err(_), SlotRepair::StaleCopy) => {}
        }
    }
    report(repair_live_file(name, repair, guard));
}

/// Carry the bearer a stamp just wrote into `name`'s sidecar to both live
/// slots, `replaced` being the one the stamp took out of the install source.
/// The caller holds `guard` across the stamp and this, so no rotation lands
/// between them. Every flock wait and `security` call here shares one
/// [`crate::runtime::KEYCHAIN_MIRROR_BUDGET`], which bounds what a stuck
/// keychain costs the start that stamped.
fn carry_stamp_to_live_slots(
    name: &ProfileName,
    replaced: Option<&str>,
    guard: &crate::runtime::RotationGuard,
) {
    let _budget =
        crate::lock::SharedSubprocessBudget::arm_clamped(crate::runtime::KEYCHAIN_MIRROR_BUDGET);
    repair_live_slots(name, SlotRepair::Stamp { replaced }, Some(guard));
}

/// A switch onto `name`, the account already active: put its login back into a
/// live slot stuck on an old rolling bearer, stamping an expired sidecar from
/// the stored login first ([`arm_rolling_from_disk`]). Refreshes nothing,
/// asks nothing and never fails the switch. Takes the rotation guard, so the
/// caller holds no ranked lock.
///
/// An account waiting for its first sidecar gets none while a live slot may
/// hold a login no account saved: the switch then offers to save that login
/// into the account, which an account with a sidecar refuses. Nor is a sidecar
/// stamped whose copies cannot follow
/// ([`crate::runtime::copied_bearers_reachable`], which reads a session's
/// Keychain item and is asked only while a stamp is due).
pub(crate) fn repair_active_login(name: &ProfileName) {
    repair_active_login_synced(name, || {});
}

/// The injected closure runs right after the judgment whether a stamp is due:
/// a sync point for the test whose sidecar turns due there. Production passes a
/// no-op.
fn repair_active_login_synced(name: &ProfileName, due_judged: impl FnOnce()) {
    if crate::profile::active_profile_name().as_ref() != Some(name) {
        return;
    }
    let asks_to_save = awaits_first_sidecar(name) && live_slots_may_hold_unsaved_login(name);
    let stamp_due = !asks_to_save && rolling_stamp_due(name);
    due_judged();
    if stamp_due && crate::runtime::copied_bearers_reachable(name) {
        arm_rolling_from_disk(name);
    }
    repair_live_slots(name, SlotRepair::StaleCopy, None);
    // The process may end with the switch.
    crate::runtime::repoint_copied_bearers();
}

/// Whether a live slot of `active` holds a login no account saved, or one that
/// cannot be read to tell.
fn live_slots_may_hold_unsaved_login(active: &ProfileName) -> bool {
    #[cfg(target_os = "macos")]
    if crate::keychain::enabled()
        && try_read_bare_keychain_item().map_or(true, |item| {
            item.is_some_and(|item| unsaved_bare_item_login(&item).is_some())
        })
    {
        return true;
    }
    live_diverged_and_unsaved(active).unwrap_or(true)
}

/// The Keychain service name Claude Code reads its OAuth login from on macOS:
/// the bare `Claude Code-credentials` item a global `claude` resolves, because
/// its config dir IS `~/.claude`. The macOS keychain module aliases this as its
/// `SERVICE` constant; the literal lives here so the pure naming rules beside
/// it — which derive and recognize the per-config-dir twins from this name —
/// stay cross-platform, where they can be pinned (the
/// `item_login_outranks_store` split: the module that shells out against
/// these names compiles on macOS alone).
pub(crate) const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

/// The namespaced Keychain service Claude Code derives for a config dir it
/// runs under (`CLAUDE_CONFIG_DIR`): [`CLAUDE_KEYCHAIN_SERVICE`], a `-`, then
/// the first 8 hex chars of the SHA-256 of the dir's path — CC's own
/// `sha256(configDir).toString('hex').slice(0, 8)`, which is why a `clauth
/// start` session's CC reads this twin and never the bare item. The session
/// seed, the swap executor and the stale-runtime GC all derive the same name
/// for one runtime tree through this rule.
///
/// PURE over its input — no canonicalize, no subprocess — so the naming rule
/// is pinned on every platform; the macOS derivation is canonicalize plus
/// this fn, and its subprocess callers are unreachable under `cfg(test)` on
/// a thread with no `FakeKeychain` armed.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only production caller is the macOS Keychain layer; the naming rule is pinned on every platform"
    )
)]
pub(crate) fn namespaced_keychain_service(canonical_config_dir: &Path) -> String {
    let path_str = canonical_config_dir.to_string_lossy();
    let hash = Sha256::digest(path_str.as_bytes());
    format!(
        "{CLAUDE_KEYCHAIN_SERVICE}-{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3]
    )
}

/// Whether `service` names a per-config-dir twin: the bare service, a `-`,
/// then EXACTLY eight LOWERCASE hex digits — the only shape
/// [`namespaced_keychain_service`] produces (node's `toString('hex')` and
/// Rust's `{:02x}` are both lowercase-only). The stale-runtime GC's delete
/// refuses everything else, the bare item itself (the operator's global
/// `claude` login, which no GC decision explains) most importantly, so a
/// caller handing over a name it derived nowhere cannot reach an item it
/// cannot account for. PURE so the guard is pinned on every platform.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only production caller is the macOS Keychain layer; the guard is pinned on every platform"
    )
)]
pub(crate) fn is_namespaced_keychain_service(service: &str) -> bool {
    let Some(suffix) = service.strip_prefix(CLAUDE_KEYCHAIN_SERVICE) else {
        return false;
    };
    let Some(hex) = suffix.strip_prefix('-') else {
        return false;
    };
    hex.len() == 8 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The census decision over one `security dump-keychain` text: the NAMESPACED
/// services it lists that clauth's durable ownership ledger authorizes and no
/// existing runtime dir explains. Shape is only a parser guard: a foreign
/// `CLAUDE_CONFIG_DIR` item never enters the ledger or live set and is therefore
/// left untouched. `owned` is loaded fail-closed by the caller; an unreadable or
/// malformed ledger reaches no decision at all.
///
/// The only lines it reads are the generic-password service attribute, the
/// shape `security dump-keychain` prints as `0x00000007 <blob>="<name>"` for a
/// printable value and `0x00000007 <blob>=0x<hex>  "<name>"` when the tool
/// adds the hex form; the first quoted span is the service either way. A
/// `<NULL>` value, the account attribute (`0x00000008`) and every other line
/// contribute nothing. PURE over text so the decision is pinned on every
/// platform; the `security` I/O it feeds is macOS-only
/// (`keychain::census_namespaced_items`).
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only production caller is the macOS Keychain census; the decision is pinned on every platform"
    )
)]
pub(crate) fn census_orphan_keychain_services(
    dump: &str,
    live: &BTreeSet<String>,
    owned: &BTreeSet<String>,
) -> Vec<String> {
    let mut orphans = BTreeSet::new();
    for line in dump.lines() {
        let Some(value) = line.trim_start().strip_prefix("0x00000007 <blob>=") else {
            continue;
        };
        let Some(service) = value
            .split_once('"')
            .and_then(|(_, rest)| rest.split_once('"').map(|(name, _)| name))
        else {
            continue;
        };
        if is_namespaced_keychain_service(service)
            && owned.contains(service)
            && !live.contains(service)
        {
            orphans.insert(service.to_string());
        }
    }
    orphans.into_iter().collect()
}

/// What a salvage-then-delete namespaced collection observed about the item's
/// bytes, so the collector names the salvage on its event line without
/// fabricating one. Carries no raw bytes: the preserved path alone, the error
/// rendered, never the payload.
#[derive(Debug)]
pub(crate) enum SalvageOutcome {
    /// The item was already gone when the salvage read ran.
    Absent,
    /// The raw bytes were quarantined first; the path names the file.
    Preserved(PathBuf),
    /// The salvage read or quarantine failed — a refused or prompted read, an
    /// unwritable quarantine — named, never read as success.
    Failed(anyhow::Error),
}

/// The shared destructive-collection core for a namespaced Keychain item:
/// salvage any readable bytes through the caller's `quarantine`, give the item's
/// MCP server logins back to their account through `hand_back`, then delete —
/// in that order, never the reverse — and report what the salvage saw. The
/// delete lands whatever the salvage did: the salvage preserves evidence, it
/// does not refuse the collection, and a failed one is named rather than
/// fabricated as success. A failed `hand_back` does refuse it: the item may
/// hold the only copy of a login, so it stays for a later collection. It is
/// asked with no bytes over an item that did not read, and refuses where that
/// item still owes its logins. `read`, `quarantine`, `hand_back` and `delete`
/// are injected so the
/// ORDER is pinned on every platform while the real `/usr/bin/security` legs
/// compile on macOS alone (the `census_orphan_keychain_services` split).
/// Guarded on the service SHAPE like every delete-by-name in this family, so a
/// caller passing a name it derived nowhere cannot reach an item it cannot
/// account for.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the real legs are the macOS Keychain collectors; the ordering decision is pinned on every platform"
    )
)]
pub(crate) fn salvage_delete_namespaced_item_with(
    service: &str,
    account: &str,
    read: impl FnOnce(&str, &str) -> Result<Option<String>>,
    quarantine: impl FnOnce(&str, &str) -> Result<PathBuf>,
    hand_back: impl FnOnce(&str, Option<&str>) -> Result<()>,
    delete: impl FnOnce(&str, &str) -> Result<()>,
) -> Result<SalvageOutcome> {
    anyhow::ensure!(
        is_namespaced_keychain_service(service),
        "refusing to delete Keychain item `{service}` through the salvage path: it is not a \
         per-config-dir item name"
    );
    let salvage = match read(service, account) {
        Ok(Some(raw)) => {
            let salvage = match quarantine(service, &raw) {
                Ok(path) => SalvageOutcome::Preserved(path),
                Err(e) => SalvageOutcome::Failed(e),
            };
            hand_back(service, Some(&raw)).context("its MCP server logins could not be saved")?;
            salvage
        }
        Ok(None) => SalvageOutcome::Absent,
        Err(e) => match hand_back(service, None) {
            Ok(()) => SalvageOutcome::Failed(e),
            Err(owes) => return Err(e.context(owes)),
        },
    };
    delete(service, account)?;
    Ok(salvage)
}

/// How an event line names what the salvage observed, shared by both
/// destructive collectors so their wording cannot drift apart.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the real legs are the macOS Keychain collectors; the operator-facing wording is pinned on every platform"
    )
)]
pub(crate) fn salvage_tail(outcome: &SalvageOutcome) -> String {
    match outcome {
        SalvageOutcome::Absent => "the item was already absent when the salvage read it".into(),
        SalvageOutcome::Preserved(path) => {
            format!("its raw bytes were preserved first at {}", path.display())
        }
        SalvageOutcome::Failed(e) => format!(
            "its raw bytes could not be preserved first ({e:#}); the Keychain may have refused the \
             read or required an interaction prompt"
        ),
    }
}

/// How an event line names the ownership-row retirement after a collected
/// delete, shared by both destructive collectors.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the real legs are the macOS Keychain collectors; the operator-facing wording is pinned on every platform"
    )
)]
pub(crate) fn retirement_tail(retirement: &Result<()>) -> String {
    match retirement {
        Ok(()) => "the ownership row was retired".to_string(),
        Err(e) => format!(
            "retiring the ownership row failed ({e:#}); it stays ledgered for a later census"
        ),
    }
}

/// How an event line names the in-flight record's clearing after a collected
/// delete, shared by both destructive collectors so their wording cannot
/// drift apart.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the real legs are the macOS Keychain collectors; the operator-facing wording is pinned on every platform"
    )
)]
pub(crate) fn in_flight_tail(cleared: &Result<()>) -> String {
    match cleared {
        Ok(()) => "its in-flight record was cleared".to_string(),
        Err(e) => format!(
            "clearing its in-flight record failed ({e:#}); the staleness sweep removes it, \
             refusing same-service writes until it does"
        ),
    }
}

/// What a `security(1)` exit status means, as far as this codebase has
/// measured. The OSStatus rides the exit status as its low byte
/// (`osstatus & 0xFF`: −25300 → 44, measured on the read leg; −25308 → 36;
/// −25293 → 51), so the classification is over the code the tool reports.
///
/// PURE and cross-platform — pinned here, consumed by the macOS module that
/// shells out (the `namespaced_keychain_service` split) — so every surface
/// that renders or acts on a `security` failure shares one vocabulary instead
/// of each re-deriving a cause from a bare exit number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecurityExitClass {
    /// Exit 36, `errSecInteractionNotAllowed` (−25308): the keychain is locked
    /// or the context cannot show an interaction prompt — over ssh a gated
    /// operation is REFUSED, never prompted. The one TRANSIENT class: it clears
    /// the moment the keychain is unlocked.
    InteractionNotAllowed,
    /// Exit 44, `errSecItemNotFound` (−25300): no item matches — the read
    /// leg's existing "absent" tolerance, `EXIT_ITEM_NOT_FOUND` in the macOS
    /// module.
    ItemNotFound,
    /// Every other code, 51 (`errSecAuthFailed`, the write-suppression
    /// fixture) included: transient-or-not is unmeasured, so no cause is
    /// claimed and no special handling is taken.
    Unclassified,
}

/// See [`SecurityExitClass`]. PURE so the table is pinned on every platform.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only production caller is the macOS error builder; the table is pinned on every platform"
    )
)]
pub(crate) fn classify_security_exit(code: i32) -> SecurityExitClass {
    match code {
        36 => SecurityExitClass::InteractionNotAllowed,
        44 => SecurityExitClass::ItemNotFound,
        _ => SecurityExitClass::Unclassified,
    }
}

impl SecurityExitClass {
    /// The cause line this class renders on a failure surface: a HARDCODED
    /// literal keyed on the classified code, never the tool's stderr — the
    /// write arm must keep its suppression (a write's stderr can echo the
    /// value being written), so the one code whose diagnostic lives in
    /// exactly those withheld bytes gets its cause named here instead. `None`
    /// for the classes no surface has a measured cause for.
    #[cfg_attr(
        not(target_os = "macos"),
        allow(
            dead_code,
            reason = "the only production caller is the macOS error builder; the literal is pinned on every platform"
        )
    )]
    pub(crate) fn cause(self) -> Option<&'static str> {
        match self {
            SecurityExitClass::InteractionNotAllowed => Some(
                "the keychain is locked or cannot show a prompt (errSecInteractionNotAllowed). It \
                 clears once the keychain is unlocked. Retry once it has",
            ),
            SecurityExitClass::ItemNotFound | SecurityExitClass::Unclassified => None,
        }
    }
}

/// Whether the sign-out's failed-read branch may reach its destructive arm —
/// deleting the item whole. A locked keychain's read says nothing about the
/// item's bytes, so treating it as empty destroyed a live login in the field
/// (2026-09-12: an ssh session's exit 36 reached the delete); the classified
/// transient skips the delete instead and says so on the event line. The skip
/// is the recoverable side — a re-run of the switch or clear signs out for
/// real once the keychain unlocks — where the delete is not. Every other
/// failed read goes on to the proof or the permit, then deletes, with the bytes
/// quarantined whenever the read brought any back. PURE so the skip rule is
/// pinned on every platform; `sign_out_at` itself is macOS-only.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only production caller is the macOS sign-out; the skip rule is pinned on every platform"
    )
)]
pub(crate) fn failed_read_degrades_to_delete(class: SecurityExitClass) -> bool {
    !matches!(class, SecurityExitClass::InteractionNotAllowed)
}

/// Typed check at the boundary, then hand the untyped object to the installer:
/// the login must be PRESENT and parse as a login, or CC is handed a credential
/// it cannot read and nothing here would have said so. Presence is its own
/// clause because the field is an `Option`, so `{}` and a store holding only
/// `mcpOAuth` parse clean. The Value is what gets written, since the typed
/// shape models the login alone and would drop the store's siblings.
fn checked_store_at(path: &Path) -> Result<serde_json::Value> {
    let store: serde_json::Value = read_json_file(path)?;
    let parsed = serde_json::from_value::<ClaudeCredentials>(store.clone()).map_err(|e| {
        crate::format::parse_refusal(
            format!(
                "install source is not Claude credentials: {}",
                path.display()
            ),
            crate::format::json_parse_position(&e),
        )
    })?;
    anyhow::ensure!(
        parsed.claude_ai_oauth.is_some(),
        "refusing to install a credential store that holds no login: {}",
        path.display()
    );
    Ok(store)
}

#[cfg(unix)]
pub(crate) fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link).context(LINK_CREATE_FAILED)
}

#[cfg(windows)]
pub(crate) fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    match std::os::windows::fs::symlink_file(target, link) {
        Ok(()) => Ok(()),
        Err(_) => std::fs::copy(target, link)
            .map(|_| ())
            .context("failed to copy credentials"),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn create_symlink(target: &Path, link: &Path) -> Result<()> {
    std::fs::copy(target, link)
        .map(|_| ())
        .context("failed to copy credentials")
}

/// Point `link` at `target` without ever leaving the path absent: stage the
/// pointer at a staging sibling, then rename it over whatever is there.
///
/// The unlink-then-create this replaced left `~/.claude/.credentials.json`
/// missing whenever the create failed after the unlink had landed, which is
/// reachable on Windows: [`create_symlink`] falls back to copying `target`
/// there, and a copy loses to anyone holding `target` open for writing. Staging
/// first moves that failure ahead of the swap, where it costs nothing.
pub(crate) fn publish_credential_link(link: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = crate::profile::tmp_sibling(link);
    let _ = std::fs::remove_file(&tmp);
    create_symlink(target, &tmp)?;
    let mut renamed = std::fs::rename(&tmp, link);
    if renamed.is_err() && clear_readonly(link) {
        renamed = std::fs::rename(&tmp, link);
    }
    match renamed {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e).with_context(|| format!("failed to publish {}", link.display()))
        }
    }
}

/// Drop a read-only attribute from `path`, reporting whether it dropped one.
///
/// Windows only. It keeps [`publish_credential_link`] from refusing a switch
/// that the unlink-then-create before it would have completed: a read-only
/// destination refuses `rename` there with os error 5, while `remove_file`
/// clears the attribute on its way past. Nothing clauth writes is read-only, so
/// the operator or a backup tool is what sets it.
#[cfg(windows)]
#[expect(
    clippy::permissions_set_readonly_false,
    reason = "the lint is about unix, where clearing readonly grants group and other write; this arm is windows-only, where it clears one file attribute"
)]
fn clear_readonly(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let mut perms = meta.permissions();
    if !perms.readonly() {
        return false;
    }
    perms.set_readonly(false);
    std::fs::set_permissions(path, perms).is_ok()
}

#[cfg(not(windows))]
fn clear_readonly(_path: &Path) -> bool {
    false
}

/// Credential-store keys a switch carries forward onto the incoming profile.
/// `mcpOAuth` holds Claude Code's per-MCP-server logins, minted per (server,
/// endpoint) against the server itself, so they belong to no Claude account and
/// an account switch that dropped them logged the operator out of every MCP
/// server.
///
/// An ALLOWLIST rather than "every key that is not the login": Claude Code keeps
/// this store as one object it rewrites wholesale, so a key it adds later would
/// otherwise start crossing accounts with nobody having decided it should, and
/// an account-scoped one (a device token, an org id) is exactly what must not.
/// Ceiling: renaming the key upstream turns the carry into a silent no-op. The
/// upgrade path is a startup probe that reports an unrecognised non-login key in
/// the live store, which is only worth building once a second key exists.
const CARRIED_CREDENTIAL_KEYS: [&str; 1] = ["mcpOAuth"];

/// The credential-store keys that belong to ONE Claude account, so a sign-out
/// drops them and nothing carries them onto another account's login. Claude Code
/// deletes exactly these five on logout and preserves everything else
/// (read out of its own logout path), which is the
/// other side of the line [`CARRIED_CREDENTIAL_KEYS`] draws. What a sign-out
/// drops with `preserve_non_login_keys` off; on, it drops
/// [`LOGIN_CREDENTIAL_KEYS`].
const ACCOUNT_SCOPED_CREDENTIAL_KEYS: [&str; 5] = [
    "claudeAiOauth",
    "organizationUuid",
    "trustedDeviceToken",
    "enterpriseGateway",
    "designOauth",
];

/// The login and the keys that authenticate or identify its account: what
/// `preserve_non_login_keys` never preserves, because they are the login's own
/// and are only right beside the exact login they came with. Every other key is
/// a non-login key. `enterpriseGateway` is a credential of its own (a gateway
/// JWT beside an IdP refresh token, read out of Claude Code 2.1.283's gateway
/// refresh and logout paths), so a store keeping it after a sign-out would go on
/// authenticating the departed account through the gateway;
/// `organizationUuid` and `trustedDeviceToken` name that account and its device
/// trust, so one kept beside a later login of another account is a mixed
/// identity that never self-corrects. Preservation therefore never syncs, keeps
/// or leaves these behind: a store gains them only with the login they belong
/// to. The one key [`ACCOUNT_SCOPED_CREDENTIAL_KEYS`] adds is `designOauth`,
/// Claude Design's own login, which serves no inference and is the key
/// preservation exists for. Ceiling: a key Claude Code adds later that
/// identifies the account is preserved like any other until it is named here.
const LOGIN_CREDENTIAL_KEYS: [&str; 4] = [
    "claudeAiOauth",
    "organizationUuid",
    "trustedDeviceToken",
    "enterpriseGateway",
];

/// Copy [`CARRIED_CREDENTIAL_KEYS`] from `live` onto `target`, reporting whether
/// anything changed. A key `live` holds overwrites `target`'s copy; one it lacks
/// leaves `target`'s alone; the login is never touched.
///
/// The value-level core of [`carry_live_extra_into`], shared with the macOS
/// Keychain mirror, whose live slot is a Keychain item rather than a file. Both
/// callers import from ANOTHER account's blob, which is why this takes an
/// allowlist where `profile::preserve_extra_blocks` keeps everything.
pub(crate) fn carry_live_extra_over(
    target: &mut serde_json::Map<String, serde_json::Value>,
    live: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    let mut changed = false;
    for key in CARRIED_CREDENTIAL_KEYS {
        let Some(value) = live.get(key) else {
            continue;
        };
        if target.get(key) != Some(value) {
            target.insert(key.to_string(), value.clone());
            changed = true;
        }
    }
    changed
}

/// What a sign-out found in a credential store, and so what its caller owes the
/// store it read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS Keychain sign-out; the rule is pinned on every platform"
    )
)]
pub(crate) enum SignOut {
    /// Nothing that belongs to no account survives the strip: delete the store
    /// outright rather than leave an empty husk where a clean absence was.
    Delete,
    /// Account-scoped keys were dropped and something else survives: write the
    /// stripped blob back.
    Write,
    /// The store held no account-scoped key, so it is already signed out and a
    /// write would land identical bytes. Load-bearing rather than tidy: the
    /// daemon and the TUI relink the active profile on a tick, and a store that
    /// is a Keychain item costs a subprocess per write.
    Nothing,
}

/// Drop every [`ACCOUNT_SCOPED_CREDENTIAL_KEYS`] entry from `blob`, keeping what
/// belongs to no Claude account, and report what the caller owes its store.
/// With `keep_non_login` only [`LOGIN_CREDENTIAL_KEYS`] go, so a design login
/// stays in the store and a store holding it is written back rather than
/// deleted: on macOS the Keychain item can be that login's only copy.
///
/// `keep_non_login` is the caller's decision for this store, not the
/// `preserve_non_login_keys` reading: [`sign_out_keeps_non_login_keys`] makes
/// it, true only with the setting on and no store of the account having taken
/// the keys. Passing the setting alone would leave a design login in the item
/// that its account's store also holds, two copies of one rotating chain. With
/// the decision true it holds for every sign-out, not only a switch onto an
/// account that stores no login: a wrap-off, the Setup tab's `log out` on the
/// active account, deleting the active profile, and clearing a long-lived token
/// onto an account that stores no login keep it too.
/// A blob that is not an object carries nothing worth preserving.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS Keychain sign-out; the rule is pinned on every platform"
    )
)]
pub(crate) fn strip_account_credentials(
    blob: &mut serde_json::Value,
    keep_non_login: bool,
) -> SignOut {
    let Some(obj) = blob.as_object_mut() else {
        return SignOut::Delete;
    };
    let dropped_keys: &[&str] = if keep_non_login {
        &LOGIN_CREDENTIAL_KEYS
    } else {
        &ACCOUNT_SCOPED_CREDENTIAL_KEYS
    };
    let mut dropped = false;
    for key in dropped_keys {
        dropped |= obj.remove(*key).is_some();
    }
    match (dropped, obj.is_empty()) {
        (_, true) => SignOut::Delete,
        (true, false) => SignOut::Write,
        (false, false) => SignOut::Nothing,
    }
}

/// Whether a sign-out keeps the design login in the store it strips: with
/// `preserve_non_login_keys` on, unless its account's own store already took
/// it (`saved_elsewhere`), which leaves one copy of a rotating chain rather
/// than two. PURE, so the rule is pinned on every platform; the macOS Keychain
/// sign-out is its caller.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS Keychain sign-out; the rule is pinned on every platform"
    )
)]
pub(crate) fn sign_out_keeps_non_login_keys(preserve: bool, saved_elsewhere: bool) -> bool {
    preserve && !saved_elsewhere
}

/// The [`CARRIED_CREDENTIAL_KEYS`] a per-session Keychain item holds, for the
/// refreshless swap hand-off: `None` when it holds none or is not an object,
/// so the hand-off deletes the item with nothing to save. PURE so the rule is
/// pinned on every platform; the macOS hand-off is its caller.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS refreshless swap hand-off; the rule is pinned on every platform"
    )
)]
pub(crate) fn carried_keys_of(
    item: &serde_json::Value,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let obj = item.as_object()?;
    let carried: serde_json::Map<String, serde_json::Value> = CARRIED_CREDENTIAL_KEYS
        .iter()
        .filter_map(|key| Some(((*key).to_string(), obj.get(*key)?.clone())))
        .collect();
    (!carried.is_empty()).then_some(carried)
}

/// What the refreshless swap hand-off carries out of a per-session item:
/// [`carried_keys_of`], less every copy of an MCP login signed out on purpose
/// while the MCP login sync is on ([`crate::mcp_sync::SyncState::drop_tombstoned`]),
/// so the hand-off never puts a signed-out login back into a store. `None`
/// when nothing is left to carry.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS refreshless swap hand-off; the rule is pinned on every platform"
    )
)]
pub(crate) fn hand_off_carried_keys(
    item: &serde_json::Value,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let mut carried = carried_keys_of(item)?;
    if sync_mcp_logins() {
        crate::mcp_sync::SyncState::load().drop_tombstoned(&mut carried);
    }
    (!carried.is_empty()).then_some(carried)
}

/// Merge `carried` (from [`carried_keys_of`]) into `store`, reporting whether
/// anything changed, by the same rule every switch carry uses
/// ([`copy_non_login_keys`] through [`fresher_copy`]): per MCP server, a
/// server only one side holds is kept and for one both hold the copy that
/// expires later stays, so another session's fresher refresh in the shared
/// store is never rewound by this item's older copy. The login is never
/// touched. A store that is not an object is refused: there is no credential
/// store to hand the session over to.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS refreshless swap hand-off; the rule is pinned on every platform"
    )
)]
pub(crate) fn merge_carried_into_store(
    store: &mut serde_json::Value,
    carried: &serde_json::Map<String, serde_json::Value>,
) -> Result<bool> {
    if !store.is_object() {
        anyhow::bail!("the store is not a JSON object");
    }
    Ok(copy_non_login_keys(
        store,
        &serde_json::Value::Object(carried.clone()),
    ))
}

/// The credential-store key holding Claude Code's MCP-server logins, one
/// entry per server. The one key of [`CARRIED_CREDENTIAL_KEYS`].
const MCP_OAUTH_KEY: &str = CARRIED_CREDENTIAL_KEYS[0];

/// Whether one carried token entry (an MCP server login, a `/design-login`)
/// can authenticate: an object holding a non-empty `accessToken` or
/// `refreshToken`. An entry with neither (a signed-out entry) cannot: it never
/// replaces a usable copy, since it would sign that copy out too, and lands only
/// where the target holds no copy of its server. PURE.
pub(crate) fn token_entry_usable(entry: &serde_json::Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    ["accessToken", "refreshToken"].iter().any(|key| {
        obj.get(*key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|token| !token.is_empty())
    })
}

/// The best MCP login per server across `sources` (credential stores and
/// per-session Keychain items, each the whole JSON object): per server the
/// usable entry that expires latest, picked by [`fresher_copy`] like every
/// switch carry (on a tie the later source's copy); an entry that cannot
/// authenticate never wins. A source that is not an object, an `mcpOAuth` that is
/// not an object, and an entry that cannot authenticate contribute nothing, so
/// a server only signed-out copies hold has no winner and nothing is written
/// for it. PURE.
pub(crate) fn mcp_sync_winners<'a>(
    sources: impl IntoIterator<Item = &'a serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut winners = serde_json::Map::new();
    for source in sources {
        let Some(entries) = source
            .get(MCP_OAUTH_KEY)
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        for (server, entry) in entries {
            if !token_entry_usable(entry) {
                continue;
            }
            let replace = winners
                .get(server)
                .is_none_or(|held| fresher_copy(held, entry) == *entry);
            if replace {
                winners.insert(server.clone(), entry.clone());
            }
        }
    }
    winners
}

/// Write `winners` into one target's `mcpOAuth`, returning the servers it
/// changed (empty: nothing to write). A server's entry is replaced only when
/// the target lacks it, holds a signed-out copy, or holds one the winner
/// does not outlast, by [`fresher_copy`]; every other server and every other
/// key of the target (`claudeAiOauth` among them) is left exactly as it was. A
/// target that is not an object, or whose `mcpOAuth` is present but not an
/// object, is not a store this can merge into and is left alone. PURE.
pub(crate) fn mcp_sync_apply(
    target: &mut serde_json::Value,
    winners: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    let Some(obj) = target.as_object_mut() else {
        return Vec::new();
    };
    let mut entries = match obj.get(MCP_OAUTH_KEY) {
        None => serde_json::Map::new(),
        Some(serde_json::Value::Object(entries)) => entries.clone(),
        Some(_) => return Vec::new(),
    };
    let mut changed = Vec::new();
    for (server, winner) in winners {
        let kept = match entries.get(server) {
            Some(held) => fresher_copy(held, winner),
            None => winner.clone(),
        };
        if entries.get(server) != Some(&kept) {
            entries.insert(server.clone(), kept);
            changed.push(server.clone());
        }
    }
    if !changed.is_empty() {
        obj.insert(
            MCP_OAUTH_KEY.to_string(),
            serde_json::Value::Object(entries),
        );
    }
    changed
}

/// Whether a credential store file takes part in the MCP login sync: a JSON
/// object holding a Claude login or MCP logins. Anything else (an api-key
/// profile's leftovers, an empty object) is not a store a session reads its
/// MCP logins from, so nothing is added to it. PURE.
pub(crate) fn is_mcp_carrier_store(store: &serde_json::Value) -> bool {
    store
        .as_object()
        .is_some_and(|obj| obj.contains_key("claudeAiOauth") || obj.contains_key(MCP_OAUTH_KEY))
}

/// Whether the MCP login sync runs (`sync_mcp_logins` in profiles.toml,
/// default on). Read off disk where it is used, like
/// [`preserve_non_login_keys`]; a profiles.toml that does not load reads ON.
pub(crate) fn sync_mcp_logins() -> bool {
    crate::profile::load_app_state().map_or(true, |state| state.sync_mcp_logins)
}

/// The credential stores every account's sessions read their MCP logins from:
/// each configured account's `credentials.json` and, while
/// [`preserve_non_login_keys`] is on, its `session-token.json` and
/// `session-token.static.json`, each that exists. A session's
/// `.credentials.json` points at the first or second; the third is the mint
/// backup a restore puts back as the second, so it travels too. With
/// `preserve_non_login_keys` off the two token files are never written and
/// never read, as every other carry leaves them, not even through a live
/// session's link onto one. Disabled accounts are
/// included: a session can still sit on one, and a re-enable then starts with
/// fresh logins. Whether each file is a carrier is [`is_mcp_carrier_store`]'s
/// call, made on the bytes read under the lock. An unreadable roster yields
/// nothing.
pub(crate) fn mcp_carrier_store_paths() -> Vec<PathBuf> {
    if preserve_non_login_keys() {
        roster_profile_files(&[
            "credentials.json",
            "session-token.json",
            "session-token.static.json",
        ])
    } else {
        roster_profile_files(&["credentials.json"])
    }
}

/// Every account's parked MCP logins ([`crate::profile_cache::MCP_LOGINS_FILE`])
/// that exists. The MCP login sync reads them as sources and writes them only
/// to drop what a session handed back, once the account's stores follow it
/// ([`crate::mcp_hand_back::drop_landed`]): a restore merges the parked
/// block back whole, and the next sync pass then brings that store up to date.
pub(crate) fn mcp_parked_login_paths() -> Vec<PathBuf> {
    roster_profile_files(&[crate::profile_cache::MCP_LOGINS_FILE])
}

/// The account whose profile dir holds the credential store `store`.
pub(crate) fn store_account(store: &Path) -> Option<ProfileName> {
    let name = store.parent()?.file_name()?.to_str()?;
    Some(ProfileName::from(name))
}

/// Each configured Claude account's `files` that exist, account by account.
/// An unreadable roster yields nothing.
fn roster_profile_files(files: &[&str]) -> Vec<PathBuf> {
    let Ok(names) = crate::profile::claude_roster_names() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for name in names {
        let Ok(dir) = profile_dir(&name) else {
            continue;
        };
        for file in files {
            let path = dir.join(file);
            if path.is_file() {
                out.push(path);
            }
        }
    }
    out
}

/// Every file of `paths` that exists, as a source of the MCP login sync,
/// keyed by its canonical path ([`crate::mcp_sync::path_key`]). One that
/// cannot be read or parsed is a source that did not read this pass: it lends
/// nothing and is skipped by the write too.
pub(crate) fn read_mcp_sources(paths: &[PathBuf]) -> Vec<crate::mcp_sync::Source> {
    paths
        .iter()
        .filter(|path| path.is_file())
        .map(|path| crate::mcp_sync::Source {
            key: Some(crate::mcp_sync::path_key(path)),
            value: std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
        })
        .collect()
}

/// Test seam for [`sync_mcp_pass`]'s re-check inside a store's state-flock
/// hold: a hook run once there, before the re-check, posing a session that
/// links the store after the pass-start read. Test-only.
#[cfg(test)]
pub(crate) type McpSyncRecheckHook = Box<dyn FnMut()>;

#[cfg(test)]
thread_local! {
    static MCP_SYNC_RECHECK_HOOK: std::cell::RefCell<Option<McpSyncRecheckHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) fn set_mcp_sync_recheck_hook(hook: Option<McpSyncRecheckHook>) {
    crate::testutil::set_hook(&MCP_SYNC_RECHECK_HOOK, hook);
}

#[cfg(test)]
fn run_mcp_sync_recheck_hook() {
    if let Some(mut hook) = crate::testutil::take_hook(&MCP_SYNC_RECHECK_HOOK) {
        hook();
    }
}

/// Whether [`sync_mcp_into_stores`] already said once that a store's filesystem
/// truncates modification times: the store stays due every pass, and one line
/// per process names the cause.
static COARSE_MTIME_STORE_LOGGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// [`sync_mcp_pass`] over `stores`, read as sources, plus `extra`: logins
/// lent to this pass alone (a handed-off item's), never recorded as a source.
/// Not the daemon's full pass: nothing the pass does not read is forgotten.
pub(crate) fn sync_mcp_into_stores(
    stores: &[PathBuf],
    extra: &[serde_json::Value],
) -> Vec<(PathBuf, Vec<String>)> {
    let mut sources = read_mcp_sources(stores);
    sources.extend(extra.iter().map(|value| crate::mcp_sync::Source {
        key: None,
        value: Some(value.clone()),
    }));
    sync_mcp_pass(stores, &sources, false)
}

/// One MCP login sync pass: `sources` are folded into the sync's record
/// ([`crate::mcp_sync::SyncState::observe`]: each entry's login lineage, each
/// sign-out as a tombstone), and every carrier store of `stores` is brought
/// up to the pass's plan ([`crate::mcp_sync::SyncState::apply`]: a signed-out
/// login removed, a usable login replaced only by a fresher copy of the same
/// login, a gap filled with the newest copy unless the store signed out of
/// that server). `full` is the daemon's pass, which reads every source and so
/// may forget what none holds. Written only when something changed: a
/// lock-free read first picks the stores that would change, and only those
/// are re-read and written, each under its own state-flock hold so a
/// concurrent writer clauth runs is never reverted. A store a running session reads through its link
/// ([`crate::runtime::stores_running_sessions_link`], taken once per call and
/// only when some store would change, then read again inside each store's own
/// flock hold, the global link's target included) is never written: Claude
/// Code writes such a store through the link without the flock, so a refresh
/// landing between the read and the rename would be put back. It gets the
/// login once no session links it; while that set cannot be read (an
/// unreadable Claude Code job store, a live-session registry that does not
/// list), nothing is written. Whether a plain `claude` session runs is asked
/// once per pass (a process probe, never inside a hold). The residual: a
/// plain `claude` session that starts after that probe while no other was
/// running, and a link Claude Code replaces inside a store's hold. A store on a filesystem that cannot keep the exact
/// modification time a touch receipt records is not written either: without
/// the receipt the rewrite reads as a login write
/// ([`crate::runtime::file_keeps_exact_mtime`], asked of the staged copy
/// before it replaces the store). Each write is stamped as one that left the
/// login alone ([`crate::runtime::stamp_rewritten_store`]). Returns the stores
/// changed with their servers. A store that is absent, unreadable, not JSON or
/// not a carrier is skipped; a failure on one is logged and the rest still
/// run. The record is written back once, after the stores
/// ([`crate::mcp_sync::write_back`]). A login or a sign-out a session handed
/// back, waiting in a parked file of `sources`, is recorded against what it
/// replaced ([`crate::mcp_hand_back::record`]) and leaves that file once its
/// account's stores follow it
/// ([`crate::mcp_hand_back::drop_landed`]). Names only on the event line, never
/// values. A pass whose sources hold no `mcpOAuth` at all reads and writes
/// nothing.
pub(crate) fn sync_mcp_pass(
    stores: &[PathBuf],
    sources: &[crate::mcp_sync::Source],
    full: bool,
) -> Vec<(PathBuf, Vec<String>)> {
    let mut changed = Vec::new();
    if !sources.iter().any(|source| {
        source
            .value
            .as_ref()
            .and_then(|value| value.get(MCP_OAUTH_KEY))
            .is_some_and(serde_json::Value::is_object)
    }) {
        return changed;
    }
    let loaded = crate::mcp_sync::SyncState::load();
    let mut state = loaded.clone();
    let waiting = crate::mcp_hand_back::waiting_in(stores, sources, &loaded);
    let sources = &*crate::mcp_hand_back::less_the_refused(sources, &waiting);
    let mut rewritten = state.observe(sources, crate::usage::now_ms(), full);
    rewritten.extend(crate::mcp_hand_back::record(&waiting, &mut state));
    let mut plan = state.plan(sources);
    crate::mcp_hand_back::prefer(&waiting, &state, &mut plan);
    let due: Vec<(&PathBuf, String)> = stores
        .iter()
        .map(|store| (store, crate::mcp_sync::path_key(store)))
        .filter(|(store, key)| {
            std::fs::read(store)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .is_some_and(|mut value| {
                    is_mcp_carrier_store(&value)
                        && !state.apply(Some(key), &mut value, &plan).is_empty()
                })
        })
        .collect();
    // Whether a plain `claude` session runs takes a process probe: asked once
    // per pass, and only when some store would change.
    let plain_runs = !due.is_empty() && crate::runtime::plain_claude_session_runs();
    let linked = if due.is_empty() {
        None
    } else {
        crate::runtime::stores_running_sessions_link(plain_runs)
    };
    let writable = linked.iter().flat_map(|linked| {
        due.iter().filter(move |(store, _)| {
            !crate::canonical::identity(store).is_ok_and(|id| linked.contains(&id))
        })
    });
    for (store, key) in writable {
        let outcome = crate::lock::with_state_lock(|_held| {
            let bytes = match std::fs::read(store) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => {
                    return Err(anyhow::Error::new(e)
                        .context(format!("failed to read {}", store.display())));
                }
            };
            let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                return Ok(None);
            };
            if !is_mcp_carrier_store(&value) {
                return Ok(None);
            }
            // A rotation staged beside the store: every writer of the file
            // stands down, since a store written after the stage reads as the
            // newer commit and the staged pair would be discarded. The next
            // pass retries it.
            if crate::profile::rotation_staged_beside(store) {
                return Ok(None);
            }
            // The pass-start set can be stale by now (a swap or a start
            // linked this store, a switch moved the global link onto it,
            // Claude Code saved its own file over a link): asked again for
            // this store, by file reads alone.
            #[cfg(test)]
            run_mcp_sync_recheck_hook();
            let still_free =
                crate::runtime::stores_running_sessions_link(plain_runs).is_some_and(|held| {
                    !crate::canonical::identity(store).is_ok_and(|id| held.contains(&id))
                });
            if !still_free {
                return Ok(None);
            }
            let servers = state.apply(Some(key), &mut value, &plan);
            if servers.is_empty() {
                return Ok(None);
            }
            let out = serde_json::to_vec_pretty(&value).context("failed to serialize the store")?;
            let login_written = crate::profile_cache::effective_write_time(store);
            let mut coarse = false;
            let written = crate::profile::atomic_write_600_with(store, |staged| {
                use std::io::Write;
                staged.write_all(&out)?;
                if crate::runtime::file_keeps_exact_mtime(staged)? {
                    Ok(())
                } else {
                    coarse = true;
                    Err(std::io::Error::other(
                        "the filesystem truncates modification times",
                    ))
                }
            });
            if coarse {
                if !COARSE_MTIME_STORE_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    logline!(
                        "{}: left the MCP server logins in {} as they were: its filesystem \
                         does not keep exact modification times, so a rewrite would read as \
                         a new Claude login. Stores there get no synced MCP logins",
                        crate::logline::role(crate::logline::stamped()),
                        store.display()
                    );
                }
                return Ok(None);
            }
            written.with_context(|| format!("failed to write {}", store.display()))?;
            if let Some(member) = store_account(store)
                && let Err(e) = crate::runtime::stamp_rewritten_store(&member, store, login_written)
            {
                logline!(
                    "{}: could not record that the MCP login sync left the login in {} alone: \
                     {e:#}. A session watchdog may keep that store over a newer login the \
                     session saved in its own file",
                    crate::logline::role(crate::logline::stamped()),
                    store.display()
                );
            }
            Ok(Some((servers, value)))
        });
        match outcome {
            Ok(None) => {}
            Ok(Some((servers, value))) => {
                state.note_written(key, &value, &servers, &plan);
                rewritten.insert(key.clone());
                changed.push(((*store).clone(), servers));
            }
            Err(e) => logline!(
                "{}: could not bring the MCP server logins in {} up to date: {e:#}. The sync \
                 went on with the other stores",
                crate::logline::role(crate::logline::stamped()),
                store.display()
            ),
        }
    }
    match crate::mcp_sync::write_back(&loaded, &state, &rewritten) {
        // Past the record: a login dropped ahead of it would leave the other
        // accounts' copies of the old one with nothing that names their
        // successor.
        Ok(()) => crate::mcp_hand_back::drop_landed(stores, &waiting, &state),
        Err(e) => logline!(
            "{}: could not save what the MCP login sync saw this pass: {e:#}. The next pass \
             treats the logins it could not place as new ones and only fills gaps with them",
            crate::logline::role(crate::logline::stamped())
        ),
    }
    changed
}

/// Fan a handed-off item's MCP logins out to every account's carrier store
/// ([`mcp_carrier_store_paths`]), not only the incoming member's: an MCP login
/// belongs to no Claude account, and a swap that later lands the session on
/// another account must find the fresh login there, not a copy whose rotating
/// refresh token was already spent. Same rule as the daemon's sync
/// ([`sync_mcp_pass`]), so a signed-out entry never travels, a store's own
/// independent login is never replaced, and the same exclusion: a store a running session reads through
/// its link is left for later ([`sync_mcp_into_stores`]). Off with
/// `sync_mcp_logins`. Never fails, and the hand-off runs it
/// on a thread of its own: it takes the state flock once per store, which no
/// wait inside the hand-off's Keychain budget scope may.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS refreshless swap hand-off; the fan-out is pinned on every platform"
    )
)]
pub(crate) fn fan_out_carried_mcp_logins(carried: &serde_json::Map<String, serde_json::Value>) {
    if !sync_mcp_logins() {
        return;
    }
    let item = serde_json::Value::Object(carried.clone());
    let changed = sync_mcp_into_stores(&mcp_carrier_store_paths(), &[item]);
    if let Some(line) = mcp_sync_line(
        crate::logline::role(crate::logline::stamped()),
        "a swap hand-off",
        &changed,
    ) {
        logline!("{line}");
    }
}

/// The one event line an MCP login sync pass owes, or `None` when it changed
/// nothing, prefixed with `role` ([`crate::logline::role`]): the daemon's pass
/// and a hand-off in any process both raise it. Names the servers and the
/// stores only, never a value. PURE.
pub(crate) fn mcp_sync_line(
    role: &str,
    cause: &str,
    stores: &[(PathBuf, Vec<String>)],
) -> Option<String> {
    if stores.is_empty() {
        return None;
    }
    let mut servers: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut targets: Vec<String> = Vec::new();
    for (path, names) in stores {
        servers.extend(names.iter().map(String::as_str));
        targets.push(path.display().to_string());
    }
    Some(format!(
        "{role}: synced MCP server logins ({}) after {cause} into {}",
        servers.into_iter().collect::<Vec<_>>().join(", "),
        targets.join(", ")
    ))
}

/// What the refreshless swap hand-off does with the per-session item once the
/// carry into the incoming member's store has run (or had nothing to carry).
/// Either way the item goes: Claude Code resolves the item before any file, so
/// an item left holding only `mcpOAuth` reads as "Not logged in" and the
/// session never reaches the store its `.credentials.json` now points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only consumer is the macOS refreshless swap hand-off; the rule is pinned on every platform"
    )
)]
pub(crate) enum HandOff {
    /// The store holds what the item carried, or it carried nothing: delete.
    Delete,
    /// The carry failed: quarantine the item's bytes, then delete, so the MCP
    /// logins stay recoverable without stranding the session.
    QuarantineThenDelete,
}

/// See [`HandOff`]. PURE so the rule is pinned on every platform.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS refreshless swap hand-off; the rule is pinned on every platform"
    )
)]
pub(crate) fn hand_off_after_carry(carry_landed: bool) -> HandOff {
    if carry_landed {
        HandOff::Delete
    } else {
        HandOff::QuarantineThenDelete
    }
}

/// macOS: write [`carried_keys_of`] an item into `store`, the incoming
/// member's install source the session's `.credentials.json` now points at,
/// merged by [`merge_carried_into_store`]. Read and write share ONE state-flock
/// hold, the way [`carry_session_item_into`] writes a store, so a re-stamp
/// landing between them cannot be reverted. An absent or unparseable store
/// refuses: the caller then quarantines the item rather than lose what it
/// carried.
#[cfg(target_os = "macos")]
pub(crate) fn carry_item_keys_into_store(
    store: &Path,
    carried: &serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    crate::lock::with_state_lock(|_held| {
        let bytes =
            std::fs::read(store).with_context(|| format!("failed to read {}", store.display()))?;
        let mut value: serde_json::Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("{} is not valid JSON", store.display()))?;
        if !merge_carried_into_store(&mut value, carried)
            .with_context(|| format!("{} is not a credential store", store.display()))?
        {
            return Ok(());
        }
        let out = serde_json::to_vec_pretty(&value).context("failed to serialize the store")?;
        crate::profile::atomic_write_600(store, out)
            .with_context(|| format!("failed to write {}", store.display()))
    })
}

/// Copy [`CARRIED_CREDENTIAL_KEYS`] from the live credential onto `target`
/// before it becomes the live credential, so an account switch keeps MCP-server
/// auth. A key the live file holds overwrites the target's copy; one the live
/// file lacks is left as the target has it. The login is never touched.
///
/// Accepted ceiling: this can add and overwrite, never delete (with the MCP
/// login sync on, [`carry_live_extra_into_ruled`] also drops a login signed
/// out of). A stale block in
/// a store that was not live when the operator revoked it goes live again on
/// switch-in. Per-server logouts do propagate, because Claude Code keeps the
/// `mcpOAuth` object and deletes only the entry, so the live file carries the
/// shrunken object forward. Pruning instead would wipe real logins the first
/// time a freshly-logged-in account became live, which is the worse trade. The
/// upgrade path is a clauth-owned canonical copy the per-store copies reconcile
/// against, which is only worth its moving parts once revocation is a surface.
///
/// A no-op when either file is unreadable. With `preserve_non_login_keys` off
/// also a no-op when `target` is the static-token sidecar: every sidecar writer
/// then rebuilds that file from its token alone, so a block carried there is
/// dropped at the next re-mint and sits on disk for nothing until then. With it
/// on the writers keep it ([`keep_non_login_in_sidecar`]), and the carry has to
/// reach the sidecar: the per-account sync puts the outgoing account's MCP
/// logins into its own sidecar, and without the carry refreshing them there a
/// switch back would put a copy live whose refresh token another account's
/// session has since spent.
#[cfg(test)]
fn carry_live_extra_into(
    link: &Path,
    target: &Path,
    name: &ProfileName,
    preserve: bool,
) -> Result<()> {
    carry_live_extra_into_ruled(link, target, name, preserve, None)
}

/// [`carry_live_extra_into`] under the MCP login sync's same-login rule when
/// `sync` is the sync's record (the sync on): an MCP login the target holds
/// as its own is never replaced by a copy of another login, and a login
/// signed out of is neither carried nor left in the target
/// ([`crate::mcp_sync::SyncState::carry_rule`]). `None` is the carry as it
/// stands with the sync off.
fn carry_live_extra_into_ruled(
    link: &Path,
    target: &Path,
    name: &ProfileName,
    preserve: bool,
    sync: Option<&crate::mcp_sync::SyncState>,
) -> Result<()> {
    if !preserve
        && target
            .file_name()
            .is_some_and(|n| n == "session-token.json")
    {
        return Ok(());
    }
    let Ok(mut live) = read_json_file::<serde_json::Value>(link) else {
        return Ok(());
    };
    // A signed-out login a running session still holds in the live slot is
    // never carried, nor parked.
    if let (Some(state), Some(obj)) = (sync, live.as_object_mut()) {
        state.drop_tombstoned(obj);
    }
    let Ok(mut stored) = read_json_file::<serde_json::Value>(target) else {
        // No store to carry into. An api-key or third-party profile keeps no
        // credentials file, so the relink below removes the live slot and
        // nothing recreates what it held. Park it against the day this profile
        // has a store again, rather than returning and dropping it.
        park_mcp_logins(name, &live);
        return Ok(());
    };
    let own = stored.clone();
    let (Some(live_obj), Some(stored_obj)) = (live.as_object(), stored.as_object_mut()) else {
        return Ok(());
    };
    let carried = carry_live_extra_over(stored_obj, live_obj);
    let kept = sync.is_some_and(|state| {
        state.carry_rule(
            &mut stored,
            &own,
            Some(&crate::mcp_sync::path_key(link)),
            Some(&crate::mcp_sync::path_key(target)),
        )
    });
    if (carried || kept) && stored != own {
        atomic_write_600(target, serde_json::to_string_pretty(&stored)?)
            .context("failed to carry MCP server logins into profile credentials")?;
    }
    Ok(())
}

/// The switch carry's same-login rule while the MCP login sync is on: once
/// [`carry_live_extra_over`] has carried the live slot's keys over `merged`
/// (the target store, or on macOS the item a switch writes), every MCP login
/// `own` (the target before the carry) held as its own, independent of the
/// carried copy, goes back ([`crate::mcp_sync::SyncState::keep_own_logins`]),
/// and no copy of a login signed out of stays
/// ([`crate::mcp_sync::SyncState::carry_rule`]). A copy of the same login
/// stays carried. With the sync off the carry stands
/// as it is. `live_key` and `own_key` name the two sides as sync sources
/// where the caller knows them. Returns whether `merged` changed.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the only caller is the macOS Keychain switch write; the rule is pinned on every platform"
    )
)]
pub(crate) fn keep_own_mcp_logins(
    merged: &mut serde_json::Value,
    own: &serde_json::Value,
    live_key: Option<&str>,
    own_key: Option<&str>,
) -> bool {
    mcp_sync_carry_rule().is_some_and(|state| state.carry_rule(merged, own, live_key, own_key))
}

/// The record a switch carry applies the same-login rule from: `Some` while
/// the MCP login sync is on ([`sync_mcp_logins`]).
fn mcp_sync_carry_rule() -> Option<crate::mcp_sync::SyncState> {
    sync_mcp_logins().then(crate::mcp_sync::SyncState::load)
}

/// While the MCP login sync is on, drop from `source` (a file or item about
/// to be merged into a store) every copy of a login the sync's record holds
/// as signed out of, so no merge carries one back into a store. Unchanged
/// with the sync off.
pub(crate) fn drop_signed_out_logins(source: &mut serde_json::Value) {
    if let Some(state) = mcp_sync_carry_rule()
        && let Some(obj) = source.as_object_mut()
    {
        state.drop_tombstoned(obj);
    }
}

/// Copy [`CARRIED_CREDENTIAL_KEYS`] out of `source` into `name`'s parked store.
///
/// Nothing is written when `source` carries none of them, so an absent parked
/// file and an empty one never both mean "parked, and there was nothing" —
/// [`restore_parked_mcp_logins`] would re-attach the empty one as if it were a
/// login set. Best-effort like the carry itself: `write_profile_cache_for`
/// swallows its own failures, and keeping MCP logins is a convenience where
/// completing the capture or switch that triggered this is not.
fn park_mcp_logins(name: &ProfileName, source: &serde_json::Value) {
    let Some(obj) = source.as_object() else {
        return;
    };
    let parked: serde_json::Map<String, serde_json::Value> = CARRIED_CREDENTIAL_KEYS
        .iter()
        .filter_map(|key| obj.get(*key).map(|v| ((*key).to_string(), v.clone())))
        .collect();
    if parked.is_empty() {
        return;
    }
    let mut parked = serde_json::Value::Object(parked);
    if let Some(waiting) = crate::profile_cache::load_profile_cache::<serde_json::Value>(
        name,
        crate::profile_cache::MCP_LOGINS_FILE,
    ) {
        parked = crate::mcp_hand_back::beside_waiting(parked, &waiting);
    }
    crate::profile_cache::write_profile_cache_for(
        Harness::Claude,
        name,
        crate::profile_cache::MCP_LOGINS_FILE,
        &parked,
    );
}

/// Park `name`'s MCP-server logins out of a credential store about to be
/// removed. `write_profile_credentials` deletes that file whenever a profile stops storing a
/// login (a recapture onto a third-party endpoint, a blanked OAuth login), and
/// where the live slot is clauth's symlink that file IS what the slot resolves
/// to — so the logins are already unreachable by the time any relink runs, and
/// the carry above never sees them. Reading the STORE rather than the live slot
/// is what makes this behave the same on a host that copies the slot instead.
pub(crate) fn park_mcp_logins_from_store(name: &ProfileName, store: &Path) {
    if let Ok(existing) = read_json_file::<serde_json::Value>(store) {
        park_mcp_logins(name, &existing);
    }
}

/// Merge `name`'s parked MCP-server logins back into a credential store it has
/// just regained, then drop the parked copy. A capture writes the login alone
/// and carries no `mcpOAuth`, so a login the store does hold came after the
/// block left it, out of a session's own file, and stays. The parked copy is
/// dropped only once the merged write has landed, so a failure here costs a
/// retry rather than the logins. With the MCP login sync off the block wins
/// outright.
///
/// Re-filtered through [`CARRIED_CREDENTIAL_KEYS`] on the way back in: the park
/// already filtered, so this only bounds what a hand-edited parked file can put
/// into a credential store.
///
/// What a session handed back ([`crate::mcp_hand_back`]) stays parked too, for
/// the sync pass that tells the other accounts; its logins are part of the
/// block only where the store holds no MCP logins at all. With the MCP login
/// sync off no pass comes, so they merge into the store here, server by server.
pub(crate) fn restore_parked_mcp_logins(name: &ProfileName, store: &Path) {
    let Some(parked) = crate::profile_cache::load_profile_cache::<serde_json::Value>(
        name,
        crate::profile_cache::MCP_LOGINS_FILE,
    ) else {
        return;
    };
    let Ok(mut stored) = read_json_file::<serde_json::Value>(store) else {
        return;
    };
    let Some(stored_obj) = stored.as_object_mut() else {
        return;
    };
    let handed_back = crate::mcp_hand_back::handed_back_part(&parked);
    let sync = sync_mcp_logins();
    let waits = handed_back.is_some() && sync;
    let holds_logins = stored_obj
        .get(MCP_OAUTH_KEY)
        .is_some_and(serde_json::Value::is_object);
    let mut block = if handed_back.is_some() && holds_logins {
        crate::mcp_hand_back::without_handed_back(&parked)
    } else {
        parked
    };
    drop_signed_out_logins(&mut block);
    let Some(block) = block.as_object() else {
        return;
    };
    if waits
        && !CARRIED_CREDENTIAL_KEYS
            .iter()
            .any(|key| block.contains_key(*key))
    {
        return;
    }
    for key in CARRIED_CREDENTIAL_KEYS {
        if let Some(mut value) = block.get(key).cloned() {
            if let Some(held) = stored_obj.get(key).and_then(|held| held.as_object())
                && let Some(restored) = value.as_object_mut().filter(|_| sync)
            {
                for (server, entry) in held {
                    if token_entry_usable(entry) || !restored.contains_key(server) {
                        restored.insert(server.clone(), entry.clone());
                    }
                }
            }
            stored_obj.insert(key.to_string(), value);
        }
    }
    if !waits
        && let Some(logins) = handed_back
            .as_ref()
            .and_then(|part| part.get(MCP_OAUTH_KEY))
    {
        merge_fresher_key(stored_obj, MCP_OAUTH_KEY, logins, true);
    }
    let landed = serde_json::to_string_pretty(&stored)
        .ok()
        .is_some_and(|bytes| atomic_write_600(store, bytes).is_ok());
    if !landed {
        return;
    }
    match handed_back.filter(|_| waits) {
        Some(waiting) => crate::profile_cache::write_profile_cache_for(
            Harness::Claude,
            name,
            crate::profile_cache::MCP_LOGINS_FILE,
            &waiting,
        ),
        None => {
            crate::profile_cache::remove_profile_cache(name, crate::profile_cache::MCP_LOGINS_FILE);
        }
    }
}

/// Run [`carry_live_extra_into`] for a switch onto `name`, reporting a failure
/// instead of raising it. Preserving MCP logins is a convenience; completing the
/// switch is not, so an unwritable profile directory must not strand the
/// operator on the outgoing account.
fn carry_live_extra_best_effort(link: &Path, target: &Path, name: &ProfileName, preserve: bool) {
    if let Err(e) =
        carry_live_extra_into_ruled(link, target, name, preserve, mcp_sync_carry_rule().as_ref())
    {
        logline!(
            "clauth: switched to '{name}' but could not carry its MCP server logins: {e:#}. \
             Re-authenticate any MCP server that reports a signed-out session"
        );
    }
}

/// Merge [`CARRIED_CREDENTIAL_KEYS`] from the credential at `link` into the store
/// at `target` before a relink installs it, reporting whether it wrote. The
/// fresher copy stays per key and per server ([`fresher_copy`]): a key only
/// `link` holds is added, one it lacks is left as `target` has it, nothing is
/// deleted, and the login is never touched.
///
/// [`carry_live_extra_into`]'s sibling for a live file that is no account's login
/// (a static token or a logged-out shell a session saved over the link): its MCP
/// logins belong to no Claude account, so they are kept, but an older copy never
/// lands over the store's newer one, whose refresh token a peer session may
/// already have spent. Only the carried keys cross: the file can be a stale
/// row's copy of another account, and a key that authenticates or names one
/// beside the store's login would carry that account's identity in.
///
/// A no-op when either side is absent or unreadable ([`read_store_for_merge`]),
/// into a `session-token.json` target with `preserve_non_login_keys` off (every
/// sidecar writer then rebuilds that file from its token alone), and while a
/// rotation is staged beside the target ([`crate::profile::rotation_staged_beside`]),
/// whose staged pair the write would discard.
///
/// A carried key lands only as a JSON object: a null or any other value says
/// nothing about the servers, so it carries nothing. Where both sides hold an
/// object, the store's copy stays unless the file's is strictly fresher — the
/// file's expiry later than the store's, or present where the store has none —
/// since the file sat unheld while peer sessions wrote the store through their
/// links. A tie, or no expiry on either side, keeps the store's, and a server
/// only one side holds survives either way. Ahead of the expiries, a copy that
/// can authenticate beats a signed-out one on either side ([`fresher_copy`]).
/// With the MCP login sync on, a login signed out of is never carried
/// ([`drop_signed_out_logins`]).
fn carry_live_extra_fresher_into(link: &Path, target: &Path, preserve: bool) -> Result<bool> {
    if !preserve
        && target
            .file_name()
            .is_some_and(|n| n == "session-token.json")
    {
        return Ok(false);
    }
    let purpose = "this relink goes ahead without the MCP logins the saved login may hold";
    let (Some(mut live), Some(mut stored)) = (
        read_store_for_merge(link, purpose),
        read_store_for_merge(target, purpose),
    ) else {
        return Ok(false);
    };
    drop_signed_out_logins(&mut live);
    let (Some(live_obj), Some(stored_obj)) = (live.as_object(), stored.as_object_mut()) else {
        return Ok(false);
    };
    let mut changed = false;
    for key in CARRIED_CREDENTIAL_KEYS {
        if let Some(value) = live_obj.get(key).filter(|value| value.is_object()) {
            changed |= merge_fresher_key(stored_obj, key, value, false);
        }
    }
    if !changed {
        return Ok(false);
    }
    if crate::profile::rotation_staged_beside(target) {
        let purpose = "the shell's MCP logins were not merged into its store, and the relink that \
             follows takes the shell's file away";
        logline!(
            "clauth: a rotation is staged beside {}, so {purpose}",
            target.display()
        );
        return Ok(false);
    }
    atomic_write_600(target, serde_json::to_string_pretty(&stored)?)
        .context("failed to merge the session's MCP server logins into its store")?;
    Ok(true)
}

/// Run [`carry_live_extra_fresher_into`], reporting a failure instead of raising
/// it: keeping MCP logins is a convenience, and the relink it rides on is not.
pub(crate) fn carry_live_extra_fresher_best_effort(link: &Path, target: &Path, preserve: bool) {
    if let Err(e) = carry_live_extra_fresher_into(link, target, preserve) {
        logline!(
            "clauth: could not merge the session's MCP server logins into {}: {e:#}. \
             Re-authenticate any MCP server that reports a signed-out session",
            target.display()
        );
    }
}

/// Whether every key of a credential store other than the login stays with the
/// account whose store it is (`preserve_non_login_keys` in profiles.toml,
/// default on). Read off disk at the moment it matters, the way every persist
/// leg re-reads the record, so a daemon holding a config from before an edit
/// acts on what the file says now. A profiles.toml that does not load reads ON:
/// a broken hand-edit then keeps keys rather than stripping them, on every side
/// that reads this (the sidecar writers, the syncs, the Keychain sign-out).
pub(crate) fn preserve_non_login_keys() -> bool {
    crate::profile::load_app_state().map_or(true, |state| state.preserve_non_login_keys)
}

/// The non-empty access token of `store`'s login, the line [`classify_link_at`]
/// and the link guard draw: two blank logins are two logged-out shells, never
/// the same account.
fn login_access_token(store: &serde_json::Value) -> Option<&str> {
    store
        .get("claudeAiOauth")?
        .get("accessToken")?
        .as_str()
        .filter(|token| !token.is_empty())
}

/// Read a credential store for a merge, `None` when there is nothing to merge
/// with. An absent file is silent; one that is present but unreadable or not
/// JSON says so on the event line, `purpose` naming what the skip costs, so a
/// merge skipped over it does not let its keys die unlogged with the next write.
fn read_store_for_merge(path: &Path, purpose: &str) -> Option<serde_json::Value> {
    match read_store_for_merge_quietly(path)? {
        Ok(value) => Some(value),
        Err(reason) => {
            logline!("clauth: {reason}, so {purpose}");
            None
        }
    }
}

/// [`read_store_for_merge`]'s read without its event line: `None` when the
/// file is absent, `Some(Err(reason))` when it is present but unreadable or
/// not JSON, `reason` phrased to follow `clauth: ` and precede
/// `, so <purpose>`. A caller that reads candidates before its decision (the
/// Keychain owner search) keeps the reasons and names only the ones whose loss
/// it can state.
fn read_store_for_merge_quietly(path: &Path) -> Option<Result<serde_json::Value, String>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(Err(format!("could not read {} ({e})", path.display()))),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(Ok(value)),
        Err(e) => {
            let frame = crate::format::parse_refusal(
                format!("{} is not valid JSON", path.display()),
                crate::format::json_parse_position(&e),
            )
            .to_string();
            Some(Err(frame))
        }
    }
}

/// Copy every non-login key of `source` onto `target` (every key but
/// [`LOGIN_CREDENTIAL_KEYS`]), reporting whether anything changed. A key only
/// `source` holds is added; one it lacks is left as `target` has it; where both
/// hold one, [`fresher_copy`] decides what stays. A refresh moves a login's
/// expiry forward, so an older copy (a live file a `clauth start` session's
/// refresh has since overtaken, a backup's) never lands over a newer one, whose
/// refresh token the older one's may already have been spent for. Nothing is
/// ever deleted, and the login and its identity keys are never touched, on
/// either side.
fn copy_non_login_keys(target: &mut serde_json::Value, source: &serde_json::Value) -> bool {
    let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) else {
        return false;
    };
    let mut changed = false;
    for (key, value) in source {
        if LOGIN_CREDENTIAL_KEYS.contains(&key.as_str()) {
            continue;
        }
        changed |= merge_fresher_key(target, key, value, true);
    }
    changed
}

/// Merge one key of `source` into `target`, [`fresher_copy`] deciding where both
/// hold a copy and `source`'s landing whole where only it does, reporting whether
/// `target` changed. `source_on_tie` picks the copy that stays where the
/// expiries tie or neither side carries one; a copy that can authenticate still
/// beats a signed-out one, and then a copy with an expiry one without,
/// whichever side. `true` for [`copy_non_login_keys`], whose source
/// is a live file a refresh moves forward, `false` for
/// [`carry_live_extra_fresher_into`], whose file sat unheld while peer sessions
/// wrote the store.
fn merge_fresher_key(
    target: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: &serde_json::Value,
    source_on_tie: bool,
) -> bool {
    let merged = match target.get(key) {
        Some(held) => {
            let (held, source) = if source_on_tie {
                (held, value)
            } else {
                (value, held)
            };
            fresher_copy(held, source)
        }
        None => value.clone(),
    };
    if target.get(key) == Some(&merged) {
        return false;
    }
    target.insert(key.to_string(), merged);
    true
}

/// What stays of a key both sides hold: `held`, the target's copy, and
/// `source`'s. A token (an object with `expiresAt`, `accessToken` or
/// `refreshToken`, a design login) is one value and never mixed: a copy that
/// can authenticate ([`token_entry_usable`]) always beats one that cannot,
/// whatever the expiries; between two that both can or both cannot, the copy
/// that expires later stays, `source`'s on a tie, and one without an expiry
/// never replaces one that has one. Two objects that are not tokens are merged
/// one level deep, keeping every entry either side holds: an entry that is a
/// token follows the same rule, any other entry takes `source`'s copy, and an
/// entry only the target holds stays. That is what the MCP logins, a map of
/// tokens with one per server, need: a server only the target holds stays, so
/// a per-server logout reaches the store with the next switch-in's carry, not
/// through this. Where either side is not an object, `source`'s copy wins
/// whole.
fn fresher_copy(held: &serde_json::Value, source: &serde_json::Value) -> serde_json::Value {
    if let Some(kept) = fresher_token(held, source) {
        return kept;
    }
    match (held.as_object(), source.as_object()) {
        (Some(held_map), Some(source_map)) => {
            let mut merged = held_map.clone();
            for (entry, value) in source_map {
                let kept = held_map
                    .get(entry)
                    .and_then(|held_entry| fresher_token(held_entry, value))
                    .unwrap_or_else(|| value.clone());
                merged.insert(entry.clone(), kept);
            }
            serde_json::Value::Object(merged)
        }
        _ => source.clone(),
    }
}

/// [`fresher_copy`]'s token rule, `None` when neither side is a token.
fn fresher_token(
    held: &serde_json::Value,
    source: &serde_json::Value,
) -> Option<serde_json::Value> {
    let is_token = |value: &serde_json::Value| {
        value.as_object().is_some_and(|obj| {
            ["expiresAt", "accessToken", "refreshToken"]
                .iter()
                .any(|field| obj.contains_key(*field))
        })
    };
    match (is_token(held), is_token(source)) {
        (false, false) => return None,
        // A token is never replaced by something that is none (an emptied
        // object), which would drop a login no copy replaced.
        (true, false) => return Some(held.clone()),
        _ => {}
    }
    // A signed-out copy (no access or refresh token left) never replaces one
    // that can still authenticate, and is always replaced by one, whatever the
    // clocks.
    match (token_entry_usable(held), token_entry_usable(source)) {
        (true, false) => return Some(held.clone()),
        (false, true) => return Some(source.clone()),
        _ => {}
    }
    Some(match (token_expiry(held), token_expiry(source)) {
        (Some(held_at), Some(source_at)) if held_at > source_at => held.clone(),
        (Some(_), None) => held.clone(),
        _ => source.clone(),
    })
}

fn token_expiry(entry: &serde_json::Value) -> Option<i64> {
    let at = entry.get("expiresAt")?;
    at.as_i64()
        .or_else(|| at.as_f64().map(|at| at.trunc() as i64))
}

/// Whether both token entries carry an expiry date and `new`'s is the later.
pub(crate) fn token_expires_later(new: &serde_json::Value, held: &serde_json::Value) -> bool {
    token_expiry(new)
        .zip(token_expiry(held))
        .is_some_and(|(new, held)| new > held)
}

/// The names of `value`'s non-login keys, for an event line (names only).
fn non_login_key_names(value: &serde_json::Value) -> Vec<&str> {
    value
        .as_object()
        .map(|obj| {
            obj.keys()
                .map(String::as_str)
                .filter(|key| !LOGIN_CREDENTIAL_KEYS.contains(key))
                .collect()
        })
        .unwrap_or_default()
}

/// The bytes a static-token sidecar writer publishes at `sidecar`: `fresh`, the
/// file rebuilt from a token, plus every non-login key the current sidecar
/// holds, a `/design-login` a sync put there among them. Every sidecar writer
/// rebuilds the file from its token alone, so without this a re-mint, a rolling
/// re-stamp or a restore drops what the account kept beside its login. The
/// keep-everything rule an account's own `credentials.json` gets on every token
/// write ([`crate::profile::preserve_extra_blocks`]), minus the login's identity
/// keys ([`LOGIN_CREDENTIAL_KEYS`]): those belong to the login being replaced,
/// and a re-mint can be another account's token.
///
/// With no sidecar yet (the first mint on this profile, or the first roll) the
/// keys come from the profile's `credentials.json`, the same account's other
/// store, so a design login saved while the profile ran on its OAuth login is
/// installed with the new token too. Every caller first saves the live file
/// into the install source ([`sync_live_extra_into_install_source`]), that
/// `credentials.json` on this path, so what only the live file held beside the
/// login being replaced is read here too.
///
/// `fresh` unchanged when `preserve_non_login_keys` is off, and when the
/// current sidecar is a mis-fill: the keys beside a mis-filled login can be
/// another account's, and a mis-fill's contents are evidence, not this
/// account's data. A present file that does not read or parse is skipped with
/// an event line ([`read_store_for_merge`]); keeping keys is a convenience, and
/// the write it rides on is not. Callers hold the state flock, so the read and
/// their write see the same file.
fn keep_non_login_in_sidecar(fresh: &[u8], sidecar: &Path) -> Vec<u8> {
    if !preserve_non_login_keys() {
        return fresh.to_vec();
    }
    let source = if sidecar.symlink_metadata().is_ok() {
        sidecar.to_path_buf()
    } else {
        sidecar.with_file_name("credentials.json")
    };
    let Some(mut current) = read_store_for_merge(
        &source,
        "this write goes ahead without the non-login keys it may hold (a design login, MCP \
         logins)",
    ) else {
        return fresh.to_vec();
    };
    let misfilled = serde_json::from_value::<ClaudeCredentials>(current.clone())
        .ok()
        .and_then(|creds| creds.claude_ai_oauth)
        .is_some_and(|oauth| sidecar_kind_of(&oauth) == SidecarKind::Misfilled);
    if source == sidecar && misfilled {
        return fresh.to_vec();
    }
    if source != sidecar {
        // Crossing from the account's other store, the keys take every
        // merge's rule; a rewrite of the sidecar over itself keeps its own.
        drop_signed_out_logins(&mut current);
    }
    let Ok(mut rebuilt) = serde_json::from_slice::<serde_json::Value>(fresh) else {
        return fresh.to_vec();
    };
    if !copy_non_login_keys(&mut rebuilt, &current) {
        return fresh.to_vec();
    }
    serde_json::to_vec_pretty(&rebuilt).unwrap_or_else(|_| fresh.to_vec())
}

/// `store` with `source`'s non-login keys merged over it, or `None` when
/// nothing is to be written: `source`'s login is not `store`'s (the same
/// non-empty access token), or the merge changes nothing. The rule every
/// per-account sync applies, the live file's ([`sync_live_extra_into`]) and the
/// macOS Keychain item's ([`sync_item_into_its_store`]). PURE, so it is pinned
/// on every platform.
pub(crate) fn non_login_keys_onto_own_store(
    source: &serde_json::Value,
    store: &serde_json::Value,
) -> Option<serde_json::Value> {
    non_login_keys_for_login(source, store, login_access_token(store)?)
}

/// `store` with `source`'s non-login keys merged over it when `source`'s login
/// is `login`, `None` when it is not or nothing changes. The store's own login
/// for every sync but the one after a rotation, which matches the live file
/// against the login the rotation just replaced.
fn non_login_keys_for_login(
    source: &serde_json::Value,
    store: &serde_json::Value,
    login: &str,
) -> Option<serde_json::Value> {
    if login_access_token(source) != Some(login) {
        return None;
    }
    let mut synced = store.clone();
    copy_non_login_keys(&mut synced, source).then_some(synced)
}

/// Sync the live credential's non-login keys into `store`, the store of the
/// account the live login belongs to, reporting whether it wrote. The
/// per-account half of preservation: Claude Code saves a `/design-login` (and
/// anything else it adds beside the login) into the live file, and on Linux its
/// staged write replaces clauth's symlink with a regular file, so without this
/// the next relink onto the store, a switch's or the daemon's and TUI's boot
/// reconcile's, discards what only that file held.
///
/// Only when the live login IS `store`'s ([`non_login_keys_onto_own_store`]): a
/// live file carrying another account's login is not this account's data, and
/// what crosses accounts is the carry's decision alone
/// ([`CARRIED_CREDENTIAL_KEYS`]). A no-op when the live slot resolves to
/// `store` itself, when either side is absent, and when the live file holds
/// nothing beside its login: no store is read then, so a torn one names no
/// loss. A present side that does not parse is skipped with an event line.
/// Stands down while a rotation is staged beside a `credentials.json` store
/// ([`crate::profile::rotation_staged_beside`]): a store written after the
/// stage reads as the newer commit, and the load would discard the staged pair.
/// The keys then stay only in the live file: a caller that relinks it away
/// right after (a switch, the boot reconcile, the adoption) loses them with it,
/// and one that leaves it in place (a rotation's sync, a sidecar writer's
/// pre-save) leaves them there for a later sync, which carries them only while
/// the live login still matches the store's.
///
/// Accepted ceiling, the carry's own: this adds and overwrites, never deletes,
/// so a key Claude Code removed from the live file stays in the store. Where
/// both hold a copy, the fresher stays ([`copy_non_login_keys`]). With the MCP
/// login sync on, a login signed out of is never saved back
/// ([`drop_signed_out_logins`]), here nor in any other merge of a file's,
/// item's or parked block's MCP logins into a store.
pub(crate) fn sync_live_extra_into(link: &Path, store: &Path) -> Result<bool> {
    sync_live_extra_matching(link, store, None)
}

/// [`sync_live_extra_into`] with the live login it must match: `None` for the
/// store's own, `Some` for the login a rotation just replaced in the store.
fn sync_live_extra_matching(link: &Path, store: &Path, login: Option<&str>) -> Result<bool> {
    if paths_equivalent(link, store) {
        return Ok(false);
    }
    let purpose = "the live credential's non-login keys (a design login, MCP logins) were not \
                   saved into the account's store";
    let Some(mut live) = read_store_for_merge(link, purpose) else {
        return Ok(false);
    };
    if non_login_key_names(&live).is_empty() {
        return Ok(false);
    }
    let Some(stored) = read_store_for_merge(store, purpose) else {
        return Ok(false);
    };
    drop_signed_out_logins(&mut live);
    let synced = match login {
        Some(login) => non_login_keys_for_login(&live, &stored, login),
        None => non_login_keys_onto_own_store(&live, &stored),
    };
    let Some(synced) = synced else {
        return Ok(false);
    };
    if crate::profile::rotation_staged_beside(store) {
        logline!(
            "clauth: a rotation is staged beside {}, so {purpose}",
            store.display()
        );
        return Ok(false);
    }
    atomic_write_600(store, serde_json::to_string_pretty(&synced)?)
        .context("failed to save the live credential's non-login keys into its store")?;
    Ok(true)
}

/// After clauth rotated `name`'s chain: the live file Claude Code wrote beside
/// the login the rotation replaced (`previous_login`, a `/design-login`) is
/// still this account's, but its login no longer matches the store's, so no
/// later sync would recognise it. Matched against the replaced login instead,
/// and saved beside the rotated pair. Runs once the store holds the rotated
/// pair (the stage exists to make that pair durable before anything else
/// writes), under the rotation's state-flock hold. Best-effort, logged.
pub(crate) fn sync_live_extra_after_rotation(name: &ProfileName, previous_login: &str) {
    if !preserve_non_login_keys() {
        return;
    }
    let (Ok(link), Ok(store)) = (claude_credentials_path(), install_source_path(name)) else {
        return;
    };
    if let Err(e) = sync_live_extra_matching(&link, &store, Some(previous_login)) {
        logline!(
            "clauth: could not save the live credential's non-login keys into {} after \
             rotating '{name}': {e:#}",
            store.display()
        );
    }
}

/// Run [`sync_live_extra_into`], reporting a failure instead of raising it:
/// keeping a design login is a convenience, and completing the relink, switch
/// or rotation it rides on is not.
pub(crate) fn sync_live_extra_best_effort(link: &Path, store: &Path) {
    sync_live_extra_matching_best_effort(link, store, None);
}

/// The sync a relink makes before it replaces the live file: matched against
/// `store`'s login, and against the one a re-login just replaced there.
fn sync_live_extra_for_relink(link: &Path, store: &Path, replaced: Option<&ReplacedLogin>) {
    sync_live_extra_best_effort(link, store);
    if let Some(login) = replaced.filter(|login| login.keeps_keys) {
        sync_live_extra_matching_best_effort(link, store, Some(&login.access));
    }
}

/// [`sync_live_extra_best_effort`] with the live login it must match: `None`
/// for the store's own (the plain [`sync_live_extra_into`]), `Some` for one
/// that login replaced: the older login an adoption's relink found (rule 2),
/// or a re-login's. One log text serves both. The `match` is a
/// reachability constraint, not dispatch: the rotation path keeps its own
/// message ([`sync_live_extra_after_rotation`]), so its `None` arm is the one
/// way the binary still reaches [`sync_live_extra_into`].
pub(crate) fn sync_live_extra_matching_best_effort(link: &Path, store: &Path, login: Option<&str>) {
    let synced = match login {
        Some(login) => sync_live_extra_matching(link, store, Some(login)),
        None => sync_live_extra_into(link, store),
    };
    if let Err(e) = synced {
        logline!(
            "clauth: could not save the live credential's non-login keys into {}: {e:#}. A design \
             login or MCP login made since the last relink may need signing in again",
            store.display()
        );
    }
}

/// What a failed save of a Keychain item's keys costs, for its event line.
const ITEM_KEYS_UNSAVED: &str = "the macOS Keychain item's non-login keys (a design login) were not saved into its \
     account's store";

/// Save the non-login keys of a Keychain item a relink or sign-out is replacing
/// into the store of the account whose login it holds, reporting whether that
/// store now holds them: the Keychain half of the switch-away sync. On macOS
/// Claude Code keeps its credential store in the item rather than the file
/// (measured on 2.1.283 against a `security` stand-in: it read its login from
/// the item and neither read nor created `.credentials.json`; the regular-file
/// mirror `classify_link_at` describes is not what that build did), so a
/// `/design-login` lives there alone, and a switch's install writes the
/// incoming store over it with only the MCP-server logins carried.
///
/// The owner is the store holding the item's login (the same non-empty access
/// token), looked for in this order: `relinked`, the store a relink installs;
/// the on-disk active profile's, still the outgoing account while a switch
/// relinks; the one roster profile whose store does. Each store is read at most
/// once per call: the active profile's, asked first, is skipped when the roster
/// walk reaches it. A profiles.toml that does not load falls back to every
/// profile directory on disk. An item holding no non-login key at all (not even
/// the carried MCP logins) returns `false` before any store is read: no store
/// has anything to take from it. No owner, or two stores claiming one login,
/// saves nothing, saying so when the item holds such keys; an item holding them
/// beside no login says so only on the relink, where the install is about to
/// drop them. The no-login and no-owner lines name only the keys the install
/// would drop (a design login); a failed read or write names the carried MCP
/// logins when they are all the item holds beside its login. A store that does
/// not read is no owner, and its line waits for the search to end with none, so
/// a merge that lands is never contradicted on the event line. clauth rotates
/// the chain it mirrors into the item and writes the store first, so the two
/// agree in the normal state; after a refresh Claude Code made inside the item
/// no store matches (not measured). Callers hold the state flock and pass the
/// item as read before the write, so this spends no `security` call of its own.
/// Best-effort: a failure costs the keys, never the switch.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS Keychain relink and sign-out; the owner search is pinned on every platform"
    )
)]
pub(crate) fn sync_item_into_its_store(item: &serde_json::Value, relinked: Option<&Path>) -> bool {
    let non_login = non_login_key_names(item);
    if non_login.is_empty() {
        return false;
    }
    let unsaved: Vec<&str> = non_login
        .into_iter()
        .filter(|key| !CARRIED_CREDENTIAL_KEYS.contains(key))
        .collect();
    let Some(login) = login_access_token(item) else {
        if relinked.is_some() && !unsaved.is_empty() {
            logline!(
                "clauth: the macOS Keychain item held {} with no login beside it, so no \
                 account's store takes it and the install replaces it",
                unsaved.join(", ")
            );
        }
        return false;
    };
    let purpose = if unsaved.is_empty() {
        "the macOS Keychain item's MCP logins could not be merged into its account's store"
    } else {
        ITEM_KEYS_UNSAVED
    };
    let owns = |store: &Path, failed: &mut Vec<(PathBuf, String)>| {
        let read = read_store_for_merge_quietly(store);
        match read {
            None => None,
            Some(Ok(value)) => {
                (login_access_token(&value) == Some(login)).then(|| (store.to_path_buf(), value))
            }
            Some(Err(reason)) => {
                failed.push((store.to_path_buf(), reason));
                None
            }
        }
    };
    // Every store already read: a failed read claims nothing, so skipping it
    // later cannot change the owner. A torn store is named once, at the end,
    // and only when the search finds no owner.
    let mut examined: Vec<PathBuf> = Vec::new();
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    let owner = if let Some(store) = relinked {
        examined.push(store.to_path_buf());
        owns(store, &mut failed)
    } else {
        None
    };
    let owner = owner.or_else(|| {
        let names = match crate::profile::load_app_state() {
            Ok(state) => {
                let active_store = state
                    .active_profile
                    .as_ref()
                    .and_then(|name| install_source_path(name).ok())
                    .filter(|store| !examined.contains(store));
                if let Some(store) = active_store.as_deref() {
                    examined.push(store.to_path_buf());
                    let active = owns(store, &mut failed);
                    if active.is_some() {
                        return active;
                    }
                }
                state.profiles
            }
            Err(_) => crate::profile::profile_names_on_disk(),
        };
        let mut owners = names
            .iter()
            .filter_map(|name| install_source_path(name).ok())
            .filter(|store| !examined.contains(store))
            .filter_map(|store| owns(&store, &mut failed));
        match (owners.next(), owners.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    });
    let Some((store, value)) = owner else {
        for (_, reason) in &failed {
            logline!("clauth: {reason}, so {purpose}");
        }
        if !unsaved.is_empty() {
            logline!(
                "clauth: no single profile holds the macOS Keychain item's login, so {} it held \
                 beside the login was not saved into an account's store",
                unsaved.join(", ")
            );
        }
        return false;
    };
    write_item_keys(item, &store, &value, login, purpose)
}

/// [`sync_item_into_its_store`] for an item whose owner is known: `store`,
/// whose login the item's was until a re-login replaced it there. Nothing is
/// lost where the save fails: the write that follows keeps these keys in the
/// item.
#[cfg(target_os = "macos")]
fn save_own_item_keys(item: &serde_json::Value, store: &Path) {
    if non_login_key_names(item).is_empty() {
        return;
    }
    if let Some(login) = login_access_token(item)
        && let Some(value) = read_store_for_merge(store, ITEM_KEYS_UNSAVED)
    {
        write_item_keys(item, store, &value, login, ITEM_KEYS_UNSAVED);
    }
}

/// Merge `item`'s non-login keys over `value`, the content of `store`, while
/// `item` holds `login`, and write the file back, reporting whether `store`
/// holds them now. `purpose` is what a line about a failure says it cost.
fn write_item_keys(
    item: &serde_json::Value,
    store: &Path,
    value: &serde_json::Value,
    login: &str,
    purpose: &str,
) -> bool {
    let mut item = item.clone();
    drop_signed_out_logins(&mut item);
    let Some(synced) = non_login_keys_for_login(&item, value, login) else {
        return true;
    };
    if crate::profile::rotation_staged_beside(store) {
        logline!(
            "clauth: a rotation is staged beside {}, so {purpose}",
            store.display()
        );
        return false;
    }
    let written = serde_json::to_string_pretty(&synced)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| atomic_write_600(store, bytes).map_err(anyhow::Error::from));
    match written {
        Ok(()) => true,
        Err(e) => {
            logline!("clauth: {purpose}: {e:#}");
            false
        }
    }
}

/// Move the sidecar's non-login keys into the profile's `credentials.json`
/// before the sidecar goes (a cleared long-lived token), so a design login the
/// account kept there stays installed once `credentials.json` is the install
/// source again. The same account's other store, so no login check, but never
/// out of a mis-fill, whose keys are evidence; the staged-rotation stand-down
/// holds as for every write of that file. A sidecar holding nothing beside its
/// token returns before the store is read, so a torn store names no loss of
/// keys the sidecar does not hold. Callers hold the state flock.
/// Best-effort, logged.
fn hand_sidecar_keys_to_store(sidecar: &Path) {
    if !preserve_non_login_keys() {
        return;
    }
    let store = sidecar.with_file_name("credentials.json");
    let purpose = "the cleared token's non-login keys (a design login, MCP logins) were not \
                   moved into credentials.json";
    let Some(mut held) = read_store_for_merge(sidecar, purpose) else {
        return;
    };
    drop_signed_out_logins(&mut held);
    let misfilled = serde_json::from_value::<ClaudeCredentials>(held.clone())
        .ok()
        .and_then(|creds| creds.claude_ai_oauth)
        .is_some_and(|oauth| sidecar_kind_of(&oauth) == SidecarKind::Misfilled);
    if misfilled {
        return;
    }
    let held_keys = non_login_key_names(&held);
    if held_keys.is_empty() {
        return;
    }
    let Some(mut stored) = read_store_for_merge(&store, purpose) else {
        logline!(
            "clauth: {} held {} beside the cleared token and the profile stores no \
             credentials.json to take them, so they go with the token",
            sidecar.display(),
            held_keys.join(", ")
        );
        return;
    };
    if !copy_non_login_keys(&mut stored, &held) {
        return;
    }
    if crate::profile::rotation_staged_beside(&store) {
        logline!(
            "clauth: a rotation is staged beside {}, so {purpose}",
            store.display()
        );
        return;
    }
    let written = serde_json::to_string_pretty(&stored)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| atomic_write_600(&store, bytes).map_err(anyhow::Error::from));
    if let Err(e) = written {
        logline!("clauth: {purpose}: {e:#}");
    }
}

/// Whether the resolved install source `target` holds a login worth linking:
/// the file exists AND parses as credentials. A store that cannot be read
/// answers "none" here, exactly like a logged-out account with no store, so a
/// switch to it links nothing instead of publishing a link the next switch away
/// would fail reading through.
fn linkable_install_source(target: &Path) -> bool {
    target.exists() && read_json_file::<ClaudeCredentials>(target).is_ok()
}

/// The writer a switch onto `name` settles as: the switch's forcing relink
/// installs where the resolved install source is linkable, and signs the item
/// out — adopting a pending first login, so [`BareItemWriter::SignOut`] —
/// where the source holds no readable login. One judgment shared by the
/// settle, the unattended latch's re-queue check and [`switch_item_writer`],
/// so they cannot drift. An underivable source path reads as linkable and
/// settles as a switch, which only asks more, never less.
pub(crate) fn switch_settle_writer(name: &ProfileName) -> BareItemWriter {
    sign_out_settle_writer(
        install_source_path(name).ok().as_deref(),
        BareItemWriter::Switch,
        BareItemWriter::SignOut,
    )
}

/// Whether the live credential file is a symlink to an unreadable store: the
/// active profile's torn `credentials.json`. In that state the key-preserving
/// syncs would only re-warn over the same torn bytes the torn-store notice
/// already named, so they are skipped. A detached regular live file that cannot
/// be read (a Claude Code write in progress) still syncs and warns — its keys
/// may exist and be about to die.
fn live_link_is_unreadable(link: &Path) -> bool {
    link.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
        && read_json_file::<ClaudeCredentials>(link).is_err()
}

/// The install source the relink refusal judges against: a file on disk, or
/// the bytes a real load's pending-credential landing is about to write there.
enum RelinkTarget<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

impl RelinkTarget<'_> {
    fn login(&self) -> Option<String> {
        let credentials: ClaudeCredentials = match self {
            Self::File(path) => read_json_file(path).ok()?,
            Self::Bytes(bytes) => serde_json::from_slice(bytes).ok()?,
        };
        credentials
            .access_token()
            .map(str::to_string)
            .filter(|t| !t.is_empty())
    }

    fn bytes(&self) -> Option<Vec<u8>> {
        match self {
            Self::File(path) => std::fs::read(path).ok(),
            Self::Bytes(bytes) => Some(bytes.to_vec()),
        }
    }
}

/// The refusal [`link_profile_credentials`] gives for a REGULAR live file
/// before it touches anything: one whose login is not `target`'s is a Claude
/// Code re-login the user has not resolved, and replacing it would drop it.
///
/// A matching LOGIN clears the file, whatever else differs: the non-login
/// blocks are carried across (`carry_live_extra_into`), so a live file
/// differing from the profile only in those is not an unresolved re-login.
/// Non-empty and equal is the same test `classify_link_at` applies, blank
/// clause included: two blanks are two logged-out shells, never a match.
/// Anything the login test cannot clear falls back to the byte compare this
/// replaced, so a file too torn to parse and one holding no login block at all
/// keep refusing exactly as before. Without that fallback both sides read
/// `None`, compare equal, and the live file is removed with nothing to relink.
///
/// A file still holding `replaced`, the login a re-login just took out of the
/// store, is no unresolved re-login either.
fn refuse_unresolved_live_file(
    link: &Path,
    target: &RelinkTarget<'_>,
    name: &ProfileName,
    replaced: Option<&ReplacedLogin>,
) -> Result<()> {
    let login_of = |p: &Path| {
        read_json_file::<ClaudeCredentials>(p)
            .ok()
            .and_then(|c| c.access_token().map(str::to_string))
            .filter(|t| !t.is_empty())
    };
    let is_replaced =
        || replaced.is_some_and(|login| read_json_file(link).is_ok_and(|live| login.is_in(&live)));
    let logins_match = match (login_of(link), target.login()) {
        (Some(live), Some(stored)) => live == stored || is_replaced(),
        _ => false,
    };
    if !logins_match && std::fs::read(link).ok() != target.bytes() {
        anyhow::bail!(
            "refusing to replace .credentials.json: live file differs from profile '{name}'; {} first",
            crate::format::RESOLVE_IN_TUI
        );
    }
    Ok(())
}

/// The read-only half of the relink a rename of the active profile ends with,
/// for a dry run: the same refusal [`link_profile_credentials`] would give for
/// `named`, judged against `source`'s install source: the old profile's before
/// the move (the move keeps its bytes), or `named`'s own when an earlier attempt
/// already moved the directory. With `land_pending`, the real rename's
/// `load_config` lands an adoptable `credentials.json.pending` into the old
/// profile's store before the move, so the check reads the login that landing
/// would write through the same preserving serializer, without writing it. No
/// lock is taken and nothing is written. The macOS Keychain mirror's refusal
/// is not read here: only the real relink can see it.
pub(crate) fn relink_precheck(
    source: &ProfileName,
    named: &ProfileName,
    land_pending: bool,
) -> Result<()> {
    let link = claude_credentials_path()?;
    let Ok(meta) = link.symlink_metadata() else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if land_pending && let Some(landed) = crate::profile::pending_landed_credentials_body(source) {
        return refuse_unresolved_live_file(
            &link,
            &RelinkTarget::Bytes(landed.as_bytes()),
            named,
            None,
        );
    }
    refuse_unresolved_live_file(
        &link,
        &RelinkTarget::File(&install_source_path(source)?),
        named,
        None,
    )
}

/// Refuse what [`publish_credential_link`] at `link` would fail on, as far as
/// a look can tell ([`crate::profile::refuse_unwritable`]).
pub(crate) fn refuse_unwritable_link(link: &Path) -> Result<()> {
    crate::profile::refuse_unwritable(link).context(LINK_CREATE_FAILED)
}

/// Refuse the write [`link_profile_credentials`] would make at the live link
/// and fail on, as far as a look can tell. Arguments as [`relink_precheck`]'s;
/// a live file that check refuses stops the relink before any write, and an
/// account with no login and no live file has none to make.
pub(crate) fn refuse_unwritable_relink(
    source: &ProfileName,
    named: &ProfileName,
    land_pending: bool,
) -> Result<()> {
    if relink_precheck(source, named, land_pending).is_err() {
        return Ok(());
    }
    let link = claude_credentials_path()?;
    let linkable = (land_pending
        && crate::profile::pending_landed_credentials_body(source).is_some())
        || linkable_install_source(&install_source_path(source)?);
    if linkable {
        refuse_unwritable_link(&link)
    } else if link.symlink_metadata().is_ok() {
        crate::profile::refuse_unwritable(&link).context(LINK_REMOVE_FAILED)
    } else {
        Ok(())
    }
}

const LINK_CREATE_FAILED: &str = "failed to create credential symlink";
const LINK_REMOVE_FAILED: &str = "failed to remove old .credentials.json";

/// Symlink `~/.claude/.credentials.json` → profile's `credentials.json` (copy on
/// Windows). Refuses to overwrite a non-matching regular file — that would silently
/// drop a CC re-login the user hasn't resolved yet.
pub(crate) fn link_profile_credentials(name: &ProfileName) -> Result<()> {
    link_after_login(name, None)
}

/// [`link_profile_credentials`] after a re-login that replaced `replaced`: a
/// live file still holding it is no unresolved re-login.
pub(crate) fn link_after_login(name: &ProfileName, replaced: Option<&ReplacedLogin>) -> Result<()> {
    with_state_lock(|_held| {
        let link = claude_credentials_path()?;
        let target = install_source_path(name)?;
        // Decided once for the file publish and the Keychain mirror alike: an
        // unreadable install source takes the mirror's absent arm, never its
        // parse-refusing read, so a switch to a torn store links nothing on
        // every platform.
        let linkable = linkable_install_source(&target);
        // Loaded once for the file sync and the Keychain mirror alike, so one
        // relink cannot act on two different answers across an edit landing
        // between two reads.
        let preserve = preserve_non_login_keys();
        let live_unreadable = live_link_is_unreadable(&link);

        if let Ok(meta) = link.symlink_metadata() {
            if !meta.file_type().is_symlink() {
                refuse_unresolved_live_file(&link, &RelinkTarget::File(&target), name, replaced)?;
            }
            // The live file is this account's when its login is the target's,
            // which is the daemon's and the TUI's boot reconcile: keep what
            // Claude Code saved beside the login (a `/design-login`) in the
            // account's own store, the static-token sidecar included, before
            // the relink below replaces the file.
            if preserve && !live_unreadable {
                sync_live_extra_for_relink(&link, &target, replaced);
            }
            // Preserve the live MCP-server logins onto the incoming profile
            // before the swap, so switching accounts keeps them intact.
            if !live_unreadable {
                carry_live_extra_best_effort(&link, &target, name, preserve);
            }
        }

        // macOS: make the switch real, since Claude Code reads the Keychain.
        // `Leave` because this is the GUARDED relink: it is also what a rename,
        // a first-ever capture, and the daemon's and TUI's boot reconcile call,
        // none of which is changing accounts. Before the link, never after: see
        // [`keychain_mirror_source`].
        #[cfg(target_os = "macos")]
        if crate::keychain::enabled()
            && keychain_mirror_source(
                &target,
                linkable,
                AbsentSource::Leave,
                preserve,
                None,
                replaced,
            )? == ItemWrite::Refused
        {
            return Err(bare_item_changed_refusal(bare_item_writer()));
        }
        if linkable {
            keep_repoint_visible(&link, &target, name)?;
            publish_credential_link(&link, &target)?;
        } else if link.symlink_metadata().is_ok() {
            std::fs::remove_file(&link).context(LINK_REMOVE_FAILED)?;
        }

        Ok(())
    })
}

pub(crate) fn clear_claude_credentials() -> Result<()> {
    with_state_lock(|_held| {
        let link = claude_credentials_path()?;
        // macOS: also sign the Keychain out so Claude Code can't spend the
        // account (parity with removing the credential file). The login the
        // item held goes, unless no store has saved it (a chain CC rotated
        // after our last capture): then the item is left whole, since the
        // sign-out would strand it, and the sign-out fails before the file
        // goes. What survives a sign-out is the MCP-server logins, which
        // belong to no account and would otherwise be collateral of every
        // wrap-off, and with `preserve_non_login_keys` on a design login as
        // well; an item left holding nothing else is deleted.
        #[cfg(target_os = "macos")]
        if crate::keychain::enabled() {
            let preserve = preserve_non_login_keys();
            let refused = std::cell::Cell::new(false);
            let may_replace = |item: &serde_json::Value| {
                let may = bare_item_may_be_replaced(item, None);
                refused.set(!may);
                may
            };
            crate::keychain::keychain_sign_out(preserve, may_replace, |item| {
                preserve && sync_item_into_its_store(item, None)
            })?;
            if refused.get() {
                return Err(bare_item_changed_refusal(BareItemWriter::SignOut));
            }
        }
        if link.symlink_metadata().is_ok() {
            std::fs::remove_file(&link).context("failed to remove .credentials.json")?;
        }
        Ok(())
    })
}

pub(crate) struct ClaudeEndpoint {
    pub(crate) base_url: Option<String>,
    pub(crate) api_key: Option<String>,
}

pub(crate) fn read_claude_endpoint_config() -> Result<ClaudeEndpoint> {
    let path = claude_settings_path()?;
    if !path.exists() {
        return Ok(ClaudeEndpoint {
            base_url: None,
            api_key: None,
        });
    }
    let settings: serde_json::Value = read_json_file(&path)?;
    // An api-key profile now surfaces its key via the top-level `apiKeyHelper`
    // (the env-var path is gone except as a stale residual from an un-migrated
    // settings.json). Derive the value from the helper's profile name, which
    // pins the key in `config.toml` (the source of truth). A helper string
    // whose last token fails `validate_profile_name`'s charset yields None —
    // the function never panics on a hand-edited or corrupted helper.
    let api_key = settings["env"]["ANTHROPIC_AUTH_TOKEN"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            settings
                .get("apiKeyHelper")
                .and_then(|v| v.as_str())
                .and_then(profile_name_from_helper)
                .and_then(|name| {
                    crate::profile::read_api_key(&ProfileName::from(name))
                        .ok()
                        .flatten()
                })
        });
    Ok(ClaudeEndpoint {
        base_url: settings["env"]["ANTHROPIC_BASE_URL"]
            .as_str()
            .map(str::to_owned),
        api_key,
    })
}

/// Extract the profile name from a `apiKeyHelper` command string of the form
/// `<exe> __api-key <profile>` (each token shell-quoted). The exe may itself
/// be shell-quoted with internal spaces (`'/home/uwu clxdy/bin/clauth'`), so
/// `split_whitespace` can yield more than three tokens — the parser locates
/// the literal `__api-key` subcommand token and takes the NEXT token as the
/// profile name, requiring it to be the LAST token (no trailing flags) and
/// to pass the charset `validate_profile_name` allows (`[A-Za-z0-9_.@+-]+`,
/// no leading dot; that gate further refuses a leading `-` and a clauth
/// subcommand name, so every name clauth writes clears this check). A foreign
/// helper that happens to contain `__api-key` followed by a profile-shaped
/// token still parses — acceptable because clauth only writes this string
/// itself, and the subcommand name is unusual enough not to collide in
/// practice. A hand-edited or corrupted helper that fails any of
/// the above yields `None` rather than risk a phantom profile lookup that
/// returns the wrong account's key into [`capture_snapshot`].
fn profile_name_from_helper(helper: &str) -> Option<String> {
    let mut tokens = helper.split_whitespace();
    while let Some(tok) = tokens.next() {
        if tok != API_KEY_HELPER_SUBCMD {
            continue;
        }
        // The token immediately after `__api-key` is the profile name; a
        // following token means the shape is `<exe> __api-key <profile>
        // <extra>` (a future flag, a typo), which is not ours.
        let name = tokens.next()?;
        if tokens.next().is_some() {
            return None;
        }
        let valid = !name.is_empty()
            && !name.starts_with('.')
            && name.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'+' | b'-')
            });
        return valid.then(|| name.to_string());
    }
    None
}

/// The Setup-tab field that owns a clauth-managed env key, phrased for the
/// collision prompt (`'X' is already set by …`). These are the keys clauth
/// derives from a profile's endpoint, model-tier and effort fields; a custom
/// env entry equal to one of them would override the field's value in
/// `settings.json`, unless it is an `ANTHROPIC_AUTH_TOKEN` entry a proxy
/// account's slot key leaves out ([`session_env`]). `None` when the key is not
/// clauth-managed.
pub(crate) fn managed_env_key_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "ANTHROPIC_BASE_URL" => "the base url field",
        "ANTHROPIC_AUTH_TOKEN" => "the api key field",
        "ANTHROPIC_DEFAULT_OPUS_MODEL" => "the opus model field",
        "ANTHROPIC_DEFAULT_SONNET_MODEL" => "the sonnet model field",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL" => "the haiku model field",
        "ANTHROPIC_DEFAULT_FABLE_MODEL" => "the fable model field",
        "CLAUDE_CODE_SUBAGENT_MODEL" => "the subagent model field",
        "CLAUDE_CODE_EFFORT_LEVEL" => "the effort field",
        _ => return None,
    })
}

/// Keys present in the live `~/.claude/settings.json` `env` object. Empty when
/// the file is absent or carries no `env` block. Used to detect a custom env key
/// that already exists in the inherited base settings.
pub(crate) fn claude_settings_env_keys() -> Result<Vec<String>> {
    let path = claude_settings_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let settings: serde_json::Value = read_json_file(&path)?;
    Ok(settings["env"]
        .as_object()
        .map(|env| env.keys().cloned().collect())
        .unwrap_or_default())
}

/// The runtime overlay's model sources, split by SLOT rather than flattened:
/// the top-level `model` and `env.ANTHROPIC_MODEL` are headline candidates a
/// `--model` flag or an explicit `model` argument replaces, while the
/// `fallbackModel` entries are the overlay's tier of the demand's one fallback
/// chain (a higher settings source's list replaces them: an absent key reads
/// `None`, an empty or non-array value reads `Some(vec![])`, i.e. no fallback),
/// and `env.CLAUDE_CODE_SUBAGENT_MODEL` joins the demand whatever the headline;
/// the top-level `advisorModel` names the server-side advisor's model, which
/// joins the fallback side too, unless `env.CLAUDE_CODE_DISABLE_ADVISOR_TOOL`
/// turns the advisor off; the top-level `agent` names the session's agent, the
/// settings-tier leg of the agent chain. The four `ANTHROPIC_DEFAULT_*_MODEL`
/// keys carry the `[models]` alias remap, read here so the remap resolves what
/// the child actually sees. Read off the SAME overlay
/// `build_claude_settings_json` writes, so the two cannot drift on the builder
/// or base choice.
#[derive(Debug, Default)]
pub(crate) struct RuntimeModelSources {
    pub(crate) model: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) fallbacks: Option<Vec<String>>,
    /// The top-level `advisorModel`, trimmed; a blank value reads `None`.
    pub(crate) advisor: Option<String>,
    pub(crate) env_anthropic: Option<String>,
    pub(crate) env_subagent: Option<String>,
    pub(crate) env_disable_advisor: Option<String>,
    pub(crate) env_opus: Option<String>,
    pub(crate) env_sonnet: Option<String>,
    pub(crate) env_haiku: Option<String>,
    pub(crate) env_fable: Option<String>,
}

impl RuntimeModelSources {
    /// The `env` value this source set carries for `key`, across the model env
    /// keys the demand resolver reads. `None` for a key the struct does not
    /// hold, so a caller folding several sources fills each key from the first
    /// source that set it.
    pub(crate) fn env_value(&self, key: &str) -> Option<String> {
        match key {
            "ANTHROPIC_MODEL" => self.env_anthropic.clone(),
            "CLAUDE_CODE_SUBAGENT_MODEL" => self.env_subagent.clone(),
            "CLAUDE_CODE_DISABLE_ADVISOR_TOOL" => self.env_disable_advisor.clone(),
            "ANTHROPIC_DEFAULT_OPUS_MODEL" => self.env_opus.clone(),
            "ANTHROPIC_DEFAULT_SONNET_MODEL" => self.env_sonnet.clone(),
            "ANTHROPIC_DEFAULT_HAIKU_MODEL" => self.env_haiku.clone(),
            "ANTHROPIC_DEFAULT_FABLE_MODEL" => self.env_fable.clone(),
            _ => None,
        }
    }
}

/// The model slots a settings object carries, read off the keys Claude Code
/// itself reads: top-level `model`, `agent`, `fallbackModel`, `advisorModel`,
/// and the model `env` keys plus the advisor kill switch. Shared by the overlay
/// reader, the project settings tiers and the `--settings` passthrough tier, so
/// the three fold the same keys.
pub(crate) fn model_sources_from_json(settings: &serde_json::Value) -> RuntimeModelSources {
    let env = |key: &str| settings["env"][key].as_str().map(str::to_owned);
    RuntimeModelSources {
        model: settings["model"].as_str().map(str::to_owned),
        agent: settings["agent"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        fallbacks: settings.get("fallbackModel").map(|fb| {
            fb.as_array()
                .map(|fb| {
                    fb.iter()
                        .filter_map(|v| v.as_str())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        }),
        advisor: settings["advisorModel"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        env_anthropic: env("ANTHROPIC_MODEL"),
        env_subagent: env("CLAUDE_CODE_SUBAGENT_MODEL"),
        env_disable_advisor: env("CLAUDE_CODE_DISABLE_ADVISOR_TOOL"),
        env_opus: env("ANTHROPIC_DEFAULT_OPUS_MODEL"),
        env_sonnet: env("ANTHROPIC_DEFAULT_SONNET_MODEL"),
        env_haiku: env("ANTHROPIC_DEFAULT_HAIKU_MODEL"),
        env_fable: env("ANTHROPIC_DEFAULT_FABLE_MODEL"),
    }
}

/// The split-source form of the runtime overlay's model slots — same build,
/// same overlay, structured so a caller judging the headline alone does not
/// have to pick it out of a flattened list.
///
/// A build that refuses, such as over a torn `~/.clauth/base-env.json` that
/// decides a model key, yields an isolated build of the member instead: its
/// own `[env]` and `[models]` rows alone, none of the base's values. The
/// refusal still gatekeeps the launch: the launch's own build over the same
/// base propagates it ([`build_runtime_settings_json`]).
pub(crate) fn runtime_model_sources(
    base: Option<&Path>,
    profile: &Profile,
    stale_env_keys: &[String],
) -> RuntimeModelSources {
    // One line per process: a demand walk builds this per chain member, every
    // scheduler tick, and the cause (a torn record or settings file) holds
    // until the user repairs it.
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let empty = RuntimeModelSources::default();
    let json = match build_claude_settings_json(base, profile, stale_env_keys) {
        Ok(json) => json,
        Err(e) => {
            if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                logline!("clauth: {e:#}");
            }
            // The demand keeps what an isolated build of the member gives,
            // none of the base's values. A fallback that fails too keeps the
            // empty overlay, with no second line.
            let Ok(json) = build_claude_settings_json(None, profile, stale_env_keys) else {
                return empty;
            };
            json
        }
    };
    let Ok(settings) = serde_json::from_str::<serde_json::Value>(&json) else {
        return empty;
    };
    model_sources_from_json(&settings)
}

/// Patch `settings.json` `env` with profile's endpoint keys and env map;
/// strip `prev_env_keys` the new profile doesn't carry to clear stale entries.
/// A key the profile starts covering keeps the user's own value in
/// `~/.clauth/base-env.json`, and a key it stops covering gets it back.
pub(crate) fn apply_profile_to_claude_settings(
    profile: &Profile,
    prev_env_keys: &[String],
) -> Result<()> {
    with_state_lock(|_held| apply_profile_to_claude_settings_inner(profile, prev_env_keys, &[]))
}

/// One account's `[env]` and `[models]`, the rows a build writes into the
/// live file.
#[derive(Clone, Copy)]
pub(crate) struct AccountRows<'a> {
    pub(crate) env: &'a BTreeMap<String, String>,
    pub(crate) models: &'a ModelSettings,
}

impl<'a> AccountRows<'a> {
    pub(crate) fn of(profile: &'a Profile) -> Self {
        Self {
            env: &profile.env,
            models: &profile.models,
        }
    }
}

/// [`apply_profile_to_claude_settings`] after an edit of the active profile's
/// `[env]` or `[models]`: `before` holds each copy of its rows from before the
/// edit. Disk already holds the edit, so only these copies still name the
/// values the live file may carry for a key the edit dropped or changed.
pub(crate) fn apply_edit_to_claude_settings(
    profile: &Profile,
    before: &[AccountRows<'_>],
) -> Result<()> {
    let prev_env_keys: Vec<String> = before
        .iter()
        .flat_map(|rows| rows.env.keys().cloned())
        .collect();
    with_state_lock(|_held| apply_profile_to_claude_settings_inner(profile, &prev_env_keys, before))
}

/// Keep the record's account in step with the marker a save moves, from
/// `replaced` (the marker disk held) to `active`;
/// [`crate::profile::save_app_state`] calls it, under the same hold, for a
/// state whose marker [`AppState::set_active`] moved, and `roster` is the
/// state it saves. A marker move by this clauth then never reads as an older
/// clauth's.
///
/// While the record has not judged the model keys (none yet, or no
/// `models`), the live file's model values are still the ones written for
/// `replaced`, whatever the marker names next: the record keeps that account
/// and opens the migration (`migrating`), so the next live apply judges them
/// against it ([`OutgoingModels`]) and closes it. A record already open keeps
/// the account it names. A rename keeps the account, so the record follows
/// the new name; with no live file there is nothing to judge, and the record
/// stays as it is.
///
/// Only while the record agrees with `replaced`: a record naming another
/// account is the evidence that an older clauth moved the marker, which only
/// a live apply may consume, by judging the live file and then recording the
/// marker it saw. A torn record stays as it is, for the next apply that needs
/// it to refuse.
///
/// The record's `marker` follows every move it agrees with, the open
/// migration's included, so a live apply finding it apart from the disk
/// marker knows a move none of these saves saw. One that disagrees is that
/// evidence: an open migration can no longer name the account the live file
/// was written for, so it judges against every account from here on, as an
/// apply after such a move would, and the record keeps a marker the disk does
/// not hold — the one this save replaced when it lands back on the record's
/// own — so neither that move back nor a save past it hides the foreign one.
pub(crate) fn note_active_marker(
    active: Option<&ProfileName>,
    replaced: Option<&ProfileName>,
    roster: &[ProfileName],
    _held: &StateLockHeld,
) -> Result<()> {
    if active == replaced {
        return Ok(());
    }
    let Ok(found) = read_saved_base_env() else {
        return Ok(());
    };
    let renamed = replaced.is_some_and(|name| !roster.contains(name));
    let keeps_replaced = || -> Result<bool> { Ok(!renamed && claude_settings_path()?.exists()) };
    let Some(mut saved) = found else {
        if !keeps_replaced()? {
            return Ok(());
        }
        return write_saved_base_env(&SavedBaseEnv {
            active: replaced.cloned(),
            migrating: true,
            models: None,
            marker: Some(LeftMarker(active.cloned())),
            ..SavedBaseEnv::default()
        });
    };
    match &saved.marker {
        Some(LeftMarker(left)) if left.as_ref() != replaced => {
            // A marker the record does not name: a move no save it saw made.
            // It stays visible: a save landing on the record's own marker
            // keeps the one this save replaced, and a save landing elsewhere
            // leaves the record's marker off the disk's. An open migration
            // can no longer name the account the live file was written for,
            // whichever way the save lands.
            if saved.migrating {
                saved.active = None;
            } else if active != left.as_ref() {
                return Ok(());
            }
            if active == left.as_ref() {
                saved.marker = Some(LeftMarker(replaced.cloned()));
            }
            return write_saved_base_env(&saved);
        }
        left => {
            let keeps_marker = left.is_some();
            if saved.active.as_ref() != replaced || (saved.migrating && !renamed) {
                if !keeps_marker {
                    return Ok(());
                }
            } else if saved.models.is_none() && !saved.migrating && keeps_replaced()? {
                saved.migrating = true;
            } else {
                saved.active = active.cloned();
            }
        }
    }
    saved.marker = Some(LeftMarker(active.cloned()));
    write_saved_base_env(&saved)
}

/// Follow a rename of the account the record names: a marker save sees only a
/// rename of the account it names, so one the marker does not name leaves the
/// record on a name no longer on the roster, which names no account for the
/// next apply ([`OutgoingModels`]). `rename_profile` calls it before the save
/// that lands the new name. A torn record stays as it is.
pub(crate) fn note_renamed_account(
    old: &ProfileName,
    new: &ProfileName,
    _held: &StateLockHeld,
) -> Result<()> {
    let Ok(Some(mut saved)) = read_saved_base_env() else {
        return Ok(());
    };
    if saved.active.as_ref() == Some(old) {
        saved.active = Some(new.clone());
        write_saved_base_env(&saved)?;
    }
    Ok(())
}

/// The active marker as `profiles.toml` holds it now.
fn active_marker() -> Result<Option<ProfileName>> {
    Ok(crate::profile::load_app_state()?
        .active_profile
        .as_ref()
        .cloned())
}

fn apply_profile_to_claude_settings_inner(
    profile: &Profile,
    prev_env_keys: &[String],
    before: &[AccountRows<'_>],
) -> Result<()> {
    let path = claude_settings_path()?;
    let Some(build) = live_settings_build(&path, profile, prev_env_keys, before)? else {
        // No live file: nothing an earlier clauth wrote can sit in it, so only
        // the stamp lands, naming the marker this apply saw.
        if !saved_base_env_path()?.exists() {
            let seen = active_marker()?;
            let stamp = SavedBaseEnv {
                marker: Some(LeftMarker(seen.clone())),
                active: seen,
                ..SavedBaseEnv::default()
            };
            write_saved_base_env(&stamp)?;
        }
        return Ok(());
    };
    land_live_settings(&path, Some(build.content), &build.record)
}

/// [`apply_profile_to_claude_settings_inner`]'s build, `None` where the apply
/// lands no build at all: a profile with nothing to write over no live file,
/// which only stamps the record.
fn live_settings_build(
    path: &Path,
    profile: &Profile,
    prev_env_keys: &[String],
    before: &[AccountRows<'_>],
) -> Result<Option<SettingsBuild>> {
    let has_anything = profile.base_url.is_some()
        || profile.api_key.is_some()
        || !profile.env.is_empty()
        || !profile.models.is_empty()
        || profile.effort.is_some()
        || !profile.model_effort.is_empty()
        || profile
            .model_picker
            .as_ref()
            .is_some_and(|p| p.live_options().next().is_some())
        || !prev_env_keys.is_empty();
    if !has_anything && !path.exists() {
        return Ok(None);
    }
    build_settings(Some(path), profile, prev_env_keys, Some(before)).map(Some)
}

/// Refuse what [`apply_profile_to_claude_settings`] would refuse before it
/// writes anything: the same live build, its record read included, and none
/// where that apply would land no build. A caller that must settle the live
/// apply's refusals before an irreversible step runs this first; a failed
/// write is not decided here, save one a link makes likely: its target's
/// directory (a read-only store, say) takes no temp file.
pub(crate) fn refuse_live_apply_build(profile: &Profile, prev_env_keys: &[String]) -> Result<()> {
    let path = claude_settings_path()?;
    let target = live_settings_target(&path)?;
    if target != path {
        crate::profile::refuse_unwritable(&target).context(LIVE_SETTINGS_WRITE_FAILED)?;
    }
    drop(live_settings_build(&path, profile, prev_env_keys, &[])?);
    Ok(())
}

/// Point the live `settings.json`'s `apiKeyHelper` at `new` once a rename of
/// the active account `old` has landed, and nothing else: an account's name
/// reaches the live file only there, and the account itself does not change.
/// A full [`apply_profile_to_claude_settings`] would also write its `[models]`
/// and `[env]` rows over what the user changed since the switch.
pub(crate) fn rename_live_api_key_helper(
    old: &ProfileName,
    new: &ProfileName,
    roster: &[ProfileName],
    _held: &StateLockHeld,
) -> Result<()> {
    let path = claude_settings_path()?;
    match live_settings_for_rename(&path, new, old, new, roster)? {
        Some(content) => write_live_settings(&live_settings_target(&path)?, content),
        None => Ok(()),
    }
}

/// Refuse what [`rename_live_api_key_helper`] would refuse before it writes,
/// from reads alone, so a rename decides it before its first move. `stored`
/// is the name the account's directory still sits under.
pub(crate) fn refuse_live_helper_rename(
    stored: &ProfileName,
    old: &ProfileName,
    new: &ProfileName,
    roster: &[ProfileName],
) -> Result<()> {
    let path = claude_settings_path()?;
    if live_settings_for_rename(&path, stored, old, new, roster)?.is_some() {
        crate::profile::refuse_unwritable(&live_settings_target(&path)?)
            .context(LIVE_SETTINGS_WRITE_FAILED)?;
    }
    Ok(())
}

/// The live settings with the `apiKeyHelper` clauth wrote for `old` naming
/// `new`, or `None` when the file needs no change. A clauth helper naming an
/// account off `roster` counts too: it is what an earlier rename left behind.
/// One naming another account on it, compared the way a name resolves, in any
/// letter case, or a helper of the user's, stays. The answer is the same
/// whether `roster` holds `old` or already `new`.
///
/// An unreadable file is an error only for an account with a usable api key,
/// whose helper it holds; for any other the rename has nothing to change in it.
fn live_settings_for_rename(
    path: &Path,
    stored: &ProfileName,
    old: &ProfileName,
    new: &ProfileName,
    roster: &[ProfileName],
) -> Result<Option<String>> {
    if !path.exists() {
        return Ok(None);
    }
    let mut settings: serde_json::Value = match read_json_file(path) {
        Ok(settings) => settings,
        Err(e) => {
            let holds_helper =
                crate::profile::read_profile(stored).is_ok_and(|p| has_usable_api_key(&p));
            return if holds_helper { Err(e) } else { Ok(None) };
        }
    };
    let Some(helper) = settings
        .get_mut("apiKeyHelper")
        .filter(|helper| helper.is_string())
    else {
        return Ok(None);
    };
    let names_the_account = helper
        .as_str()
        .and_then(account_in_clauth_helper)
        .is_some_and(|name| {
            name != *new
                && !roster
                    .iter()
                    .filter(|other| *other != old && *other != new)
                    .any(|other| other.eq_ignore_ascii_case(&name))
        });
    if !names_the_account {
        return Ok(None);
    }
    let exe = env::current_exe().context("resolving current_exe for apiKeyHelper")?;
    *helper = build_api_key_helper_command(&exe, new).into();
    serde_json::to_string_pretty(&settings)
        .context("failed to serialize settings.json")
        .map(Some)
}

/// Switch-off's half of a switch away, run after the credentials and the active
/// marker are cleared: each custom key `prev_env_keys` (the
/// departing activation's) or the record names goes back to the user's saved
/// value, or leaves when the user had none, and a listed key a profile field
/// sets leaves, exactly as a switch onto an account without them would. A
/// `modelPicker` the departing account wrote over one of the user's goes back
/// to the user's; one that replaced none stays as the account wrote it
/// ([`release_top_level`]). A picker the user has since edited or deleted
/// stays as the user made it, and its entry retires. A model key the account
/// wrote over one of the user's values (a `[models]` row, or a model key its
/// `[env]` carries) goes back to the user's the same way, and also when the
/// key is gone after a marker move no save saw ([`release_model_keys`]). The
/// other keys its profile fields wrote
/// (endpoint, a model key that replaced none, `apiKeyHelper`) stay as it
/// wrote them, and so do their record entries; the record names each model
/// value clauth wrote, so the next apply removes those and keeps the rest. A
/// carrier holding a covered model level is also cleared.
///
/// Errors when `settings.json` or the record cannot be read or written,
/// leaving the live file as it was. The caller treats that as a failed
/// put-back, never as a reason to keep the account active: the covers stay
/// live and the next apply that lands settles them. The marker is already
/// cleared, so the record's `active` lands as none, the marker the switch-off
/// leaves.
pub(crate) fn release_saved_base_env(
    prev_env_keys: &[String],
    _held: &StateLockHeld,
) -> Result<()> {
    let path = claude_settings_path()?;
    let mut settings: serde_json::Value = if path.exists() {
        read_json_file(&path)?
    } else {
        serde_json::json!({})
    };
    let mut env = match settings.get("env") {
        Some(env) => env
            .as_object()
            .context("settings.json `env` is not an object")?
            .clone(),
        None => serde_json::Map::new(),
    };
    let unchanged_env = env.clone();
    let unchanged = settings.clone();
    let prev_env_keys: Vec<String> = prev_env_keys
        .iter()
        .filter(|key| !is_model_env_key(key))
        .cloned()
        .collect();
    let mut record = settle_custom_env(
        &mut env,
        &BTreeMap::new(),
        &prev_env_keys,
        Some(&[]),
        settings.get("modelSettings").is_some()
            || RECORDED_TOP_LEVEL
                .iter()
                .any(|key| settings.get(key).is_some())
            || MODEL_KEYS
                .iter()
                .any(|&(key, in_env)| held_model_value(&settings, key, in_env).is_some()),
    )?;
    let released_models = release_model_keys(&settings, &mut record)?;
    for (key, in_env) in MODEL_KEYS {
        if in_env {
            put_back_model_key(&mut env, key, &released_models);
        }
    }
    // The per-model cover can also be live through the selected model's env
    // carrier. Release the carrier when it still holds a covered level.
    if env.get("CLAUDE_CODE_EFFORT_LEVEL").is_some_and(|value| {
        record
            .captured
            .model_effort
            .values()
            .any(|entry| entry.wrote_live(value))
    }) {
        env.insert("CLAUDE_CODE_EFFORT_LEVEL".into(), "".into());
    }
    let obj = settings
        .as_object_mut()
        .context("settings.json is not an object")?;
    if env != unchanged_env {
        obj.insert("env".into(), env.into());
    }
    release_top_level(obj, &mut record)?;
    for (key, in_env) in MODEL_KEYS {
        if !in_env {
            put_back_model_key(obj, key, &released_models);
        }
    }
    // A switch-off pins no model: every level a switch covered goes back.
    apply_live_model_effort(obj, &BTreeMap::new(), &mut record, &path)?;
    let content = if settings == unchanged {
        None
    } else {
        Some(serde_json::to_string_pretty(&settings).context("failed to serialize settings.json")?)
    };
    land_live_settings(&path, content, &record)
}

/// Write a live build and its record. The stamp and every new or changed
/// entry land before the live write (the migration's pre-write keeps it
/// open); retirements, the active marker the apply judged and the closed
/// migration land after it. A crash between the two leaves an entry naming
/// the incoming account's value over a live file that still holds the
/// outgoing account's own, which the next apply reads as clauth's and so
/// keeps the entry's `base`. An entry written after the live write would
/// leave a live value its entry does not name, which reads as the user's and
/// keeps the account's value as theirs. The marker written before it would
/// end an older clauth's evidence over a live file this apply never wrote.
///
/// The write goes through a link the user keeps at `path` (a dotfiles repo, say)
/// and leaves the link in place. The target resolves before the record moves,
/// so a refused link changes nothing.
fn land_live_settings(path: &Path, content: Option<String>, record: &RecordPlan) -> Result<()> {
    let target = live_settings_target(path)?;
    let saves_first = match &record.found {
        Found::Absent => true,
        Found::Read(saved) => record.captured != *saved,
        Found::Unread => false,
    };
    if saves_first {
        write_saved_base_env(&record.captured)?;
    }
    if let Some(content) = content {
        write_live_settings(&target, content)?;
    }
    if !matches!(record.found, Found::Unread)
        && record.landed != record.captured
        && let Err(e) = write_landed_base_env(&record.landed)
    {
        // Best-effort: the live write already landed.
        logline!("clauth: {e:#}");
    }
    Ok(())
}

/// The file a live settings write renames onto: `path`, or the file a link the
/// user keeps there resolves to.
fn live_settings_target(path: &Path) -> Result<PathBuf> {
    crate::canonical::rename_target(path)
        .with_context(|| format!("failed to resolve {}", path.display()))
}

/// Write `content` onto `path`, a [`live_settings_target`].
fn write_live_settings(path: &Path, content: String) -> Result<()> {
    #[cfg(test)]
    if FAIL_LIVE_SETTINGS_WRITE.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(anyhow::anyhow!(
            "failed to write settings.json: Permission denied (os error 13)"
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(path, content).context(LIVE_SETTINGS_WRITE_FAILED)
}

const LIVE_SETTINGS_WRITE_FAILED: &str = "failed to write settings.json";

/// What clauth knows about one key it writes into `~/.claude/settings.json`: a
/// custom env key a profile's `[env]` covers, or a recorded top-level key
/// ([`recorded_top_level`]). `base` is the user's own value from before the
/// first cover (`None` when the key was absent), and `wrote` the
/// [`wrote_digest`] of the JSON value clauth last wrote there, compared for
/// equality only, so a covering account's value (which can be a secret) never
/// lands here. A live value other than `wrote` is the user's (or Claude
/// Code's), whatever the record says.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BaseEnvEntry {
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) base: Option<serde_json::Value>,
    wrote: String,
    /// The digest clauth's value in the live file still has while a pre-write
    /// has already moved `wrote` on (a takeover, or an edit of the covering
    /// account's own value): the live write that lands the new value, or its
    /// failure, must not turn the old value into the user's. Dropped by the
    /// update after a landed live write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
}

impl BaseEnvEntry {
    pub(crate) fn capture(
        base: Option<serde_json::Value>,
        value: &serde_json::Value,
        owned_live: Option<&serde_json::Value>,
    ) -> (Self, Self) {
        let wrote = wrote_digest(value);
        let pending = owned_live
            .map(wrote_digest)
            .filter(|digest| *digest != wrote);
        let landed = Self {
            base,
            wrote,
            pending: None,
        };
        let captured = Self {
            pending,
            ..landed.clone()
        };
        (captured, landed)
    }

    /// Whether `live` is a value clauth wrote under this entry.
    pub(crate) fn wrote_live(&self, live: &serde_json::Value) -> bool {
        let digest = wrote_digest(live);
        digest == self.wrote || self.pending.as_ref() == Some(&digest)
    }
}

/// The SHA-256 hex digest of `value` with every object's keys sorted, so a
/// writer that reorders the keys of a value clauth wrote leaves it clauth's
/// (`serde_json` keeps file order here). A string's digest is that of its
/// JSON form, as every record written before the sort holds.
fn wrote_digest(value: &serde_json::Value) -> String {
    let mut canonical = value.clone();
    canonical.sort_all_objects();
    hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
}

/// A present field, a JSON `null` included, is `Some`; only a missing one
/// reads as `None`. A `base` of `null` is the user's value, and a `marker` of
/// `null` names no active account.
fn present_value<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Every [`BaseEnvEntry`], keyed by env key (`keys`), by top-level key
/// (`top`, absent while empty, so a record with none keeps the shape it had
/// before top-level entries existed) or by model (`model_effort`), under a
/// version stamp. Lives in
/// `~/.clauth/base-env.json` (0o600, read and written under the state flock)
/// and is never deleted once written: the stamp says every cover since was
/// landed by a clauth that records it. `active` is the account the last live
/// apply left active (absent: none), kept in step with the marker
/// ([`note_active_marker`]): an active marker that differs from it is read as
/// a clauth that predates the record (a daemon or TUI left running across an
/// update) having switched since, and only then are the env values judged
/// against the accounts' own (the model keys also follow `marker`, below).
/// While `migrating` is set it is instead the account the live file was last
/// written for, which the migration judges the live file against, and
/// `marker` alone says whether the marker moved behind the record's back. The
/// values can be secrets, so neither type has `Debug` and nothing but the
/// settings builds below reads it.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedBaseEnv {
    v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<ProfileName>,
    /// The next live apply runs the migration instead of trusting the stamp:
    /// the migration's first live apply pre-wrote this record (its entries
    /// are the crash guard) and its live write has not landed yet, or a
    /// marker move left the model keys unjudged ([`note_active_marker`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    migrating: bool,
    keys: BTreeMap<String, BaseEnvEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    top: BTreeMap<String, BaseEnvEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    model_effort: BTreeMap<String, BaseEnvEntry>,
    /// What clauth last wrote under each model key ([`MODEL_KEYS`]) it set in
    /// the live file, and the user's own value it replaced there, keyed by
    /// settings key ([`ModelEntry`]). Absent (`None`) until the first
    /// live apply of a clauth that records them judges the model keys: until
    /// then a model key with no entry is judged against the account the live
    /// file was last written for ([`OutgoingModels`]). A fresh stamp holds an
    /// empty map, since no live file means no value clauth wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    models: Option<BTreeMap<String, ModelEntry>>,
    /// The active marker this record can vouch for: the one the last marker
    /// save or live apply that agreed with it left. A save finding the disk
    /// marker moved writes it only when its own marker is the one this record
    /// names, keeping the marker it replaced so the move stays visible; a save
    /// landing elsewhere leaves it as it is, so the foreign move stays visible
    /// too. A disk marker that differs from it is read as a move no such
    /// clauth saw (an older clauth, a hand edit of `profiles.toml`), so the
    /// model values are judged as [`Judge::Unseen`] ([`model_judgment`]).
    /// Absent (`None`) in a record written before the field, which then reads
    /// as it always did.
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    marker: Option<LeftMarker>,
}

/// An active marker a save recorded: the account it named, or none (`null` on
/// disk).
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct LeftMarker(Option<ProfileName>);

const SAVED_BASE_ENV_VERSION: u32 = 2;

impl Default for SavedBaseEnv {
    fn default() -> Self {
        Self {
            v: SAVED_BASE_ENV_VERSION,
            active: None,
            migrating: false,
            keys: BTreeMap::new(),
            top: BTreeMap::new(),
            model_effort: BTreeMap::new(),
            models: Some(BTreeMap::new()),
            marker: None,
        }
    }
}

/// What clauth last wrote under one model key of the live file: the SHA-256
/// hex digest of that JSON value (`wrote`), and, as for a [`BaseEnvEntry`],
/// the digest of the clauth value still live while a pre-write has moved
/// `wrote` on (`pending`) and the user's own value a row wrote over (`base`,
/// raw; `None` when there was none). A row writes over the key as it always
/// has; a live apply onto an account without the row puts `base` back, or
/// removes the key when there is none, only while the live value is one
/// clauth wrote, or the key is gone after a marker move no save saw
/// ([`model_owner`]); a session copy only removes it. Any other value (a
/// `/model` pick, a hand edit) is the user's and stays.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct ModelEntry {
    wrote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    base: Option<serde_json::Value>,
}

impl ModelEntry {
    fn wrote_live(&self, live: &serde_json::Value) -> bool {
        let digest = wrote_digest(live);
        digest == self.wrote || self.pending.as_ref() == Some(&digest)
    }
}

pub(crate) fn saved_base_env_path() -> Result<PathBuf> {
    Ok(crate::profile::clauth_dir()?.join("base-env.json"))
}

pub(crate) fn saved_profile_keys() -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    Ok(read_saved_base_env()?
        .map(|saved| {
            (
                saved.keys.into_keys().collect(),
                saved.model_effort.into_keys().collect(),
            )
        })
        .unwrap_or_default())
}

pub(crate) fn saved_model_effort() -> Result<BTreeMap<String, BaseEnvEntry>> {
    Ok(read_saved_base_env()?
        .map(|saved| saved.model_effort)
        .unwrap_or_default())
}

/// The saved values, or `None` before the first stamp. A record that does
/// not parse, or names another version, fails the caller instead of reading
/// as empty: an empty read would delete the user's values it holds.
fn read_saved_base_env() -> Result<Option<SavedBaseEnv>> {
    let path = saved_base_env_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let context = || {
        format!(
            "{} holds your own ~/.claude/settings.json values that clauth replaced (env values, model keys, per-model effort levels, the modelPicker); repair it (removing it gives those values up)",
            path.display()
        )
    };
    let saved: SavedBaseEnv = read_json_file(&path).with_context(context)?;
    if saved.v != SAVED_BASE_ENV_VERSION && !(saved.v == 1 && saved.model_effort.is_empty()) {
        return Err(crate::format::parse_error(path.display(), None)).with_context(context);
    }
    Ok(Some(saved))
}

fn write_saved_base_env(saved: &SavedBaseEnv) -> Result<()> {
    let path = saved_base_env_path()?;
    #[cfg(test)]
    if FAIL_BASE_ENV_SAVE.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(anyhow::anyhow!(
            "failed to write {}: Permission denied (os error 13)",
            path.display()
        ));
    }
    let bytes = serde_json::to_vec_pretty(saved).context("failed to serialize base env")?;
    atomic_write_600(&path, bytes).with_context(|| format!("failed to write {}", path.display()))
}

/// Test seam: [`write_saved_base_env`] fails the way a read-only `~/.clauth`
/// would while armed through [`FailBaseEnvSave`].
#[cfg(test)]
static FAIL_BASE_ENV_SAVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Test-only RAII: arm the [`write_saved_base_env`] failure for the guard's
/// lifetime, borrowing the home sandbox as
/// [`FailAppStateSave`](crate::profile::FailAppStateSave) does.
#[cfg(test)]
pub(crate) struct FailBaseEnvSave<'a>(std::marker::PhantomData<&'a crate::testutil::HomeSandbox>);

#[cfg(test)]
impl<'a> FailBaseEnvSave<'a> {
    pub(crate) fn new(_home: &'a crate::testutil::HomeSandbox) -> Self {
        FAIL_BASE_ENV_SAVE.store(true, std::sync::atomic::Ordering::Relaxed);
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for FailBaseEnvSave<'_> {
    fn drop(&mut self) {
        FAIL_BASE_ENV_SAVE.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Test seam: a settings apply's live `~/.claude/settings.json` write fails,
/// after its record pre-write, while armed through [`FailLiveSettingsWrite`].
#[cfg(test)]
static FAIL_LIVE_SETTINGS_WRITE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Test-only RAII: arm the live-write failure for the guard's lifetime,
/// borrowing the home sandbox as [`FailBaseEnvSave`] does.
#[cfg(test)]
pub(crate) struct FailLiveSettingsWrite<'a>(
    std::marker::PhantomData<&'a crate::testutil::HomeSandbox>,
);

#[cfg(test)]
impl<'a> FailLiveSettingsWrite<'a> {
    pub(crate) fn new(_home: &'a crate::testutil::HomeSandbox) -> Self {
        FAIL_LIVE_SETTINGS_WRITE.store(true, std::sync::atomic::Ordering::Relaxed);
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for FailLiveSettingsWrite<'_> {
    fn drop(&mut self) {
        FAIL_LIVE_SETTINGS_WRITE.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The record update after a live write.
fn write_landed_base_env(saved: &SavedBaseEnv) -> Result<()> {
    #[cfg(test)]
    if FAIL_BASE_ENV_LANDING.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(anyhow::anyhow!(
            "failed to write {}: Permission denied (os error 13)",
            saved_base_env_path()?.display()
        ));
    }
    write_saved_base_env(saved)
}

/// Test seam: [`write_landed_base_env`] alone fails while armed through
/// [`FailBaseEnvLanding`], as a crash right after the live write would leave
/// it unwritten.
#[cfg(test)]
static FAIL_BASE_ENV_LANDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Test-only RAII: arm the [`write_landed_base_env`] failure for the guard's
/// lifetime, borrowing the home sandbox as [`FailBaseEnvSave`] does.
#[cfg(test)]
pub(crate) struct FailBaseEnvLanding<'a>(
    std::marker::PhantomData<&'a crate::testutil::HomeSandbox>,
);

#[cfg(test)]
impl<'a> FailBaseEnvLanding<'a> {
    pub(crate) fn new(_home: &'a crate::testutil::HomeSandbox) -> Self {
        FAIL_BASE_ENV_LANDING.store(true, std::sync::atomic::Ordering::Relaxed);
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for FailBaseEnvLanding<'_> {
    fn drop(&mut self) {
        FAIL_BASE_ENV_LANDING.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
thread_local! {
    /// Test seam: [`build_settings`]' `apiKeyHelper` leg fails as a
    /// `current_exe` error would while armed through [`FailApiKeyHelperExe`].
    /// Thread-local like [`RUNTIME_SETTINGS_BUILDS`], so a sibling test
    /// building settings on another thread never sees the fault.
    static FAIL_API_KEY_HELPER_EXE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Test-only RAII: arm the `current_exe` failure for the guard's lifetime,
/// borrowing the home sandbox as [`FailBaseEnvSave`] does.
#[cfg(test)]
pub(crate) struct FailApiKeyHelperExe<'a>(
    std::marker::PhantomData<&'a crate::testutil::HomeSandbox>,
);

#[cfg(test)]
impl<'a> FailApiKeyHelperExe<'a> {
    pub(crate) fn new(_home: &'a crate::testutil::HomeSandbox) -> Self {
        FAIL_API_KEY_HELPER_EXE.with(|armed| armed.set(true));
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for FailApiKeyHelperExe<'_> {
    fn drop(&mut self) {
        FAIL_API_KEY_HELPER_EXE.with(|armed| armed.set(false));
    }
}

/// Whether a covered key's base value is saved and restored: every custom key
/// but the ones the build sets or clears from a profile field, whose live
/// value is never the user's to put back.
fn keeps_base_value(key: &str) -> bool {
    managed_env_key_label(key).is_none()
}

/// Whose a live env value is, decided by the key's record entry and, with no
/// entry, by whether the record is stamped.
enum LiveOwner<'a> {
    /// clauth wrote it: an uncover puts the user's value back, or removes the
    /// key when the user had none.
    Clauth(Option<&'a serde_json::Value>),
    /// The user's (or Claude Code's) own value: an uncover keeps it.
    User,
    /// The live file lacks the key, and no unseen switch away explains it
    /// ([`live_owner`]): the deletion is the user's, and it stands.
    Missing,
}

/// The values the accounts carry, which name clauth's own writes where the
/// record cannot: a cover landed before the stamp, and every write a clauth
/// that predates the record made since the last recorded apply. Read off disk
/// only when a decision needs it.
struct OutgoingValues<'a> {
    before: &'a [&'a BTreeMap<String, String>],
    /// The keys the caller lists as the outgoing activation's.
    listed: &'a [String],
    disk: Option<OutgoingDisk>,
    roster: Option<OutgoingDisk>,
}

/// Accounts' env maps as disk holds them, and the [`wrote_digest`] of each
/// recorded top-level value they write ([`recorded_top_level`]).
/// `unreadable`: some account no longer reads, so its values are unknown.
struct OutgoingDisk {
    envs: Vec<BTreeMap<String, String>>,
    tops: Vec<BTreeMap<&'static str, String>>,
    unreadable: bool,
}

impl OutgoingDisk {
    fn read(profiles: impl Iterator<Item = Result<Profile>>) -> Self {
        let mut disk = Self {
            envs: Vec::new(),
            tops: Vec::new(),
            unreadable: false,
        };
        for profile in profiles {
            match profile {
                Ok(profile) => {
                    disk.tops.push(
                        recorded_top_level(&profile)
                            .into_iter()
                            .filter_map(|(key, value)| Some((key, wrote_digest(&value?))))
                            .collect(),
                    );
                    disk.envs.push(profile.env);
                }
                Err(_) => disk.unreadable = true,
            }
        }
        disk
    }

    fn knows(&self, key: &str) -> bool {
        self.envs.iter().any(|env| env.contains_key(key))
    }
}

impl<'a> OutgoingValues<'a> {
    /// An edit's pre-edit maps are its whole outgoing account, and disk
    /// already holds the edit (the incoming value), so disk is never read
    /// then.
    fn new(before: &'a [&'a BTreeMap<String, String>], listed: &'a [String]) -> Self {
        let disk = (!before.is_empty()).then(|| OutgoingDisk {
            envs: Vec::new(),
            tops: Vec::new(),
            unreadable: false,
        });
        Self {
            before,
            listed,
            disk,
            roster: None,
        }
    }

    fn disk(&mut self) -> Result<&OutgoingDisk> {
        let disk = match self.disk.take() {
            Some(disk) => disk,
            None => {
                OutgoingDisk::read(outgoing_profiles_on_disk(&crate::profile::load_app_state()?))
            }
        };
        Ok(self.disk.insert(disk))
    }

    /// Every account on the roster, as disk holds it.
    fn roster(&mut self) -> Result<&OutgoingDisk> {
        let roster = match self.roster.take() {
            Some(roster) => roster,
            None => {
                let state = crate::profile::load_app_state()?;
                OutgoingDisk::read(state.profiles.iter().map(crate::profile::read_profile))
            }
        };
        Ok(self.roster.insert(roster))
    }

    /// Whether any account's own value under `key` (an edit's pre-edit maps,
    /// or any account on the roster) passes `matches`: an older clauth may
    /// have switched any number of times since the last recorded apply.
    fn any_account_value(&mut self, key: &str, matches: impl Fn(&str) -> bool) -> Result<bool> {
        let holds = |env: &BTreeMap<String, String>| env.get(key).is_some_and(|v| matches(v));
        if self.before.iter().any(|env| holds(env)) {
            return Ok(true);
        }
        Ok(self.roster()?.envs.iter().any(holds))
    }

    /// Whether any account on the roster writes `live` under the recorded
    /// top-level `key`, compared by [`wrote_digest`].
    fn any_account_top(&mut self, key: &str, live: &serde_json::Value) -> Result<bool> {
        let live = wrote_digest(live);
        Ok(self
            .roster()?
            .tops
            .iter()
            .any(|tops| tops.get(key) == Some(&live)))
    }

    /// Whether some outgoing account's own value under `key` is `live`.
    fn names(&mut self, key: &str, live: &serde_json::Value) -> Result<bool> {
        // clauth writes custom env values as strings only.
        let Some(live) = live.as_str() else {
            return Ok(false);
        };
        let names = |env: &BTreeMap<String, String>| env.get(key).is_some_and(|v| v == live);
        if self.before.iter().any(|env| names(env)) {
            return Ok(true);
        }
        Ok(self.disk()?.envs.iter().any(names))
    }

    /// Before the stamp only: whether a live value with no entry is clauth's.
    /// An account that names the key decides by its own value. A key the
    /// caller lists that no outgoing account names came off a wider strip list
    /// than the active marker now gives (taken with no account active, as a
    /// first activation's is), so every account on the roster is asked. Only
    /// when no readable account names it at all may an unreadable one have
    /// written it, and it is stripped; one torn profile never refuses a build.
    fn carry(&mut self, key: &str, live: &serde_json::Value) -> Result<bool> {
        let Some(text) = live.as_str() else {
            return Ok(false);
        };
        let known_before = self.before.iter().any(|env| env.contains_key(key));
        if known_before || self.disk()?.knows(key) {
            return self.names(key, live);
        }
        if !self.listed.iter().any(|listed| listed == key) {
            return Ok(false);
        }
        let roster = self.roster()?;
        if roster.knows(key) {
            return Ok(roster
                .envs
                .iter()
                .any(|env| env.get(key).is_some_and(|value| value == text)));
        }
        let roster_unreadable = roster.unreadable;
        Ok(roster_unreadable || self.disk()?.unreadable)
    }
}

/// The accounts an outgoing activation names on disk: the active one, or with
/// no active marker every account on the roster, since a switch-off by a
/// clauth that predates the record left the live file as the departed account
/// wrote it. An account that no longer reads yields its error.
pub(crate) fn outgoing_profiles_on_disk(
    state: &AppState,
) -> impl Iterator<Item = Result<Profile>> + '_ {
    profiles_written_for(state, state.active_profile.as_ref())
}

/// The accounts a live file written for `account` names: that one, or with
/// none every account on `state`'s roster. An account off the roster names
/// nothing; one that no longer reads yields its error.
fn profiles_written_for<'a>(
    state: &'a AppState,
    account: Option<&'a ProfileName>,
) -> impl Iterator<Item = Result<Profile>> + 'a {
    let names = match account {
        Some(account) => std::slice::from_ref(account),
        None => state.profiles.as_slice(),
    };
    names
        .iter()
        .filter(|name| state.profiles.contains(name))
        .map(crate::profile::read_profile)
}

/// How an apply judges the live values the record does not name.
#[derive(Clone, Copy, PartialEq)]
enum Judge {
    /// No stamp yet: the one-time migration judges entry-less covers by the
    /// outgoing accounts' values ([`OutgoingValues::carry`]).
    Migrating,
    /// The active marker is the account the last recorded apply left active:
    /// only a clauth that records its covers wrote since, so an entry-less
    /// value is the user's, a missing key is the user's deletion, and no live
    /// value is compared with any account's.
    Recorded,
    /// The marker differs, read as a clauth that predates the record (a daemon
    /// or TUI left running across an update) having switched since, any number
    /// of times: it moves the marker, deletes a covered key on its way out and
    /// writes the incoming account's value with no entry. A live value equal
    /// to any account's own is then clauth's, and a covered key it deleted
    /// gets `base` back.
    Unseen,
}

fn live_owner<'a>(
    entry: Option<&'a BaseEnvEntry>,
    judge: Judge,
    key: &str,
    live: Option<&serde_json::Value>,
    outgoing: &mut OutgoingValues<'_>,
) -> Result<LiveOwner<'a>> {
    let Some(live) = live else {
        return Ok(match entry {
            Some(entry) if judge == Judge::Unseen => LiveOwner::Clauth(entry.base.as_ref()),
            Some(_) | None => LiveOwner::Missing,
        });
    };
    let held_by_an_account = |outgoing: &mut OutgoingValues<'_>| {
        outgoing.any_account_value(key, |own| live.as_str() == Some(own))
    };
    Ok(match entry {
        Some(entry) if entry.wrote_live(live) => LiveOwner::Clauth(entry.base.as_ref()),
        Some(entry) if judge == Judge::Unseen && held_by_an_account(outgoing)? => {
            LiveOwner::Clauth(entry.base.as_ref())
        }
        Some(_) => LiveOwner::User,
        None if judge == Judge::Migrating && outgoing.carry(key, live)? => LiveOwner::Clauth(None),
        None if judge == Judge::Unseen && held_by_an_account(outgoing)? => LiveOwner::Clauth(None),
        None => LiveOwner::User,
    })
}

/// How a build found `~/.clauth/base-env.json`.
enum Found {
    /// Not yet stamped: a live apply judges entry-less covers by the outgoing
    /// accounts' values, once, then stamps it.
    Absent,
    Read(SavedBaseEnv),
    /// Not read (an isolated build), or torn while no decision needed it: a
    /// live apply leaves its bytes alone.
    Unread,
}

/// The record a live apply lands around its write: `captured` with each new
/// or re-based entry, `landed` with every change. `judge` is how the apply
/// judged the live values the record does not name. `marker_moved`: the
/// record's `marker` differs from the marker the build saw.
struct RecordPlan {
    found: Found,
    judge: Judge,
    marker_moved: bool,
    captured: SavedBaseEnv,
    landed: SavedBaseEnv,
}

/// A settings build and its record plan.
struct SettingsBuild {
    content: String,
    runtime_levels: BTreeMap<String, String>,
    record: RecordPlan,
}

fn apply_live_model_effort(
    settings: &mut serde_json::Map<String, serde_json::Value>,
    levels: &BTreeMap<String, String>,
    record: &mut RecordPlan,
    path: &Path,
) -> Result<()> {
    if levels.is_empty() && record.captured.model_effort.is_empty() {
        return Ok(());
    }
    crate::model_effort::apply_live(
        settings,
        levels,
        &mut record.captured.model_effort,
        &mut record.landed.model_effort,
    )
    .with_context(|| format!("fix or remove modelSettings in {}", path.display()))?;
    record.captured.v = SAVED_BASE_ENV_VERSION;
    record.landed.v = SAVED_BASE_ENV_VERSION;
    Ok(())
}

/// Settle the custom keys of `env` (a settings `env` object) for an account
/// whose `[env]` is `profile_env`. A key it lacks that `prev_env_keys` or the
/// record names goes back to the user's saved value, or leaves when the user
/// had none, where clauth wrote its live value; a value clauth did not write
/// stays. `live` is `Some` when `env` lands in `~/.claude/settings.json`
/// itself: each covered key's base value is then captured too, with `live`'s
/// maps (an edited profile's pre-edit env) counted as the outgoing account,
/// and the record keeps the active marker the apply saw. Live values are
/// judged per [`Judge`]: by the record alone while the active marker is the
/// recorded account.
/// A live apply reads the record whenever it exists, to stamp it; a sibling's
/// build only when `env` holds a key the account lacks, the only kind an
/// entry can change, or when `record_needed` says the caller makes a
/// decision on the same record. One that does not parse refuses the build
/// only when a covered key, a leaving key `prev_env_keys` lists and `env`
/// holds, or such a decision (`record_needed`: a model key the account leaves
/// unset that the file holds, [`settle_model_keys`], a model key it sets,
/// which its entry must name, a recorded top-level key, [`settle_top_level`],
/// or a per-model level, [`apply_live_model_effort`]) needs one.
fn settle_custom_env(
    env: &mut serde_json::Map<String, serde_json::Value>,
    profile_env: &BTreeMap<String, String>,
    prev_env_keys: &[String],
    live: Option<&[&BTreeMap<String, String>]>,
    record_needed: bool,
) -> Result<RecordPlan> {
    let covering: Vec<(&String, &String)> = match live {
        Some(_) => profile_env
            .iter()
            .filter(|(key, _)| keeps_base_value(key))
            .collect(),
        None => Vec::new(),
    };
    let leaving = |key: &str| !profile_env.contains_key(key) && keeps_base_value(key);
    let needed = record_needed
        || !covering.is_empty()
        || prev_env_keys
            .iter()
            .any(|key| leaving(key) && env.contains_key(key));
    let found = if live.is_some() || record_needed || env.keys().any(|key| leaving(key)) {
        match read_saved_base_env() {
            Ok(Some(saved)) => Found::Read(saved),
            Ok(None) => Found::Absent,
            Err(e) if needed => return Err(e),
            Err(_) => Found::Unread,
        }
    } else {
        Found::Unread
    };
    let saved = match &found {
        Found::Read(saved) => saved.clone(),
        Found::Absent | Found::Unread => SavedBaseEnv::default(),
    };
    // The marker this apply saw. The record keeps it: the marker's own saves
    // keep it from then on (`note_active_marker`), so a later apply finding a
    // different one reads it as an older clauth's move.
    let seen = match &found {
        Found::Absent | Found::Read(_) => Some(active_marker()?),
        Found::Unread => None,
    };
    let judge = match &found {
        Found::Absent => Judge::Migrating,
        Found::Unread => Judge::Recorded,
        Found::Read(saved) if saved.migrating => Judge::Migrating,
        Found::Read(saved) if Some(&saved.active) == seen.as_ref() => Judge::Recorded,
        Found::Read(_) => Judge::Unseen,
    };
    let marker_moved = matches!(
        &found,
        Found::Read(saved) if saved.marker.as_ref().is_some_and(|left| Some(&left.0) != seen.as_ref())
    );
    let mut outgoing = OutgoingValues::new(live.unwrap_or_default(), prev_env_keys);
    let mut captured = saved.clone();
    let mut landed = saved.clone();
    // Evidence a later judgment consumes (the open migration, the marker)
    // moves only with the update after a live write that landed: a live
    // write that fails leaves it as found, so the retry judges again instead
    // of trusting a file this apply never wrote. The entries' crash guard
    // stays in the pre-write.
    if live.is_some() {
        if judge == Judge::Migrating {
            captured.migrating = true;
        }
        // An open migration's `active` names the account the live file was
        // last written for: with no record yet, the marker this apply saw.
        if matches!(found, Found::Absent)
            && let Some(seen) = &seen
        {
            captured.active.clone_from(seen);
            captured.marker = Some(LeftMarker(seen.clone()));
        }
        landed.migrating = false;
        if let Some(seen) = seen {
            landed.marker = Some(LeftMarker(seen.clone()));
            landed.active = seen;
        }
    }

    for (key, value) in covering {
        let entry = saved.keys.get(key);
        let live_value = env.get(key);
        let owner = live_owner(entry, judge, key, live_value, &mut outgoing)?;
        let clauths = matches!(owner, LiveOwner::Clauth(_));
        let base = match owner {
            LiveOwner::Clauth(base) => base.cloned(),
            LiveOwner::User => live_value.cloned(),
            LiveOwner::Missing => None,
        };
        let (next, landed_entry) =
            BaseEnvEntry::capture(base, &value.as_str().into(), live_value.filter(|_| clauths));
        if entry != Some(&next) {
            captured.keys.insert(key.clone(), next);
        }
        landed.keys.insert(key.clone(), landed_entry);
    }

    let uncovering: BTreeSet<&String> = prev_env_keys
        .iter()
        .chain(saved.keys.keys())
        .filter(|key| leaving(key))
        .collect();
    for key in uncovering {
        match live_owner(saved.keys.get(key), judge, key, env.get(key), &mut outgoing)? {
            LiveOwner::Clauth(Some(base)) => {
                env.insert(key.clone(), base.clone());
            }
            LiveOwner::Clauth(None) => {
                env.remove(key);
            }
            LiveOwner::User | LiveOwner::Missing => {}
        }
        landed.keys.remove(key);
    }
    // The build sets or clears these from a profile field, so a live value is
    // never the user's: a leaving one goes.
    for key in prev_env_keys {
        if !profile_env.contains_key(key) && !keeps_base_value(key) {
            env.remove(key);
        }
    }
    Ok(RecordPlan {
        found,
        judge,
        marker_moved,
        captured,
        landed,
    })
}

/// The settings keys a `[models]` row writes, each with whether it lives in
/// the `env` block (`false`: top level).
const MODEL_KEYS: [(&str, bool); 7] = [
    ("model", false),
    ("advisorModel", false),
    ("ANTHROPIC_DEFAULT_OPUS_MODEL", true),
    ("ANTHROPIC_DEFAULT_SONNET_MODEL", true),
    ("ANTHROPIC_DEFAULT_HAIKU_MODEL", true),
    ("ANTHROPIC_DEFAULT_FABLE_MODEL", true),
    ("CLAUDE_CODE_SUBAGENT_MODEL", true),
];

fn is_model_env_key(key: &str) -> bool {
    MODEL_KEYS
        .iter()
        .any(|&(model_key, in_env)| in_env && model_key == key)
}

/// The value a build on an account with `rows` writes under model key `key`:
/// its `[env]` entry for an env key (the build's "profile env last" pass lets
/// it win), else its `[models]` row. `None`: the account leaves the key unset.
fn account_model_value<'a>(rows: AccountRows<'a>, key: &str, in_env: bool) -> Option<&'a str> {
    let models = rows.models;
    let row = match key {
        "model" => &models.default,
        "advisorModel" => &models.advisor,
        "ANTHROPIC_DEFAULT_OPUS_MODEL" => &models.opus,
        "ANTHROPIC_DEFAULT_SONNET_MODEL" => &models.sonnet,
        "ANTHROPIC_DEFAULT_HAIKU_MODEL" => &models.haiku,
        "ANTHROPIC_DEFAULT_FABLE_MODEL" => &models.fable,
        "CLAUDE_CODE_SUBAGENT_MODEL" => &models.subagent,
        _ => return None,
    };
    in_env
        .then(|| rows.env.get(key))
        .flatten()
        .or(row.as_ref())
        .map(String::as_str)
}

/// The value `settings` holds under model key `key`.
fn held_model_value<'a>(
    settings: &'a serde_json::Value,
    key: &str,
    in_env: bool,
) -> Option<&'a serde_json::Value> {
    if in_env {
        settings.get("env")?.get(key)
    } else {
        settings.get(key)
    }
}

/// The accounts' own model values, which name clauth's writes where the
/// record cannot ([`Judge`]). Read off disk only when a judgment needs them;
/// an account that no longer reads names nothing, so its value is kept.
struct OutgoingModels<'a> {
    /// An edit's pre-edit copies of the active account's rows.
    before: &'a [AccountRows<'a>],
    written_for: WrittenFor,
    outgoing: Option<Vec<Profile>>,
    roster: Option<Vec<Profile>>,
}

/// Which account the live file was last written for.
enum WrittenFor {
    /// The one the record names (`None`: every account).
    Recorded(Option<ProfileName>),
    /// No record says it: the one the marker on disk names.
    Marker,
}

impl<'a> OutgoingModels<'a> {
    fn new(record: &RecordPlan, before: &'a [AccountRows<'a>]) -> Self {
        let written_for = match &record.found {
            Found::Read(saved) => WrittenFor::Recorded(saved.active.clone()),
            Found::Absent | Found::Unread => WrittenFor::Marker,
        };
        Self {
            before,
            written_for,
            outgoing: None,
            roster: None,
        }
    }

    /// Whether the account the live file was last written for (every account
    /// while that is none), or an edit's pre-edit copy of it, writes `live`
    /// under `key`. The record names that account from the first marker move
    /// on ([`note_active_marker`]); before it, the marker on disk does.
    fn outgoing_names(
        &mut self,
        key: &str,
        in_env: bool,
        live: &serde_json::Value,
    ) -> Result<bool> {
        if names_model(self.before.iter().copied(), key, in_env, live) {
            return Ok(true);
        }
        let profiles = match self.outgoing.take() {
            Some(profiles) => profiles,
            None => {
                let state = crate::profile::load_app_state()?;
                let account = match &self.written_for {
                    WrittenFor::Recorded(account) => account.as_ref(),
                    WrittenFor::Marker => state.active_profile.as_ref(),
                };
                profiles_written_for(&state, account)
                    .filter_map(Result::ok)
                    .collect()
            }
        };
        let profiles = self.outgoing.insert(profiles);
        Ok(names_model(
            profiles.iter().map(AccountRows::of),
            key,
            in_env,
            live,
        ))
    }

    /// Whether any account on the roster, or an edit's pre-edit copy of one,
    /// writes `live` under `key`.
    fn roster_names(&mut self, key: &str, in_env: bool, live: &serde_json::Value) -> Result<bool> {
        if names_model(self.before.iter().copied(), key, in_env, live) {
            return Ok(true);
        }
        let profiles = match self.roster.take() {
            Some(profiles) => profiles,
            None => {
                let state = crate::profile::load_app_state()?;
                state
                    .profiles
                    .iter()
                    .filter_map(|name| crate::profile::read_profile(name).ok())
                    .collect()
            }
        };
        let profiles = self.roster.insert(profiles);
        Ok(names_model(
            profiles.iter().map(AccountRows::of),
            key,
            in_env,
            live,
        ))
    }
}

fn names_model<'a>(
    accounts: impl IntoIterator<Item = AccountRows<'a>>,
    key: &str,
    in_env: bool,
    live: &serde_json::Value,
) -> bool {
    live.as_str().is_some_and(|live| {
        accounts
            .into_iter()
            .any(|rows| account_model_value(rows, key, in_env) == Some(live))
    })
}

/// Whether clauth wrote the live value `live` under model key `key`: the
/// record's entry names it, or, where the record cannot speak for the live
/// file, an account's own value is `live`, judged as [`live_owner`] judges a
/// cover. Before the record judged the model keys (`Migrating`, the upgrade
/// case) that is the value of the account the live file was last written
/// for; after an older clauth moved the marker (`Unseen`) any account's.
/// Otherwise the value is the user's.
fn model_written_by_clauth(
    entry: Option<&ModelEntry>,
    judge: Judge,
    key: &str,
    in_env: bool,
    live: &serde_json::Value,
    outgoing: &mut OutgoingModels<'_>,
) -> Result<bool> {
    if entry.is_some_and(|entry| entry.wrote_live(live)) {
        return Ok(true);
    }
    Ok(match judge {
        Judge::Recorded => false,
        Judge::Migrating => entry.is_none() && outgoing.outgoing_names(key, in_env, live)?,
        Judge::Unseen => outgoing.roster_names(key, in_env, live)?,
    })
}

/// Whose the live value `live` under model key `key` is, as [`live_owner`]
/// judges a cover's: clauth's ([`model_written_by_clauth`]), carrying the
/// user's value its entry saved, or the user's. A key the live file lacks is
/// the user's deletion, but after a marker move no save saw (`Unseen`), where
/// a clauth that predates the record removed it on its way out, and its entry
/// gets `base` back.
fn model_owner<'e>(
    entry: Option<&'e ModelEntry>,
    judge: Judge,
    key: &str,
    in_env: bool,
    live: Option<&serde_json::Value>,
    outgoing: &mut OutgoingModels<'_>,
) -> Result<LiveOwner<'e>> {
    let base = entry.and_then(|entry| entry.base.as_ref());
    let Some(live) = live else {
        return Ok(match entry {
            Some(_) if judge == Judge::Unseen => LiveOwner::Clauth(base),
            Some(_) | None => LiveOwner::Missing,
        });
    };
    Ok(
        if model_written_by_clauth(entry, judge, key, in_env, live, outgoing)? {
            LiveOwner::Clauth(base)
        } else {
            LiveOwner::User
        },
    )
}

/// The model entries `record` holds and how it judges a model key they do
/// not name: a record that has not judged the model keys yet migrates them,
/// unless the marker moved behind the record's back since (`Unseen`): its
/// `marker` differs from the one the build saw, or, with no open migration,
/// its `active` does. An open migration's account names nothing after such a
/// move.
fn model_judgment(record: &RecordPlan) -> (BTreeMap<String, ModelEntry>, Judge) {
    match &record.found {
        Found::Read(saved) => {
            let judge = match &saved.models {
                _ if record.marker_moved => Judge::Unseen,
                Some(_) => record.judge,
                None if record.judge == Judge::Unseen => Judge::Unseen,
                None => Judge::Migrating,
            };
            (saved.models.clone().unwrap_or_default(), judge)
        }
        Found::Absent | Found::Unread => (BTreeMap::new(), record.judge),
    }
}

/// The entry a pre-write lands for clauth's live value `held` under a key
/// whose entry does not name it yet, so a crash before the live write still
/// reads `held` as clauth's and keeps `base`.
fn model_entry_naming(held: &serde_json::Value, base: Option<&serde_json::Value>) -> ModelEntry {
    ModelEntry {
        wrote: wrote_digest(held),
        pending: None,
        base: base.cloned(),
    }
}

/// Decide the model keys ([`MODEL_KEYS`]) for a build on `profile` over
/// `settings`, and return the ones it puts back, each with the user's value
/// its entry saved (`None`: the key leaves). A key the account leaves unset
/// goes back only while its live value is one clauth wrote ([`model_owner`]);
/// any other value stays, and so does the user's deletion, except after a
/// marker move no save saw ([`model_owner`]). A key the account sets is
/// written over whatever the file holds, by the caller. With `live`
/// (an edit's pre-edit copies of the account's rows, when it is one) the
/// record follows: each written value gets an entry, saving the user's value
/// it replaces as `base` or keeping the one an entry saved over clauth's own,
/// a put-back key's entry keeps naming the live value until the live write
/// lands, and a key the account leaves unset retires its entry after it. A
/// session copy (no `live`) puts no saved value back: clauth's value leaves
/// it.
fn settle_model_keys(
    settings: &serde_json::Value,
    profile: &Profile,
    record: &mut RecordPlan,
    live: Option<&[AccountRows<'_>]>,
) -> Result<BTreeMap<&'static str, Option<serde_json::Value>>> {
    let (entries, judge) = model_judgment(record);
    let mut outgoing = OutgoingModels::new(record, live.unwrap_or_default());
    let mut captured = entries.clone();
    let mut landed = BTreeMap::new();
    let mut released = BTreeMap::new();
    for (key, in_env) in MODEL_KEYS {
        let entry = entries.get(key);
        let held = held_model_value(settings, key, in_env);
        let owner = model_owner(entry, judge, key, in_env, held, &mut outgoing)?;
        let base = match owner {
            LiveOwner::Clauth(base) => base,
            LiveOwner::User => held,
            LiveOwner::Missing => None,
        };
        let clauths = matches!(owner, LiveOwner::Clauth(_));
        match account_model_value(AccountRows::of(profile), key, in_env) {
            Some(value) => {
                let landed_entry = ModelEntry {
                    wrote: wrote_digest(&value.into()),
                    pending: None,
                    base: base.cloned(),
                };
                // As for a cover: the pre-write keeps the digest of the
                // clauth value still live until the live write lands.
                let pending = held
                    .filter(|_| clauths)
                    .map(wrote_digest)
                    .filter(|digest| *digest != landed_entry.wrote);
                let next = ModelEntry {
                    pending,
                    ..landed_entry.clone()
                };
                if entry != Some(&next) {
                    captured.insert(key.to_string(), next);
                }
                landed.insert(key.to_string(), landed_entry);
            }
            None if clauths => {
                if let Some(held) = held
                    && !entry.is_some_and(|entry| entry.wrote_live(held))
                {
                    captured.insert(key.to_string(), model_entry_naming(held, base));
                }
                released.insert(key, base.filter(|_| live.is_some()).cloned());
            }
            None => {}
        }
    }
    if live.is_some() {
        record.captured.models = Some(captured);
        record.landed.models = Some(landed);
    }
    Ok(released)
}

/// A switch-off's half of [`settle_model_keys`], returning the keys it puts
/// back: it writes no model key, a value clauth wrote over one of the user's
/// goes back to the user's while it is still live, and its entry retires.
/// Every other value the departing account wrote stays live, and the record
/// gains an entry for each one it does not name yet, so the next apply
/// removes those; a value the user changed or deleted stays, and its entry
/// retires. A record it did not read stays as it is.
fn release_model_keys(
    settings: &serde_json::Value,
    record: &mut RecordPlan,
) -> Result<BTreeMap<&'static str, Option<serde_json::Value>>> {
    let mut released = BTreeMap::new();
    if matches!(record.found, Found::Unread) {
        return Ok(released);
    }
    let (entries, judge) = model_judgment(record);
    let mut outgoing = OutgoingModels::new(record, &[]);
    let mut captured = entries.clone();
    let mut landed = entries.clone();
    for (key, in_env) in MODEL_KEYS {
        let entry = entries.get(key);
        let held = held_model_value(settings, key, in_env);
        let named = held.filter(|held| !entry.is_some_and(|entry| entry.wrote_live(held)));
        match model_owner(entry, judge, key, in_env, held, &mut outgoing)? {
            LiveOwner::Clauth(Some(base)) => {
                if let Some(held) = named {
                    captured.insert(key.to_string(), model_entry_naming(held, Some(base)));
                }
                released.insert(key, Some(base.clone()));
                landed.remove(key);
            }
            LiveOwner::Clauth(None) => {
                if let Some(held) = named {
                    let entry = model_entry_naming(held, None);
                    captured.insert(key.to_string(), entry.clone());
                    landed.insert(key.to_string(), entry);
                }
            }
            LiveOwner::User | LiveOwner::Missing => {
                landed.remove(key);
            }
        }
    }
    record.captured.models = Some(captured);
    record.landed.models = Some(landed);
    Ok(released)
}

/// Land a put-back [`settle_model_keys`] or [`release_model_keys`] returns
/// for `key` in `map`: the user's saved value, or no key when there is none.
fn put_back_model_key(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    released: &BTreeMap<&'static str, Option<serde_json::Value>>,
) {
    match released.get(key) {
        Some(Some(base)) => {
            map.insert(key.into(), base.clone());
        }
        Some(None) => {
            map.remove(key);
        }
        None => {}
    }
}

/// The top-level `settings.json` keys a live apply records under `top`, each
/// with a `base`; `model` and `advisorModel` ride the model entries instead
/// ([`settle_model_keys`]).
const RECORDED_TOP_LEVEL: [&str; 1] = ["modelPicker"];

/// Each of [`RECORDED_TOP_LEVEL`] with the value `profile` writes there
/// (`None`: the apply removes the key).
fn recorded_top_level(profile: &Profile) -> [(&'static str, Option<serde_json::Value>); 1] {
    let [picker] = RECORDED_TOP_LEVEL;
    [(
        picker,
        profile.model_picker.as_ref().and_then(model_picker_json),
    )]
}

/// Whether `live`, the live file's value under the recorded top-level `key`,
/// is clauth's: the value `key`'s entry names, or, judged as the env entries
/// are, one some account on the roster writes, which is how a value with no
/// entry (written before the record covered `key`) reads as clauth's. Once
/// the record speaks for the live file ([`Judge::Recorded`]), a value with no
/// entry is the user's, as an env value is. A missing key is the user's
/// deletion: no released clauth that predates the record writes or removes
/// one.
fn top_level_is_clauths(
    live: Option<&serde_json::Value>,
    entry: Option<&BaseEnvEntry>,
    judge: Judge,
    key: &str,
    outgoing: &mut OutgoingValues<'_>,
) -> Result<bool> {
    Ok(match (live, entry) {
        (None, _) => false,
        (Some(live), Some(entry)) if entry.wrote_live(live) => true,
        (Some(_), Some(_)) if judge != Judge::Unseen => false,
        (Some(_), None) if judge == Judge::Recorded => false,
        (Some(live), Some(_) | None) => outgoing.any_account_top(key, live)?,
    })
}

/// Settle the recorded top-level `key` of a live apply's `settings` to `own`,
/// the value the incoming account writes: an account's own value always
/// lands, over whatever the file held, and a live value of the user's it
/// replaces becomes the entry's `base` ([`top_level_is_clauths`] decides
/// whose it is); over clauth's own value the entry keeps the `base` it had.
/// With no `own`, clauth's live value goes back to that `base`, or leaves
/// when the user had none, and a value clauth did not write stays. The entry
/// follows the crash-guard shape of the env entries: the pre-write names
/// `own` and keeps the digest of clauth's value still live as `pending`; the
/// update after the live write lands `own` alone, or retires the entry when
/// `own` is `None`.
fn settle_top_level(
    settings: &mut serde_json::Map<String, serde_json::Value>,
    key: &'static str,
    own: Option<serde_json::Value>,
    outgoing: &mut OutgoingValues<'_>,
    record: &mut RecordPlan,
) -> Result<()> {
    let entry = record.captured.top.get(key);
    let live = settings.get(key);
    let clauths = top_level_is_clauths(live, entry, record.judge, key, outgoing)?;
    let base = match live {
        Some(_) if clauths => entry.and_then(|entry| entry.base.clone()),
        Some(live) => Some(live.clone()),
        None => None,
    };
    match own {
        Some(value) => {
            let (next, landed) = BaseEnvEntry::capture(base, &value, live.filter(|_| clauths));
            if entry != Some(&next) {
                record.captured.top.insert(key.to_string(), next);
            }
            record.landed.top.insert(key.to_string(), landed);
            settings.insert(key.to_string(), value);
        }
        None => {
            match base {
                Some(base) => {
                    settings.insert(key.to_string(), base);
                }
                None => {
                    settings.remove(key);
                }
            }
            record.landed.top.remove(key);
        }
    }
    Ok(())
}

/// Switch-off's put-back of the recorded top-level keys: a key whose entry
/// saved the user's own value goes back to it while the live value is still
/// clauth's, and its entry retires either way, as a leaving env key's does. A
/// key with no saved value and a live value clauth wrote keeps both, so the
/// entry goes on judging the value clauth's; over a live value the user's, the
/// entry retires and the value stays.
fn release_top_level(
    settings: &mut serde_json::Map<String, serde_json::Value>,
    record: &mut RecordPlan,
) -> Result<()> {
    let mut outgoing = OutgoingValues::new(&[], &[]);
    for (key, entry) in &record.captured.top {
        let clauths = top_level_is_clauths(
            settings.get(key),
            Some(entry),
            record.judge,
            key,
            &mut outgoing,
        )?;
        if clauths {
            match &entry.base {
                Some(base) => {
                    settings.insert(key.clone(), base.clone());
                }
                // The departing account's own picker stays live; its entry
                // goes on judging it clauth's.
                None => continue,
            }
        }
        record.landed.top.remove(key);
    }
    Ok(())
}

/// The hidden `clauth __api-key <profile>` subcommand name embedded in CC's
/// `apiKeyHelper`. The helper string is rebuilt from `env::current_exe()` on
/// every `build_claude_settings_json` run; a long-lived process (daemon/TUI)
/// that rebuilds after an in-place self-update sees Linux's `<path> (deleted)`
/// form, which `build_api_key_helper_command` strips back to the installed path.
const API_KEY_HELPER_SUBCMD: &str = "__api-key";

/// Build the `apiKeyHelper` command string CC runs per request to obtain an
/// auth value for an api-key profile. The hidden subcommand reads
/// `Profile::api_key` from `config.toml` (0o600) and prints it to stdout —
/// the key is static, and nothing on this path mints or rotates it.
///
/// CC runs the value through the system shell (`/bin/sh` on macOS/Linux,
/// `cmd` on Windows — per the Claude Code settings docs), so each token is
/// shell-escaped by [`shell_quote`]. The profile name is constrained by
/// `actions::validate_profile_name` to `[A-Za-z0-9_.@+-]+` with no leading
/// dot or `-`, and never a clauth subcommand name — entirely within the
/// safe-char set, so it round-trips unquoted; the helper-quoting exists for
/// the exe path, which may contain spaces (`/Applications/...`,
/// `C:\Program Files\...`).
fn build_api_key_helper_command(exe: &Path, profile_name: &ProfileName) -> String {
    let exe = crate::platform::installed_exe_path(exe);
    format!(
        "{} {} {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(API_KEY_HELPER_SUBCMD),
        shell_quote(profile_name),
    )
}

/// The account a command [`build_api_key_helper_command`] wrote names, for any
/// path of clauth's: the parts are read back and built again, and only a
/// command equal to the result byte for byte is one. Any other command that
/// ends the same way (`ssh host clauth __api-key x`) is the user's, and so is
/// one with no absolute path, which `current_exe()` always gives.
fn account_in_clauth_helper(command: &str) -> Option<ProfileName> {
    let (exe, name) = command.rsplit_once(&format!(" {API_KEY_HELPER_SUBCMD} "))?;
    let exe = PathBuf::from(shell_unquote(exe));
    let name = ProfileName::from(shell_unquote(name));
    (exe.is_absolute() && build_api_key_helper_command(&exe, &name) == command).then_some(name)
}

/// [`shell_quote`] undone. Defined for its output alone: any other input comes
/// back as some string that does not quote to it again.
fn shell_unquote(word: &str) -> String {
    #[cfg(windows)]
    {
        let Some(quoted) = word
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            return word.to_string();
        };
        let mut out = String::with_capacity(quoted.len());
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            // A `\` with nothing after it is dropped: `shell_quote` pairs each.
            out.extend(if c == '\\' { chars.next() } else { Some(c) });
        }
        out
    }
    #[cfg(not(windows))]
    {
        word.strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
            .map_or_else(|| word.to_string(), |quoted| quoted.replace("'\\''", "'"))
    }
}

/// Quote `s` for the shell CC runs `apiKeyHelper` under. A safe-char run
/// (`[A-Za-z0-9_./:@=,+%-]`, matching everything `validate_profile_name`
/// allows plus a typical Unix exe path) is left unquoted; everything else is
/// wrapped — POSIX single-quoting on Unix (with `'\''` for an embedded
/// `'`), best-effort double-quoting on Windows for `cmd /c`. `cmd`'s quoting
/// is genuinely ambiguous (it's whitespace-split with `"` as a toggle, not a
/// real escape grammar); the safe-char fast path sidesteps it for the common
/// case, and the double-quote branch covers a spaces-in-path exe well enough
/// for `cmd /c "EXE SUB ARG"` to split three tokens.
fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    let safe = s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'.' | b'/' | b':' | b'@' | b'=' | b',' | b'+' | b'-' | b'%'
            )
    });
    if safe {
        return s.to_string();
    }
    #[cfg(unix)]
    {
        // POSIX single-quote; `'\''` closes, escapes, and reopens the quote.
        let mut out = String::with_capacity(s.len() + 2);
        out.push('\'');
        for c in s.chars() {
            if c == '\'' {
                out.push_str("'\\''");
            } else {
                out.push(c);
            }
        }
        out.push('\'');
        out
    }
    #[cfg(windows)]
    {
        // Best-effort cmd quoting — wrap in `"..."`, escaping embedded `"` and
        // `\`. Good enough for `cmd /c "<exe-with-spaces> <sub> <profile>"`.
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                _ => out.push(c),
            }
        }
        out.push('"');
        out
    }
    #[cfg(not(any(unix, windows)))]
    {
        s.to_string()
    }
}

/// Whether `profile` carries a usable api key: trimmed, non-empty, and free of
/// whitespace/control chars. Hoisted from [`build_claude_settings_json`], which
/// gates its `apiKeyHelper` wiring on exactly this test — sharing the function
/// keeps the delegate guard from drifting from the real wiring.
/// [`crate::oauth::third_party_dead_chain_copy`] shares it: the split sentence
/// claims the key still works, and a profile this returns false for with no
/// env-carried key has no key it could.
pub(crate) fn has_usable_api_key(profile: &Profile) -> bool {
    profile
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .is_some_and(|k| validate_api_key(k).is_ok())
}

/// Whether [`build_claude_settings_json`] wires an inference auth source into
/// the spawned `claude`: a usable api key (minted per request via the
/// `apiKeyHelper` it writes) or a profile `env` entry carrying
/// `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY` (it clears the former from the
/// settings env block, then applies [`session_env`] LAST, so an explicit entry
/// is what the spawned process sees, unless a proxy account's usable key
/// leaves it out). The delegate and fan-out guards refuse a profile whose
/// inference needs a key this returns `false` for
/// ([`crate::profile::Profile::is_keyless`]).
///
/// Deliberately NOT [`crate::usage::third_party_credentialed`], the usage
/// fetch predicate: that one treats Alibaba's console session as a credential,
/// and the console session authenticates the quota gateway only, never
/// inference. A keyless Alibaba profile fails THIS test.
///
/// The load boundary reads the same env half:
/// `crate::profile`'s `effective_base_url` keeps a managed `base_url` behind a
/// stored pair when an `[env]` auth entry is present, so an endpoint the
/// preserve arm keeps (`has_own_inference_endpoint` below) survives the next
/// `load_profile`. Change one and the other must follow.
pub(crate) fn has_inference_auth(profile: &Profile) -> bool {
    has_usable_api_key(profile)
        || profile.env.iter().any(|(k, v)| {
            matches!(k.as_str(), "ANTHROPIC_AUTH_TOKEN" | "ANTHROPIC_API_KEY")
                && !v.trim().is_empty()
        })
}

/// Whether this account's inference runs on its OWN endpoint and credential,
/// independent of any stored OAuth chain: it routes somewhere
/// ([`Profile::routing_endpoint`], so an `[env] ANTHROPIC_BASE_URL` counts like
/// a managed `base_url`) and has something to authenticate there with.
///
/// The single predicate behind two decisions the owner ruled on the same day,
/// deliberately shared so they cannot drift apart: a browser re-login PRESERVES
/// such an account's endpoint + key instead of wiping them
/// (`actions::overwrite_captured_profile`), and a dead OAuth chain does NOT
/// refuse its `delegate` (`mcp::preflight_target`), because the chain it lost
/// feeds usage polling and nothing else.
///
/// Never keyed on a RECOGNISED provider: whether clauth has a usage integration
/// for a host says nothing about whether inference works against it, and most
/// endpoints in use resolve to `provider: None`. The keyless refusal is a
/// different question and keeps its own scope
/// ([`crate::profile::Profile::is_keyless`]) — an unrecognised endpoint may be
/// a local model that needs no key at all.
pub(crate) fn has_own_inference_endpoint(profile: &Profile) -> bool {
    profile
        .routing_endpoint()
        .map(str::trim)
        .is_some_and(|u| !u.is_empty())
        && has_inference_auth(profile)
}

/// The account-wide effort a launch on `profile` carries in
/// `CLAUDE_CODE_EFFORT_LEVEL`: the profile's own `[env]` entry when present
/// (the builder's "profile env last" pass lets it win over the field), else
/// the `effort` field, else `""`.
///
/// While the `model` row names one model, an `effort` Claude Code keeps per
/// model is that model's level instead ([`crate::model_effort::resolved`]) and
/// the carrier stays `""`: the carrier outranks every per-model level, so
/// writing it would hand `claude --model <other>` this model's effort. A
/// `max` or custom `effort` has no per-model form and keeps the carrier, where
/// Claude Code drops a value its parser does not take and the per-model level
/// applies ([`crate::model_effort::selected_effort`] mirrors that resolver).
pub(crate) fn effective_effort(profile: &Profile) -> String {
    if let Some(value) = profile.env.get("CLAUDE_CODE_EFFORT_LEVEL") {
        return value.clone();
    }
    let effort = profile.effort.clone().unwrap_or_default();
    match crate::model_effort::selected_model(&profile.models) {
        Some(_) if crate::model_effort::is_level(effort.trim()) => String::new(),
        _ => effort,
    }
}

/// A running session rereads the env carrier. Its per-model table was loaded
/// at startup, so hand over what makes it apply what a fresh launch applies to
/// the selected model ([`crate::model_effort::selected_effort`]'s `level`): a
/// carrier value Claude Code's parser takes goes verbatim, and every other
/// value becomes the per-model level it leaves in force, or nothing. With no
/// selected model the account-wide carrier stands.
pub(crate) fn live_effort(profile: &Profile) -> String {
    match crate::model_effort::selected_effort(profile) {
        Some(selected) => selected.level.unwrap_or_default(),
        None => effective_effort(profile),
    }
}

/// The account's per-model levels for a build, logging (once per account and
/// process) a `[model_effort]` entry Claude Code would drop and a table the
/// account-wide effort overrides.
fn model_effort_levels(profile: &Profile) -> BTreeMap<String, String> {
    static WARNED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    let levels = crate::model_effort::resolved(profile);
    let invalid = crate::model_effort::invalid(profile);
    let shadowed = !levels.is_empty() && !effective_effort(profile).is_empty();
    if (!invalid.is_empty() || shadowed)
        && WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(profile.name.to_string())
    {
        if !invalid.is_empty() {
            logline!(
                "clauth: profile '{}': [model_effort] {} skipped: Claude Code keeps only {} per model",
                profile.name,
                invalid.join(", "),
                crate::model_effort::LEVELS.join(", "),
            );
        }
        if shadowed {
            logline!(
                "clauth: profile '{}': the account-wide effort overrides its per-model levels",
                profile.name,
            );
        }
    }
    levels
}

/// The `modelPicker` settings value for `picker`: `None` when no row is live,
/// else `{"options": [...]}` plus `replaceBuiltInOptions` when set. Optional
/// row fields appear only when the row sets them.
fn model_picker_json(picker: &ModelPicker) -> Option<serde_json::Value> {
    let options: Vec<serde_json::Value> = picker
        .live_options()
        .map(|(model, row)| {
            let mut o = serde_json::Map::new();
            o.insert("model".into(), model.into());
            for (key, value) in [
                ("label", &row.label),
                ("description", &row.description),
                ("behavesAs", &row.behaves_as),
            ] {
                if let Some(value) = value {
                    o.insert(key.into(), value.as_str().into());
                }
            }
            serde_json::Value::Object(o)
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let mut out = serde_json::Map::new();
    if let Some(replace) = picker.replace_built_in {
        out.insert("replaceBuiltInOptions".into(), replace.into());
    }
    out.insert("options".into(), options.into());
    Some(serde_json::Value::Object(out))
}

/// Build the merged settings.json content. A custom key `profile` lacks that
/// `prev_env_keys` or `~/.clauth/base-env.json` names is stripped before the
/// new profile's env is applied when clauth wrote its value: back to the
/// user's saved value, or removed when the user had none. A value clauth did
/// not write stays. A sibling's build reads the record, never retires it.
/// An `[env]` inference entry [`session_env`] leaves out, either one on a
/// proxy account holding a slot key, counts as a key `profile` lacks.
/// Also writes the profile's model config — the top-level `model` and
/// `advisorModel` settings and the `ANTHROPIC_DEFAULT_*_MODEL` /
/// `CLAUDE_CODE_SUBAGENT_MODEL` env keys — each set when present, and when
/// unset, only while the file holds the value clauth last wrote there (the
/// record's model entries, [`settle_model_keys`]), put back in the live file
/// to the user's value that value replaced, else removed (a runtime copy only
/// removes it), so a switch never inherits the previous profile's model
/// routing and never drops a value the user set (a `/model` pick, a hand
/// edit). The top-level `modelPicker` is
/// set from the profile's `[model_picker]` when it has a live row; without
/// one, a runtime copy holds none, and the live file's value clauth wrote
/// goes back to the user's it replaced, or leaves when there was none, while
/// a value clauth did not write stays ([`settle_top_level`]). Per-model levels are
/// written under `modelSettings.<model>.effortLevel`. Fresh runtimes use
/// [`effective_effort`] for the env carrier. A live settings write uses
/// [`live_effort`] so a running session can pick up the selected model's level.
///
/// `base` is the settings file to merge onto; `None` (or a missing path) starts
/// from an empty object — used for an isolated runtime that must carry no
/// operator settings.
pub(crate) fn build_claude_settings_json(
    base: Option<&Path>,
    profile: &Profile,
    prev_env_keys: &[String],
) -> Result<String> {
    Ok(build_settings(base, profile, prev_env_keys, None)?.content)
}

#[cfg(test)]
thread_local! {
    /// The [`build_runtime_settings_json`] calls this thread has made, so a
    /// test can tell a shared copy's refusal gate plus its recompute (two
    /// builds) from an isolated copy's one. Test-only.
    static RUNTIME_SETTINGS_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`RUNTIME_SETTINGS_BUILDS`]'s count so far.
#[cfg(test)]
pub(crate) fn runtime_settings_builds() -> usize {
    RUNTIME_SETTINGS_BUILDS.with(std::cell::Cell::get)
}

pub(crate) fn build_runtime_settings_json(
    base: Option<&Path>,
    profile: &Profile,
    prev_env_keys: &[String],
) -> Result<(String, BTreeMap<String, String>)> {
    #[cfg(test)]
    RUNTIME_SETTINGS_BUILDS.with(|count| count.set(count.get() + 1));
    let build = build_settings(base, profile, prev_env_keys, None)?;
    Ok((build.content, build.runtime_levels))
}

/// The `[env]` a session on `profile` carries. A proxy account, its `[proxy]`
/// table readable or not, holding a usable slot key leaves out
/// `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` whatever their value; both
/// stay in its `config.toml`. `claude` 2.1.319 sends an env key and the
/// `apiKeyHelper` key in different headers, and a proxy answers 401 when the
/// two differ (measured 2026-11-07). The slot key reaches the session through
/// the helper alone, never as a raw value in a settings file.
fn session_env(profile: &Profile) -> std::borrow::Cow<'_, BTreeMap<String, String>> {
    if !profile.spends_oauth_chain() && has_usable_api_key(profile) {
        let mut env = profile.env.clone();
        env.remove("ANTHROPIC_API_KEY");
        env.remove("ANTHROPIC_AUTH_TOKEN");
        std::borrow::Cow::Owned(env)
    } else {
        std::borrow::Cow::Borrowed(&profile.env)
    }
}

/// [`build_claude_settings_json`]'s body. `live` is `Some` when the build lands
/// in `~/.claude/settings.json` itself, holding an edit's pre-edit copies of
/// the account's rows ([`settle_custom_env`], [`settle_model_keys`]).
fn build_settings(
    base: Option<&Path>,
    profile: &Profile,
    prev_env_keys: &[String],
    live: Option<&[AccountRows<'_>]>,
) -> Result<SettingsBuild> {
    let base_exists = matches!(base, Some(p) if p.exists());
    let mut settings: serde_json::Value = if base_exists && let Some(p) = base {
        read_json_file(p)?
    } else {
        serde_json::json!({})
    };

    if settings.get("env").is_none() {
        settings["env"] = serde_json::json!({});
    }

    // A model key the account leaves unset is decided against the record
    // ([`settle_model_keys`]), never by the outgoing account's `[env]` list:
    // the strip list would remove a value the user changed since.
    let prev_env_keys: Vec<String> = prev_env_keys
        .iter()
        .filter(|key| !is_model_env_key(key))
        .cloned()
        .collect();
    let model_decision = MODEL_KEYS.iter().any(|&(key, in_env)| {
        account_model_value(AccountRows::of(profile), key, in_env).is_none()
            && held_model_value(&settings, key, in_env).is_some()
    });
    let top_level = recorded_top_level(profile);
    let top_needed = top_level
        .iter()
        .any(|(key, own)| own.is_some() || settings.get(key).is_some());
    let levels = model_effort_levels(profile);
    let needs_model_record = !levels.is_empty() || settings.get("modelSettings").is_some();
    // A live apply that writes a model key must record the value it writes:
    // over a torn record no entry can land, so the row would read as the
    // user's once the record is back and follow onto an account without it.
    let writes_model_key = live.is_some()
        && MODEL_KEYS.iter().any(|&(key, in_env)| {
            account_model_value(AccountRows::of(profile), key, in_env).is_some()
        });
    let record_needed = model_decision
        || (live.is_some() && (top_needed || needs_model_record))
        || writes_model_key;
    let env = settings["env"]
        .as_object_mut()
        .context("settings.json `env` is not an object")?;

    let session_env = session_env(profile);
    let before_envs: Option<Vec<&BTreeMap<String, String>>> =
        live.map(|before| before.iter().map(|rows| rows.env).collect());
    let mut record = settle_custom_env(
        env,
        &session_env,
        &prev_env_keys,
        before_envs.as_deref(),
        record_needed,
    )?;
    let released_models = settle_model_keys(&settings, profile, &mut record, live)?;
    let env = settings["env"]
        .as_object_mut()
        .context("settings.json `env` is not an object")?;

    match profile.base_url.as_deref() {
        Some(url) => {
            env.insert("ANTHROPIC_BASE_URL".into(), url.into());
        }
        None => {
            env.remove("ANTHROPIC_BASE_URL");
        }
    }
    // Always clear `env.ANTHROPIC_AUTH_TOKEN`. An api-key profile now mints
    // the key per request via the top-level `apiKeyHelper` (written below, after
    // the env borrow ends), and a non-api-key profile must not inherit the
    // previous profile's token.
    env.remove("ANTHROPIC_AUTH_TOKEN");

    // Model-tier and subagent overrides: a row is written over whatever the
    // file holds, and an unset one puts back the user's value the row
    // replaced, or removes the key, only while clauth wrote its value
    // (`released_models`), so a switch never inherits the prior profile's
    // routing and never drops one the user set.
    let model_env = [
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", &profile.models.opus),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", &profile.models.sonnet),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", &profile.models.haiku),
        ("ANTHROPIC_DEFAULT_FABLE_MODEL", &profile.models.fable),
        ("CLAUDE_CODE_SUBAGENT_MODEL", &profile.models.subagent),
    ];
    for (key, value) in model_env {
        match value {
            Some(v) => {
                env.insert(key.into(), v.clone().into());
            }
            None => put_back_model_key(env, key, &released_models),
        }
    }

    // The env carrier, `""` when unset: an empty value is no value, so a
    // running session falls back to a level set with `/effort`, else the
    // per-model level its own settings held for the model when it started,
    // else the model default; removing the key leaves it on the old value (CC
    // 2.1.317 re-reads only this carrier). An account-wide effort rides it.
    // Under a selected model a per-model `effort` level keeps it `""` and the
    // level rides `modelSettings`; a `max` or custom effort has no per-model
    // form and keeps the carrier. A write into the live file carries the
    // selected model's level here too, for a session already running.
    // `effective_effort` folds the profile's own `[env]` entry in ahead of
    // "profile env last", so the loop below re-asserts the same value.
    env.insert(
        "CLAUDE_CODE_EFFORT_LEVEL".into(),
        if live.is_some() {
            live_effort(profile)
        } else {
            effective_effort(profile)
        }
        .into(),
    );

    // Profile env last: explicit ANTHROPIC_* entries win over base_url/api_key,
    // but for the two a proxy account's slot key leaves out (`session_env`).
    for (k, v) in session_env.iter() {
        env.insert(k.clone(), v.clone().into());
    }

    // Top-level `model` setting (not env). The `env` borrow above has ended, so
    // `settings` is free to mutate again.
    let obj = settings
        .as_object_mut()
        .context("settings.json is not an object")?;
    match profile.models.default.as_deref() {
        Some(model) => {
            obj.insert("model".into(), model.into());
        }
        None => put_back_model_key(obj, "model", &released_models),
    }
    // `advisorModel` is settled the same way `model` is: set when the profile
    // has an `advisor` row, put back or removed when it has none while clauth
    // wrote the value, so a profile without the row never inherits the
    // previous profile's advisor and keeps one the user set (by hand or with
    // `/advisor`).
    match profile.models.advisor.as_deref() {
        Some(model) => {
            obj.insert("advisorModel".into(), model.into());
        }
        None => put_back_model_key(obj, "advisorModel", &released_models),
    }
    // The recorded keys (`modelPicker`): the live file keeps the user's value
    // to put back and removes only the value clauth wrote, while a runtime
    // copy is clauth's own file, so it holds the account's value or none.
    match before_envs.as_deref() {
        Some(before) => {
            let mut outgoing = OutgoingValues::new(before, &prev_env_keys);
            for (key, own) in top_level {
                settle_top_level(obj, key, own, &mut outgoing, &mut record)?;
            }
        }
        None => {
            for (key, own) in top_level {
                match own {
                    Some(value) => {
                        obj.insert(key.into(), value);
                    }
                    None => {
                        obj.remove(key);
                    }
                }
            }
        }
    }
    // Per-model levels ride `modelSettings.<model>.effortLevel`, the key
    // Claude Code's `/effort` writes; the live file lands them through the
    // record so a level the user set comes back on a switch away.
    let runtime_levels = if let Some(path) = base.filter(|_| live.is_some()) {
        apply_live_model_effort(obj, &levels, &mut record, path)?;
        BTreeMap::new()
    } else {
        crate::model_effort::apply_runtime(obj, &levels, base)?
    };

    // An api-key profile mints its key via CC's top-level `apiKeyHelper`
    // instead of `env.ANTHROPIC_AUTH_TOKEN` (cleared above). The key then
    // leaves the settings.json `env` block AND the spawned CC process's own
    // env: CC runs the helper per request through the system shell and sends
    // its stdout as both `X-Api-Key` and `Authorization: Bearer`. The helper
    // reads the key from `config.toml`
    // (0o600, the source of truth) via a hidden subcommand, so the raw key
    // never reaches the runtime settings.json. A profile with no api_key (a
    // whitespace-only or control-char-poisoned key is one `api_key_for_profile`
    // and `validate_api_key` also refuse to mint) removes any stale helper so a
    // switch can't inherit it, and never wires a helper that would only fail at
    // mint — symmetric with the fail-closed behavior at the other end.
    let has_api_key = has_usable_api_key(profile);
    if has_api_key {
        #[cfg(test)]
        if FAIL_API_KEY_HELPER_EXE.with(std::cell::Cell::get) {
            return Err(std::io::Error::from_raw_os_error(2))
                .context("resolving current_exe for apiKeyHelper");
        }
        let exe = env::current_exe().context("resolving current_exe for apiKeyHelper")?;
        obj.insert(
            "apiKeyHelper".into(),
            build_api_key_helper_command(&exe, &profile.name).into(),
        );
    } else {
        obj.remove("apiKeyHelper");
    }

    Ok(SettingsBuild {
        content: serde_json::to_string_pretty(&settings)
            .context("failed to serialize settings.json")?,
        record,
        runtime_levels,
    })
}

/// The swap executor's effort handover into the settings file
/// `settings_path`, touching nothing else: the session keeps its operator
/// settings, so the file is never rebuilt from the incoming profile. Sets
/// `key = value` inside its `env` object and, with `levels` (the incoming
/// account's per-model levels, and the outgoing account's when known), hands
/// over `modelSettings` per [`crate::model_effort::hand_over`], against the
/// levels a fresh launch would write over the live `~/.claude/settings.json`.
/// The carrier never waits on that part: a live file that cannot be read
/// costs the per-model handover alone, logged. Reads the file and writes it
/// back
/// through the same recorded, owner-only path the launch uses for this very
/// file ([`crate::jsonsync::write_copy_and_record`] with `owner_only = true`):
/// the session's settings.json lives under `~/.clauth` and can carry the
/// api-key profile's `apiKeyHelper` command, so the write must land 0o600,
/// and recording it keeps the settings reconciler from reading the rewrite as
/// a Claude Code write — an unrecorded rewrite ranks by its new mtime and, its
/// stale entry still holding the path, outranks a newer edit the user made to
/// a shared key in the base. The carried rank is the pre-write copy's own: the
/// record entry's rank when the copy is clauth's unchanged echo, else its
/// mtime. The file is stat'd before it is read — `write_copy_and_record`'s
/// caller contract — so a Claude Code write landing between the two cannot
/// pair the older bytes with the newer mtime and record the stale copy at the
/// newer rank. `record` is `None` for an isolated session (never a sync
/// member, so it needs no entry). A file that parses but is no JSON object (or
/// whose
/// `env` is not an object) fails cleanly and is left untouched: the caller
/// logs it, naming the session dir, and the swap stands. The caller logs any
/// failure and continues — a failed write must never undo the credential move
/// it follows.
pub(crate) fn set_settings_effort(
    settings_path: &Path,
    record: Option<&Path>,
    key: &str,
    value: &str,
    levels: Option<(&BTreeMap<String, String>, bool)>,
) -> Result<()> {
    let meta = std::fs::metadata(settings_path)
        .with_context(|| format!("failed to stat {}", settings_path.display()))?;
    let mtime = meta
        .modified()
        .with_context(|| format!("failed to stat {}", settings_path.display()))?;
    let bytes = std::fs::read(settings_path)
        .with_context(|| format!("failed to read {}", settings_path.display()))?;
    let mut settings: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        crate::format::parse_error(
            settings_path.display(),
            crate::format::json_parse_position(&e),
        )
    })?;
    let env = settings
        .as_object_mut()
        .context("settings.json is not an object")?
        .entry("env")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .context("settings.json `env` is not an object")?;
    env.insert(key.into(), value.into());
    let mut applied = None;
    if let Some((levels, shared)) = levels {
        let mut handed = settings.clone();
        let handover = (|| -> Result<BTreeMap<String, String>> {
            let live = claude_settings_path()?;
            let mut fresh: serde_json::Value = if shared && live.exists() {
                read_json_file(&live)?
            } else {
                serde_json::json!({})
            };
            let fresh = fresh
                .as_object_mut()
                .context("settings.json is not an object")?;
            crate::model_effort::apply_runtime(fresh, &BTreeMap::new(), Some(&live))?;
            let runtime = handed
                .as_object_mut()
                .context("settings.json is not an object")?;
            let outgoing = crate::model_effort::RuntimeLevels::read(settings_path, runtime)?;
            let mut incoming = levels.clone();
            crate::model_effort::expand_tier_levels(runtime, &mut incoming);
            crate::model_effort::expand_tier_levels(fresh, &mut incoming);
            crate::model_effort::hand_over(runtime, fresh, &incoming, Some(&outgoing))?;
            // Keep the settings file's previous level recognizable until this write lands.
            if incoming != outgoing {
                crate::model_effort::RuntimeLevels::write(
                    settings_path,
                    incoming.clone(),
                    outgoing,
                )?;
            }
            Ok(incoming)
        })();
        match handover {
            Ok(incoming) => {
                settings = handed;
                applied = Some(incoming);
            }
            Err(e) => logline!(
                "clauth: {} took the effort but not the per-model levels: {e:#}",
                settings_path.display()
            ),
        }
    }
    let content =
        serde_json::to_vec_pretty(&settings).context("failed to serialize settings.json")?;
    let carried_rank = match record {
        Some(record) => {
            crate::jsonsync::carried_rank_of(record, settings_path, mtime, meta.len(), &bytes)
        }
        None => (i64::MIN, 0),
    };
    crate::jsonsync::write_copy_and_record(
        record,
        settings_path,
        &content,
        carried_rank,
        true,
        None,
    )
    .with_context(|| format!("failed to write {}", settings_path.display()))?;
    if let Some(applied) = applied
        && let Err(e) =
            crate::model_effort::RuntimeLevels::write(settings_path, applied, BTreeMap::new())
    {
        logline!("clauth: {e:#}");
    }
    Ok(())
}

/// Whether the outgoing snapshot would read the active profile's own unreadable
/// `credentials.json` through the live link: the active profile loaded with an
/// unreadable store AND the live login resolves to that same store. Compared
/// against `credentials.json`, never the install source, so a long-lived
/// sidecar profile linked to `session-token.json` still snapshots. The
/// canonical-path comparison answers the store half for a symlink (Linux); on
/// macOS a regular-file Keychain mirror resolves to itself rather than the
/// store, so the live file is left to the caller's divergence handling.
fn active_unreadable_store_is_linked(config: &AppConfig) -> Result<bool> {
    let Some(active) = config.state.active_profile.as_ref() else {
        return Ok(false);
    };
    let Some(profile) = config.find(active) else {
        return Ok(false);
    };
    if profile.unreadable_credentials_store.is_none() {
        return Ok(false);
    }
    let live = claude_credentials_path()?;
    let store = profile_dir(active)?.join("credentials.json");
    Ok(paths_equivalent(&live, &store))
}

/// Whether `active` is a proxy account, whose login is its proxy's: no
/// login Claude Code's own `/login` wrote is ever saved into it — not by the
/// first-login adopt, not by a switch away (the reconciled switch drops it),
/// and not by a `clauth start` session's drain or its macOS Keychain carry
/// (which read the same claim off the store's `config.toml`,
/// [`crate::profile::proxy_claim_beside_failing_closed`]). A `[proxy]` table
/// clauth cannot read counts alike, and so does a `config.toml` that cannot
/// say whether it holds one ([`crate::profile::stored_proxy_claim_failing_closed`]),
/// though a manual switch away from that one refuses rather than drop the
/// login ([`crate::actions::refuse_switch_off_unclassifiable`]).
/// A skip writes nothing; the adopt and the drain raise
/// [`unsaved_proxy_login_warning`].
pub(crate) fn adopt_skips_proxy_account(active: &ProfileName) -> bool {
    proxy_claim_skipping_adopt(active).is_some()
}

/// The claim [`adopt_skips_proxy_account`] skips `active` on, `None` for an
/// account a Claude Code login may be saved into.
pub(crate) fn proxy_claim_skipping_adopt(
    active: &ProfileName,
) -> Option<crate::profile::ProxyClaim> {
    Some(crate::profile::stored_proxy_claim_failing_closed(active))
        .filter(|claim| *claim != crate::profile::ProxyClaim::None)
}

/// Which login a not-saved warning is about: the account Claude Code says it
/// signed in as (`oauthAccount.accountUuid` in the `.claude.json` beside the
/// login), and the access-token fingerprint.
#[derive(Debug, Clone)]
pub(crate) struct UnsavedLogin {
    account: Option<crate::profile::AccountId>,
    token: Option<u64>,
}

impl UnsavedLogin {
    /// The live login in `~/.claude`, against the home `.claude.json`.
    pub(crate) fn live() -> Self {
        Self {
            account: crate::claude_json::home_oauth_account_uuid(),
            token: live_creds_fingerprint(),
        }
    }

    /// The macOS bare Keychain item's login, against the account `/profile`
    /// named for it.
    fn bare_item(account: &crate::profile::AccountId, item: &serde_json::Value) -> Self {
        let creds = serde_json::from_value::<ClaudeCredentials>(item.clone()).ok();
        Self {
            account: Some(account.clone()),
            token: creds_fingerprint(creds.as_ref()),
        }
    }

    /// `creds`, a login in the session config dir `config_dir`, against that
    /// dir's own `.claude.json`.
    pub(crate) fn in_config_dir(config_dir: &Path, creds: &ClaudeCredentials) -> Self {
        Self {
            account: crate::claude_json::oauth_account_uuid_in(&config_dir.join(".claude.json")),
            token: creds_fingerprint(Some(creds)),
        }
    }

    /// One login when both sides read an account and it is the same one, so a
    /// token refresh is no new login; where either side reads no account, the
    /// fingerprints decide, and a refresh there reads as a new login.
    fn same_login(&self, other: &Self) -> bool {
        match (&self.account, &other.account) {
            (Some(a), Some(b)) => a == b,
            _ => self.token == other.token,
        }
    }
}

/// The account and login ([`UnsavedLogin`]) a line in this process last went
/// out for.
type LoginMemo = std::sync::Mutex<Option<(ProfileName, UnsavedLogin)>>;

/// The last not-saved warning's [`LoginMemo`].
static UNSAVED_PROXY_LOGIN_WARNED: LoginMemo = std::sync::Mutex::new(None);

/// The last held switch-off's [`LoginMemo`], apart from the not-saved
/// warning's: the poll has usually warned about the same login by the time
/// the chain is spent.
static SWITCH_OFF_HOLD_SAID: LoginMemo = std::sync::Mutex::new(None);

/// The not-saved warning for `login` on `active`, which the adopt skipped on
/// `claim` ([`proxy_claim_skipping_adopt`]): `Some` once per distinct login
/// per process, `None` while the login it last went out for still sits there.
/// The adopt and drain sites run on every poll, reconcile, switch and watchdog
/// tick, so this memo is what keeps the warning to one line or toast.
pub(crate) fn unsaved_proxy_login_warning(
    active: &ProfileName,
    claim: &crate::profile::ProxyClaim,
    login: UnsavedLogin,
) -> Option<String> {
    use crate::profile::ProxyClaim;
    first_unsaved_proxy_login(active, login).then(|| match claim {
        // The config may name no proxy at all: only what is known is said.
        ProxyClaim::Unclassifiable => format!(
            "Claude Code signed in while '{active}' was active, but clauth can't read its \
             config, so it did not save that login into '{active}'. Fix its config.toml, or run \
             `clauth login <name>` with a new name to keep it"
        ),
        ProxyClaim::None | ProxyClaim::Account(_) | ProxyClaim::Unreadable => format!(
            "Claude Code signed in while proxy account '{active}' was active; clauth did not \
             save that login into '{active}'. To keep it as an account, run `clauth login <name>` \
             with a new name"
        ),
    })
}

/// The not-saved warning for the macOS bare Keychain item's `login`, owned by
/// proxy account `owner`, under [`unsaved_proxy_login_warning`]'s memo: its
/// own sentence while `owner` is the active account, else one that names no
/// active account.
#[cfg_attr(
    not(target_os = "macos"),
    allow(
        dead_code,
        reason = "the callers are the macOS item writers and daemon leg; the rule is pinned on every platform"
    )
)]
pub(crate) fn unsaved_bare_item_warning(
    owner: &ProfileName,
    active: Option<&ProfileName>,
    login: UnsavedLogin,
) -> Option<String> {
    if active == Some(owner) {
        let claim = crate::profile::stored_proxy_claim_failing_closed(owner);
        return unsaved_proxy_login_warning(owner, &claim, login);
    }
    first_unsaved_proxy_login(owner, login).then(|| {
        format!(
            "Claude Code's Keychain login for proxy account '{owner}' was not saved into \
             '{owner}'. To keep it as an account, run `clauth login <name>` with a new name"
        )
    })
}

/// Whether `login` on proxy account `name` is not the one the last not-saved
/// warning went out for; either way it becomes that one.
fn first_unsaved_proxy_login(name: &ProfileName, login: UnsavedLogin) -> bool {
    first_for_login(&UNSAVED_PROXY_LOGIN_WARNED, name, login)
}

/// Whether the held switch-off's line for `login` on `name` has yet to go out;
/// either way it becomes the one that did.
pub(crate) fn first_switch_off_hold(name: &ProfileName, login: UnsavedLogin) -> bool {
    first_for_login(&SWITCH_OFF_HOLD_SAID, name, login)
}

/// Whether `login` on `name` is not the one `memo` holds; either way it
/// becomes that one.
fn first_for_login(memo: &LoginMemo, name: &ProfileName, login: UnsavedLogin) -> bool {
    let mut last = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seen = last
        .as_ref()
        .is_some_and(|(prior_name, prior)| prior_name == name && prior.same_login(&login));
    *last = Some((name.clone(), login));
    !seen
}

/// Save live `.credentials.json` into the active profile. No-op on divergence
/// (would silently overwrite stored identity); divergence is resolved via
/// `force_snapshot_active_credentials` after user confirmation. First-login
/// on a credential-less profile is adopted instead, except on a proxy account
/// ([`adopt_skips_proxy_account`]), which logs the not-saved warning.
pub(crate) fn snapshot_active_credentials(
    config: &mut AppConfig,
) -> Result<SnapshotOutcome, crate::actions::InstallFailed> {
    // The adopt's error carries the sink's outcome, so a caller whose install
    // landed before the relink failed still owes it the lookup. Held out of
    // the closure's own anyhow chain, where the typed error would flatten.
    let mut adopted: Option<crate::actions::InstallFailed> = None;
    let mut installed = crate::actions::InstallStatus::default();
    let result = with_state_lock(|held| {
        let Some(active) = config.state.active_profile.as_ref().cloned() else {
            return Ok(SnapshotOutcome::default());
        };
        // The live link points at the active profile's torn store: reading
        // through it would fail the snapshot (and the switch riding on it)
        // over bytes the torn-store notice already named. Skip only then; a
        // detached live file is left to the caller's divergence handling (the
        // CLI reconcile captures it).
        if active_unreadable_store_is_linked(config)? {
            return Ok(SnapshotOutcome::default());
        }
        if matches!(classify_credentials_link(&active)?, LinkState::Diverged) {
            if is_first_login(&active)? {
                let (outcome, claim) = match adopt_first_login(config, &active) {
                    Ok(adopted) => adopted,
                    Err(failed) => {
                        adopted = Some(failed);
                        return Ok(SnapshotOutcome::default());
                    }
                };
                if let Some(claim) = claim
                    && let Some(warning) =
                        unsaved_proxy_login_warning(&active, &claim, UnsavedLogin::live())
                {
                    let prefix = crate::logline::role(crate::logline::stamped());
                    logline!("{prefix}: {warning}");
                }
                return Ok(outcome);
            }
            return Ok(SnapshotOutcome::default());
        }
        snapshot_active_credentials_unchecked(config, &active, held, false, &mut installed)
    });
    match (result, adopted) {
        (Err(error), _) => Err(crate::actions::InstallFailed {
            error,
            install: installed,
        }),
        (Ok(outcome), None) => Ok(outcome),
        (Ok(_), Some(failed)) => Err(failed),
    }
}

/// Store the live `.credentials.json` into the profile then replace it with a
/// symlink. Must only be called after `is_first_login` returns true. An unread
/// item refuses before the store moves: a store holding the login reads as no
/// first login, and the relink would never run again.
///
/// The store write is checked rather than assumed: its sink writes nothing when
/// `active` names a profile the config does not carry, and this is the one
/// caller that would then relink a profile with no install source. On macOS that
/// forcing relink signs the Keychain out, so a silent no-op here would delete a
/// genuine Claude Code login from BOTH the live file and the Keychain, having
/// captured it into neither. Refusing costs an adopt; the alternative costs the
/// login.
///
/// An account with a proxy claim adopts nothing and writes nothing: the answer
/// is that claim ([`proxy_claim_skipping_adopt`]), read under this hold, for
/// the caller's [`unsaved_proxy_login_warning`]. The proxy record's writers
/// take this flock, so a lock-free read before the call cannot stand in for it.
/// Returns the sink's outcome (a default one when the adopt skipped) beside
/// the proxy claim (`None` once the adopt ran).
pub(crate) fn adopt_first_login(
    config: &mut AppConfig,
    active: &ProfileName,
) -> Result<(SnapshotOutcome, Option<crate::profile::ProxyClaim>), crate::actions::InstallFailed> {
    let mut installed = crate::actions::InstallStatus::default();
    let result = with_state_lock(|held| {
        // Re-verified under the same hold the snapshot sink runs in: the
        // startup cascade checks the predicate unlocked, and a switch landing
        // in between must not be overwritten by a boot adopt.
        anyhow::ensure!(
            is_first_login(active)?,
            "refusing to adopt for '{active}': the live login is no longer a first login"
        );
        if let Some(claim) = proxy_claim_skipping_adopt(active) {
            return Ok((SnapshotOutcome::default(), Some(claim)));
        }
        #[cfg(target_os = "macos")]
        if crate::keychain::enabled() {
            crate::keychain::refuse_unread_bare_item()?;
        }
        let outcome =
            snapshot_active_credentials_unchecked(config, active, held, true, &mut installed)?;
        // The sink ran: record what it installed before the relink can fail,
        // so the caller's error path still anchors the adopted login.
        installed = crate::actions::InstallStatus {
            unproven: outcome.unproven,
            account: Some(active.clone()),
            failed: None,
        };
        anyhow::ensure!(
            install_source_path(active)?.exists(),
            "refusing to relink '{active}': the live login was not captured into it"
        );
        force_link_profile_credentials(active)?;
        Ok((outcome, None))
    });
    match result {
        Ok(adopted) => Ok(adopted),
        Err(error) => Err(crate::actions::InstallFailed {
            error,
            install: installed,
        }),
    }
}

/// What a snapshot's capture made of the profile's OAuth identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SnapshotOutcome {
    /// Whether the OAuth half's stored identity changed, so a caller can
    /// expire the `/profile` clock only when it did.
    pub(crate) oauth_changed: bool,
    /// An OAuth login was installed with no memo proof for its own access
    /// token: the identity memo held nothing for it at commit time. False
    /// when the capture wrote nothing, when no login was installed, or when
    /// the memo proved the anchor. The sink never states a lookup failure —
    /// a surface says so only off a lookup result it holds itself; this flag
    /// names the install the next usage check's `/profile` ride-along
    /// re-anchors (an unproven install reads lapsed and pulls).
    pub(crate) unproven: bool,
}

fn snapshot_active_credentials_unchecked(
    config: &mut AppConfig,
    active: &ProfileName,
    held: &StateLockHeld,
    remove_anchor: bool,
    installed: &mut crate::actions::InstallStatus,
) -> Result<SnapshotOutcome> {
    // CLA-SPLIT: a profile whose live slot holds its static session token carries
    // nothing to snapshot, and capturing the live file into `profile.credentials`
    // would clobber the clauth-private usage OAuth pair. The guard lives at this
    // shared sink so every caller is covered: both the divergence-modal
    // "overwrite" and the CLI reconciled switch reach here via
    // `force_snapshot_active_credentials`. `adopt_first_login` never hits it for
    // a session-token profile (the install source exists, so `is_first_login` is
    // false), so the guard is a safe no-op on that path.
    //
    // The login stays out, but the keys beside it are this account's: with
    // `preserve_non_login_keys` on, whatever Claude Code saved beside the static
    // token in the live file (a `/design-login`) is synced into the sidecar,
    // which is the switch-away half of per-account preservation. Only when the
    // live login IS the sidecar's ([`sync_live_extra_into`]).
    if has_session_token(active) {
        sync_live_extra_into_install_source(active);
        return Ok(SnapshotOutcome::default());
    }
    // Fresh, not just the in-memory active marker: the active profile may have
    // been deleted or renamed out-of-process since this caller's config was
    // loaded (a daemon switch/switch-off holds a stale config between reloads).
    // A write would recreate the deleted directory, so consult the on-disk
    // list before writing. Callers run this under the state flock, so the read
    // is stable.
    if !crate::profile::is_configured(active)? {
        return Ok(SnapshotOutcome::default());
    }
    // The live login is the account disk names active: a caller whose copy
    // predates a peer's switch would capture the peer's account's login into
    // `active`'s store, two profiles then holding one single-use chain.
    if crate::profile::load_app_state()?.active_profile.as_ref() != Some(active) {
        return Ok(SnapshotOutcome::default());
    }
    let credentials = read_claude_credentials()?;
    // Only a real live login is captured. A logged-out shell (blank tokens) OR an
    // absent live file (a TOCTOU delete in the modal-confirm window, or a
    // dangling symlink) is not a login; persisting either would overwrite the
    // stored chain with blanks or nothing. This shared sink is the last gate
    // before every force-capture caller writes (modal Overwrite, CLI reconciled
    // switch, reconcile_startup's default_divergence, adopt), so the invariant
    // belongs here, not in each caller.
    let Some(credentials) = credentials else {
        return Ok(SnapshotOutcome::default());
    };
    if live_login_is_empty(&credentials) {
        return Ok(SnapshotOutcome::default());
    }
    // A live login another account already stores is saved: capture nothing
    // (no forget either), so the switch or answer riding on this goes on and
    // the chain stays in its one store. Asked under the caller's hold, before
    // the forget below.
    if crate::profile::chain_holder_elsewhere(
        &profile_dir(active)?.join("credentials.json"),
        &credentials,
    )?
    .is_some()
    {
        return Ok(SnapshotOutcome::default());
    }
    // A disk-read login proves no uuid by itself: an account its entry looked
    // up before this hold (the identity memo, keyed by this exact token, so a
    // login that moved since proves nothing) anchors it, and anything else
    // moves an anchored profile's identity (an unproven re-login forgets
    // once). The non-force LinkedTo snapshot's bytes are the store's own, so
    // nothing is forgotten.
    let proven = remove_anchor
        .then(|| credentials.access_token())
        .flatten()
        .and_then(crate::usage::memoized_account);
    // The install is unproven when the memo held no proof for the installed
    // access token: a lookup that never ran, one still running, and one that
    // failed all read the same here. The sink states no failure — the next
    // usage check's `/profile` ride-along anchors the install (an unproven
    // install reads lapsed and pulls).
    let unproven = remove_anchor
        && proven.is_none()
        && credentials
            .access_token()
            .is_some_and(|t| !t.trim().is_empty());
    let plan = remove_anchor.then(|| {
        let before = read_before_identities(active);
        let after_oauth = OAuthIdentity::for_values(proven.as_ref(), credentials.access_token());
        // A hybrid's delegates still run on the key, so its throughput record
        // survives; a pure OAuth spawn's record follows the login's identity.
        let after_throughput = throughput_identity(
            &after_oauth,
            before.base_url.as_deref(),
            before.api_key.as_deref(),
            before.env_token.as_deref(),
        );
        let plan = ForgetPlan {
            oauth: oauth_changed(&before.oauth, &after_oauth),
            throughput: before.throughput != after_throughput,
            ..ForgetPlan::default()
        };
        forget_disk_plan(active, plan);
        // A proven same account keeps its anchor through the store write (the
        // seed below rewrites it in place); every other install removes it
        // first, and the error arm re-seeds a proven account once the store
        // holds its login. A failed store write leaves the profile unanchored,
        // never on the displaced account.
        let same_account = proven
            .as_ref()
            .is_some_and(|uuid| before.oauth.anchor.as_deref() == Some(uuid.as_str()));
        if !same_account {
            crate::profile_cache::remove_profile_cache(
                active,
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            );
        }
        crate::oauth::retire_unreadable_spent_record(active);
        plan
    });
    // The login lands on the profile re-read off disk: the caller's copy can
    // predate a peer's edit to any other field of this account, or predate the
    // account itself (a peer created and switched to it), which must not cost
    // the login.
    let landing_token = credentials.access_token().map(str::to_string);
    let stored = match update_profile_login(active, credentials, held) {
        Ok(stored) => stored,
        Err(error) => {
            // credentials.json is written before config.toml: a failure after
            // the store write still installed this login.
            if remove_anchor
                && landing_token
                    .as_deref()
                    .is_some_and(|token| crate::profile::stored_token_matches(active, token))
            {
                *installed = crate::actions::InstallStatus {
                    unproven,
                    account: Some(active.clone()),
                    failed: None,
                };
                if let Some(uuid) = &proven {
                    crate::usage::seed_login_anchor(active, Some(uuid));
                }
            }
            return Err(error);
        }
    };
    let Some(stored) = stored else {
        return Ok(SnapshotOutcome::default());
    };
    if let Some(uuid) = &proven {
        crate::usage::seed_login_anchor(active, Some(uuid));
    }
    if let Some(profile) = config.find_mut(active) {
        profile.set_credentials(Some(stored), held);
    }
    let oauth_changed = match plan {
        Some(plan) => {
            note_forget_plan(active, plan);
            plan.oauth
        }
        None => false,
    };
    // The capture above models the login alone, so a key only the live
    // file holds (a `/design-login`) would be dropped here and gone with
    // the relink that follows: sync it into the store the login was just
    // captured into.
    sync_live_extra_into_install_source(active);
    Ok(SnapshotOutcome {
        oauth_changed,
        unproven,
    })
}

/// With `preserve_non_login_keys` on, sync the live file's non-login keys into
/// `name`'s install source ([`sync_live_extra_into`]): the store the live login
/// is `name`'s own in, the sidecar while it holds a long-lived login and
/// `credentials.json` otherwise. A mis-filled sidecar is never the install
/// source, so nothing is written into that evidence. The snapshot sink's sync,
/// and the save every sidecar writer makes under the state flock before it
/// replaces or removes the login the live file was written beside (a re-mint,
/// a rolling stamp, a restore, a heal, a clear), after which no sync matches
/// that file again. Infallible like the rest of the preservation, so a path
/// that cannot resolve costs the keys, never the switch or write it runs for.
pub(crate) fn sync_live_extra_into_install_source(name: &ProfileName) {
    if !preserve_non_login_keys() {
        return;
    }
    if let (Ok(link), Ok(store)) = (claude_credentials_path(), install_source_path(name)) {
        sync_live_extra_best_effort(&link, &store);
    }
}

/// Snapshot the live `.credentials.json` into the active profile unconditionally.
pub(crate) fn force_snapshot_active_credentials(
    config: &mut AppConfig,
) -> Result<SnapshotOutcome, crate::actions::InstallFailed> {
    let mut installed = crate::actions::InstallStatus::default();
    let result = with_state_lock(|held| {
        let Some(active) = config.state.active_profile.as_ref().cloned() else {
            return Ok(SnapshotOutcome::default());
        };
        // The snapshot reads the live login off disk, so its uuid is unproven:
        // the shared sink keeps a memo-proven same account's anchor through
        // the store write and removes only an unproven install's.
        snapshot_active_credentials_unchecked(config, &active, held, true, &mut installed)
    });
    result.map_err(|error| crate::actions::InstallFailed {
        error,
        install: installed,
    })
}

/// Re-link `.credentials.json` to `name`'s stored credentials, overwriting the live path.
pub(crate) fn force_link_profile_credentials(name: &ProfileName) -> Result<()> {
    force_link_after_login(name, None)
}

/// [`force_link_profile_credentials`] after a re-login that replaced
/// `replaced`: what the live slots held beside it stays with the account.
pub(crate) fn force_link_after_login(
    name: &ProfileName,
    replaced: Option<&ReplacedLogin>,
) -> Result<()> {
    with_state_lock(|_held| {
        let link = claude_credentials_path()?;
        let target = install_source_path(name)?;
        // One linkability decision for both layers, as in
        // `link_profile_credentials`.
        let linkable = linkable_install_source(&target);
        // One load for both layers, as in `link_profile_credentials`.
        let preserve = preserve_non_login_keys();
        let live_unreadable = live_link_is_unreadable(&link);
        if link.symlink_metadata().is_ok() {
            // A relink of the account the live login already belongs to (an
            // adopt, a re-capture of the active profile) keeps what the live
            // file holds beside the login; a switch's live login is the
            // outgoing account's, which the snapshot sink synced before this.
            if preserve && !live_unreadable {
                sync_live_extra_for_relink(&link, &target, replaced);
            }
            // Preserve the live MCP-server logins onto the incoming profile
            // before the swap, so switching accounts keeps them intact.
            if !live_unreadable {
                carry_live_extra_best_effort(&link, &target, name, preserve);
            }
        }
        // macOS: make the switch real, since Claude Code reads the Keychain.
        // `SignOut` because this is the FORCING relink, which every switch path
        // takes: the caller has decided this profile's credentials are what the
        // live slot holds, so a profile storing none must stop the item serving
        // the account the switch just left. Before the link, never after: see
        // [`keychain_mirror_source`].
        #[cfg(target_os = "macos")]
        if crate::keychain::enabled()
            && keychain_mirror_source(
                &target,
                linkable,
                AbsentSource::SignOut,
                preserve,
                None,
                replaced,
            )? == ItemWrite::Refused
        {
            return Err(bare_item_changed_refusal(bare_item_writer()));
        }
        if linkable {
            keep_repoint_visible(&link, &target, name)?;
            publish_credential_link(&link, &target)?;
        } else if link.symlink_metadata().is_ok() {
            std::fs::remove_file(&link).context("failed to remove .credentials.json")?;
        }
        Ok(())
    })
}

/// Keep a repoint of `.credentials.json` visible to the Claude Code sessions
/// already running on it.
///
/// Claude Code re-reads its login only when the mtime of what the link resolves
/// to is not EQUAL to the one it memoized at its last request (see
/// `runtime::touch_store`). The per-session swap moves the incoming store's
/// mtime before it repoints; the global relinks did not, so a switch onto a
/// store carrying a session's memoized mtime moved the link, reported success,
/// and left that session on the account it had just been switched off.
///
/// The two stores' current mtimes cannot tell that case apart: a session idle
/// across a write to the outgoing store still holds the value it saw before the
/// write, and the incoming store can carry it while the two current mtimes
/// differ. So every relink onto a DIFFERENT store is stamped, as the swap
/// stamps every move. A relink onto the same store and a first link (a live
/// path that resolves to nothing yet) are left as they were. The stamp is the
/// swap's own ([`crate::runtime::stamp_store`], receipt included), keyed the
/// way a swap keys it: a legacy `.pending` sidecar beside the incoming store,
/// which a stamp ahead of it would discard, is landed by a `load_profile`
/// first. Only then, unlike the swap, which refuses an unreadable profile
/// before it gets here: the relinks also serve an account whose `config.toml`
/// cannot be read (the TUI's divergence overwrite relinks one on purpose), and
/// that load would fail them.
///
/// Runs after the Keychain mirror and before the repoint. A failed load or
/// stamp fails the relink with the link unmoved; on macOS the Keychain item
/// has already moved to the incoming account by then.
fn keep_repoint_visible(link: &Path, target: &Path, name: &ProfileName) -> Result<()> {
    let (Ok(live), Ok(incoming)) = (
        crate::canonical::identity(link),
        crate::canonical::identity(target),
    ) else {
        return Ok(());
    };
    if live == incoming {
        return Ok(());
    }
    // The outgoing store's mtime, as the swap passes it: what a session that
    // read it last memoized, for the stamp's coarse-tick fallback.
    let outgoing = std::fs::metadata(&live)
        .ok()
        .and_then(|m| m.modified().ok());
    if crate::profile::rotation_staged_beside(target) {
        crate::profile::load_profile(name)?;
    }
    crate::runtime::stamp_store(name, target, outgoing)
}

/// Replace the symlink at `.credentials.json` with a regular file (same bytes).
/// No-op if already a regular file or absent. Prevents CC writes from bleeding
/// into the profile's storage after the user disowns the active profile.
pub(crate) fn detach_credentials_link() -> Result<()> {
    with_state_lock(|_held| {
        let path = claude_credentials_path()?;
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(());
        };
        if !meta.file_type().is_symlink() {
            return Ok(());
        }
        // No unlink first: `atomic_write_600` publishes through a staging
        // sibling and a rename, and a rename REPLACES a symlink destination
        // rather than following it. Unlinking beforehand only opened a window
        // where a failed write left the path with nothing in it.
        let content =
            std::fs::read(&path).context("failed to read .credentials.json before detach")?;
        atomic_write_600(&path, content).context("failed to write detached .credentials.json")?;
        Ok(())
    })
}

/// Remove the live `.credentials.json` path outright, leaving no live file.
/// Only a failed first-account create's undo calls this, and only when the
/// bare Keychain item already holds the login the link's source holds, so the
/// live slot loses nothing: the item is what Claude Code reads. No-op when
/// the path is already absent.
#[cfg(target_os = "macos")]
pub(crate) fn remove_credentials_link() -> Result<()> {
    with_state_lock(|_held| {
        let path = claude_credentials_path()?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("failed to remove .credentials.json"),
        }
    })
}

/// Whether a failed first-account create's undo may remove the live link it
/// published instead of detaching it: the live path was absent before the
/// create (a detach would invent a plaintext live file that reads as a
/// foreign login after Claude Code's next refresh and refuses every capture),
/// the path is still the create's link, and the bare item holds the login the
/// link's source holds ([`bare_item_holds_store_login`]), so removing the link
/// strands nothing — the item serves that login. Every other case answers
/// `false` and the undo keeps the detach: a live file that predates the
/// create, a Keychain-disabled run, an item read that failed, an item holding
/// no login or another login, an unreadable or unparseable store.
#[cfg(target_os = "macos")]
pub(crate) fn undo_may_remove_live_link(live_was_absent: bool, source: &Path) -> bool {
    if !live_was_absent {
        return false;
    }
    // Only the link this create published is the undo's to remove: anything
    // else there now is someone else's write, which the detach preserves.
    if !claude_credentials_path()
        .is_ok_and(|path| std::fs::read_link(path).is_ok_and(|target| target == source))
    {
        return false;
    }
    bare_item_holds_store_login(source)
}

/// Whether the bare item holds the login the store at `source` holds, by the
/// [`bare_item_login_tier`] compare the install guard uses. `false` on a
/// Keychain-disabled run, a failed item read, an item holding no login, and an
/// unreadable or unparseable store. Reads the item through the plain
/// deadline-bounded read, never [`read_bare_keychain_item`]: a failed create
/// asks under the state-flock hold, where no Keychain budget scope may open.
#[cfg(target_os = "macos")]
pub(crate) fn bare_item_holds_store_login(source: &Path) -> bool {
    if !crate::keychain::enabled() {
        return false;
    }
    let Some(item) = crate::keychain::read_blob_for_service(CLAUDE_KEYCHAIN_SERVICE)
        .ok()
        .flatten()
    else {
        return false;
    };
    let Some(tier) = bare_item_login_tier(&item) else {
        return false;
    };
    let Some(store) = std::fs::read(source)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return false;
    };
    store_holds_login_tier(&store, tier)
}

#[cfg(test)]
#[path = "../tests/inline/claude.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "../tests/inline/claude_bare_item.rs"]
mod bare_item_tests;
