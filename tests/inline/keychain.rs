//! KC-1 — Keychain read/write/delete round-trip. Uses a **throwaway service name**
//! unique to this process; it never touches the real `Claude Code-credentials`
//! item. The fourteen `#[ignore]`d tests in this file (KC-1's round-trip and
//! siblings legs, KC-3, KC-4, KC-5, KC-9, KC-10, KC-11, KC-12, KC-13 the census
//! round-trip, KC-14 the census budget window, and the three bare-item legs at
//! the end) are the only ones
//! that drive the real macOS Keychain (via the `/usr/bin/security` CLI the
//! shipped write/delete path uses), so each is `#[ignore]`d: they still mutate
//! the login Keychain (create + delete throwaway items) as a side effect. Run
//! them on demand instead:
//!     cargo test keychain -- --ignored
//! All other credential/divergence tests stay on the file model
//! (`keychain::enabled()` is false under `cfg(test)` unless a test arms the
//! in-memory `FakeKeychain` on its own thread), so `cargo test` never touches
//! the Keychain.

use super::fake::FakeKeychain;
use super::{
    Keep, PutTransport, SECURITY_ARGV_VALUE_MAX, SECURITY_BIN, SECURITY_STDIN_LINE_MAX, SecurityOp,
    UnparseableItem, VerifyOutcome, WriteDisposition, account, add_generic_password_line,
    carried_raw, census_namespaced_items, classified_exit, delete_at, disposition_verdict,
    dump_keychain, keychain_service_for_config_dir, login_blob_is_ours, login_values_equal,
    merge_and_put_at, merge_and_put_reporting_at, merge_write, merged_blob, put_blob_at,
    put_transport, quarantine_path, quarantine_tail, read_blob_at, run_with_deadline,
    salvage_delete_namespaced_item, security_deadline, security_error, security_quote, sign_out_at,
    sign_out_unless_at, verify_outcome, write_disposition,
};
use crate::logline::LogLines;
use crate::profile::{AppConfig, ClaudeCredentials, OAuthToken, ProfileName};
use crate::testutil::{EndpointSandbox, EnvPin, HomeSandbox};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn sample_creds(access: &str, refresh: &str) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(refresh.to_string()),
            expires_at: Some(1_900_000_000_000),
            scopes: Some(vec![
                "user:inference".to_string(),
                "user:profile".to_string(),
            ]),
            subscription_type: Some("max".to_string()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// The login block of whatever the item holds, parsed back into the typed shape.
/// The item itself is a raw object with sibling keys beside the login, so the
/// read stays untyped and only this assertion narrows.
fn read_login(service: &str, account: &str) -> Option<OAuthToken> {
    let blob = read_blob_at(service, account).expect("read")?;
    serde_json::from_value::<ClaudeCredentials>(blob)
        .expect("the item holds a Claude credentials object")
        .claude_ai_oauth
}

/// Write `creds` as the whole item, the way a store file with no siblings would.
fn put_login(service: &str, account: &str, creds: &ClaudeCredentials, keep: Keep) {
    let login = serde_json::to_value(creds).expect("serialize");
    merge_and_put_at(service, account, &login, keep).expect("write");
}

/// Deletes `(service, account)` on drop — panic-safe cleanup for the
/// `#[ignore]`d real-Keychain tests, whose trailing `delete_at` otherwise
/// leaks the throwaway item when an assert panics mid-test. One guard covers
/// both tests' services; idempotent, so it is a no-op after a clean run's own
/// delete.
struct ThrowawayItem {
    service: String,
    account: &'static str,
}

impl Drop for ThrowawayItem {
    fn drop(&mut self) {
        if let Err(e) = delete_at(&self.service, self.account) {
            eprintln!("clauth-test: cleaning up {} failed: {e:#}", self.service);
        }
    }
}

#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn keychain_round_trip_on_temp_service() {
    let service = format!("clauth-test-{}", std::process::id());
    let account = "clauth-test-account";
    let _throwaway = ThrowawayItem {
        service: service.clone(),
        account: "clauth-test-account",
    };

    // Clean slate — delete is idempotent, read of an absent item is None.
    delete_at(&service, account).expect("pre-clean delete is idempotent");
    assert!(
        read_blob_at(&service, account)
            .expect("read absent")
            .is_none(),
        "temp service should start empty"
    );

    // Write, then read back the same tokens.
    let creds = sample_creds("sk-ant-oat01-TESTACCESS", "sk-ant-ort01-TESTREFRESH");
    put_login(&service, account, &creds, Keep::CarriedOnly);
    let oauth = read_login(&service, account).expect("oauth block round-trips");
    assert_eq!(oauth.access_token, "sk-ant-oat01-TESTACCESS");
    assert_eq!(
        oauth.refresh_token.as_deref(),
        Some("sk-ant-ort01-TESTREFRESH")
    );
    assert_eq!(oauth.subscription_type.as_deref(), Some("max"));

    // add-generic-password -U is add-or-update: a second write replaces in place.
    let updated = sample_creds("sk-ant-oat01-ROTATED", "sk-ant-ort01-ROTATED");
    put_login(&service, account, &updated, Keep::CarriedOnly);
    let rotated = read_login(&service, account).expect("oauth");
    assert_eq!(rotated.access_token, "sk-ant-oat01-ROTATED");

    // Hostile-content write via `security -i`: spaces, double quotes, and
    // backslashes in the secret must round-trip byte-identical through the
    // security_quote escaping (no real token looks like this; the point is
    // that the -i tokenizer can never mangle one that does).
    let hostile = sample_creds(r#"sk with spaces "quoted" back\slash"#, "rt-plain");
    put_login(&service, account, &hostile, Keep::CarriedOnly);
    let echoed = read_login(&service, account).expect("oauth");
    assert_eq!(echoed.access_token, r#"sk with spaces "quoted" back\slash"#);

    // Delete → absent; delete again is still Ok (idempotent).
    delete_at(&service, account).expect("delete");
    assert!(
        read_blob_at(&service, account)
            .expect("read after delete")
            .is_none()
    );
    delete_at(&service, account).expect("second delete idempotent");
}

/// The read-modify-write, end to end against a real Keychain item: the sibling
/// blocks Claude Code parks beside its login survive a write that models the
/// login alone, and which of them survive is the [`Keep`] the caller passed.
/// The pure merge is pinned on every platform through the helpers it routes to
/// (`tests/inline/claude.rs`); what only a Keychain can prove is that the read
/// leg reaches the item that the write leg just replaced.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn keychain_write_keeps_the_siblings_its_keep_allows() {
    let service = format!("clauth-test-merge-{}", std::process::id());
    let account = "clauth-test-account";
    let _throwaway = ThrowawayItem {
        service: service.clone(),
        account: "clauth-test-account",
    };
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    // Claude Code's own item shape: one object, login plus siblings.
    let seeded = serde_json::json!({
        "claudeAiOauth": { "accessToken": "sk-ant-oat01-OUTGOING" },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
        "organizationUuid": "org-outgoing"
    });
    put_blob_at(&service, account, &seeded).expect("seed");

    // A switch: the incoming account's login, carrying only what belongs to no
    // account. The outgoing org id must not follow the login it was minted with.
    put_login(
        &service,
        account,
        &sample_creds("sk-ant-oat01-INCOMING", "sk-ant-ort01-INCOMING"),
        Keep::CarriedOnly,
    );
    let after_switch = read_blob_at(&service, account)
        .expect("read")
        .expect("present");
    assert_eq!(
        after_switch["claudeAiOauth"]["accessToken"], "sk-ant-oat01-INCOMING",
        "the switch installs the incoming login"
    );
    assert_eq!(
        after_switch["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP-server logins survive the -U replace"
    );
    assert!(
        after_switch.get("organizationUuid").is_none(),
        "the outgoing account's org id must not cross onto another login"
    );

    // A rotation of the same account: everything the item holds survives.
    put_blob_at(&service, account, &seeded).expect("re-seed");
    put_login(
        &service,
        account,
        &sample_creds("sk-ant-oat01-ROTATED", "sk-ant-ort01-ROTATED"),
        Keep::Everything,
    );
    let after_rotation = read_blob_at(&service, account)
        .expect("read")
        .expect("present");
    assert_eq!(
        after_rotation["claudeAiOauth"]["accessToken"], "sk-ant-oat01-ROTATED",
        "the rotation installs the fresh pair"
    );
    assert_eq!(
        after_rotation["organizationUuid"], "org-outgoing",
        "this account's own blocks stay put when only its token moved"
    );

    delete_at(&service, account).expect("delete");
}

// ── The merge itself (pure, no Keychain touched) ──────────────────────────────
//
// These pin WHICH rule each `Keep` routes to. The rules are pinned where they
// live (`claude::carry_live_extra_over`, `profile::preserve_extra_blocks`, both
// covered on every platform), but nothing there can catch the two arms being
// swapped here — and swapping them is exactly the defect this module exists to
// prevent, since `Keep::Everything` on a switch carries the outgoing account's
// org id and device token onto the incoming account's login.

fn item(login: &str) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": { "accessToken": login },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } },
        "organizationUuid": "org-outgoing"
    })
}

#[test]
fn merged_blob_carries_only_the_allowlist_onto_a_different_login() {
    let incoming = serde_json::json!({ "claudeAiOauth": { "accessToken": "incoming" } });

    let merged = merged_blob(&incoming, Some(&item("outgoing")), Keep::CarriedOnly);

    assert_eq!(merged["claudeAiOauth"]["accessToken"], "incoming");
    assert_eq!(merged["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
    assert!(
        merged.get("organizationUuid").is_none(),
        "an account-scoped key must not cross onto another account's login"
    );
}

#[test]
fn merged_blob_keeps_everything_when_the_login_is_unchanged() {
    let incoming = serde_json::json!({ "claudeAiOauth": { "accessToken": "same" } });

    let merged = merged_blob(&incoming, Some(&item("same")), Keep::CarriedOnly);

    assert_eq!(
        merged["organizationUuid"], "org-outgoing",
        "a relink installing the login the item already holds cannot have changed account, \
         so its own blocks stay"
    );
    assert_eq!(merged["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
}

/// Claude Code's logged-out shell is a login block with the tokens blanked, and
/// two accounts' shells are equal to each other, so key equality alone would
/// read them as one login and carry the other account's blocks across. The
/// crate draws this line the same way twice already (`classify_link_at`, and the
/// link guard's "two blanks are two logged-out shells, never a match").
#[test]
fn merged_blob_treats_two_logged_out_shells_as_different_logins() {
    let shell = serde_json::json!({ "accessToken": "", "refreshToken": "", "expiresAt": 0 });
    let incoming = serde_json::json!({ "claudeAiOauth": shell });
    let existing = serde_json::json!({
        "claudeAiOauth": shell,
        "organizationUuid": "org-someone-else"
    });

    let merged = merged_blob(&incoming, Some(&existing), Keep::CarriedOnly);

    assert!(
        merged.get("organizationUuid").is_none(),
        "a blank login matching a blank login is two shells, not one account"
    );
}

#[test]
fn merged_blob_under_a_rotation_keeps_the_accounts_own_blocks() {
    let rotated = serde_json::json!({ "claudeAiOauth": { "accessToken": "rotated" } });

    let merged = merged_blob(&rotated, Some(&item("pre-rotation")), Keep::Everything);

    assert_eq!(merged["claudeAiOauth"]["accessToken"], "rotated");
    assert_eq!(merged["organizationUuid"], "org-outgoing");
    assert_eq!(merged["mcpOAuth"]["linear"]["accessToken"], "mock-linear");
}

// The CLA-SPLIT foreign gate's recognition rule (the pure core of
// `item_login_state`): `Keep::Everything` preserves the item's sibling
// blocks, so the item's login must be one clauth put there BEFORE a split
// mirror runs. A rolling bearer changes on every stamp, so "ours" is decided
// by recognition against the bearers the caller wrote or is replacing — never
// against the incoming login alone, which a re-stamp replaces by design.

#[test]
fn login_blob_is_ours_accepts_an_absent_item_and_a_blank_shell() {
    assert!(login_blob_is_ours(None, &["previous"]));
    let shell = serde_json::json!({ "claudeAiOauth": { "accessToken": "" } });
    assert!(login_blob_is_ours(Some(&shell), &["previous"]));
    let no_login = serde_json::json!({ "mcpOAuth": {} });
    assert!(login_blob_is_ours(Some(&no_login), &["previous"]));
}

#[test]
fn login_blob_is_ours_recognizes_the_bearer_being_replaced() {
    assert!(login_blob_is_ours(
        Some(&item("previous")),
        &["previous", "incoming"]
    ));
}

#[test]
fn login_blob_is_ours_refuses_a_login_clauth_never_wrote() {
    assert!(
        !login_blob_is_ours(Some(&item("someone-elses")), &["previous", "incoming"]),
        "an out-of-band `/login` as another account must never have its blocks preserved \
         under this account's bearer"
    );
    // No candidates at all (the arming rotation over a fresh profile): any
    // non-empty login in the item is foreign by recognition.
    assert!(!login_blob_is_ours(Some(&item("whatever")), &[]));
}

#[test]
fn merged_blob_over_an_absent_item_is_the_incoming_store() {
    let incoming = serde_json::json!({ "claudeAiOauth": { "accessToken": "first" } });

    for keep in [Keep::CarriedOnly, Keep::Everything] {
        assert_eq!(
            merged_blob(&incoming, None, keep),
            incoming,
            "the first write has nothing to merge with"
        );
    }
}

// ── Whether the merge writes at all (pure, no Keychain touched) ───────────────
//
// The skip is what keeps the daemon's and the TUI's per-tick relink from costing
// a `security` subprocess every tick, against a budget the whole lock hold
// shares. It had no test on any platform: `merged_blob_*` above pin WHAT a write
// would contain, and every one of them is satisfied whether or not the write
// happens.

#[test]
fn merge_write_skips_a_relink_that_reproduces_the_item() {
    // The daemon/TUI steady state: the active profile's own login, already
    // installed, relinked again on a tick.
    let installed = item("live");

    assert_eq!(
        merge_write(&installed, Some(&installed), Keep::CarriedOnly),
        None,
        "a relink installing exactly what the item holds must not spend a write"
    );
    assert_eq!(
        merge_write(&installed, Some(&installed), Keep::Everything),
        None,
        "and a rotation mirror that changed nothing must not either"
    );
}

/// The skip is keyed on the MERGED result, not on the incoming blob, so a store
/// that merely lacks the item's siblings still skips: the carry puts them back
/// and the two compare equal. Nothing here is a write clauth would want, and the
/// naive `incoming != existing` spelling would perform one on every tick.
#[test]
fn merge_write_skips_when_only_the_carry_closes_the_difference() {
    let login_only = serde_json::json!({ "claudeAiOauth": { "accessToken": "live" } });

    assert_eq!(
        merge_write(&login_only, Some(&item("live")), Keep::CarriedOnly),
        None,
        "the item's own siblings are carried back onto an identical login, so \
         the merge reproduces it"
    );
}

#[test]
fn merge_write_writes_whenever_the_merge_changes_the_item() {
    // A rotation: same account, fresh token.
    let rotated = serde_json::json!({ "claudeAiOauth": { "accessToken": "rotated" } });
    assert!(
        merge_write(&rotated, Some(&item("stale")), Keep::Everything).is_some(),
        "a fresh token must reach the item"
    );

    // A switch: a different login, and the outgoing account's org id has to GO.
    // The write is needed for a removal here, which is the case an
    // additions-only assertion would miss.
    let merged =
        merge_write(&rotated, Some(&item("outgoing")), Keep::CarriedOnly).expect("a switch writes");
    assert!(
        merged.get("organizationUuid").is_none(),
        "the write exists to drop the outgoing account's blocks, not only to add"
    );
}

/// A read that FAILED and was let on merges as `None`, which is
/// indistinguishable here from an absent item — and both must WRITE. Whether a
/// failed read is let on is the sink's call, above this one.
#[test]
fn merge_write_always_writes_when_it_could_not_read_the_item() {
    let installed = item("live");

    for keep in [Keep::CarriedOnly, Keep::Everything] {
        assert_eq!(
            merge_write(&installed, None, keep),
            Some(installed.clone()),
            "with nothing to compare against, the incoming store is written whole"
        );
    }
}

/// Two login blocks are equal ignoring null-valued keys, and only those: the
/// typed round trip a captured store goes through drops a null-valued key the
/// item's own block still holds. Everything else — a different token, a
/// missing key, a non-object block — keeps the plain equality.
#[test]
fn login_values_equal_ignores_only_null_valued_keys() {
    let null_subscription = serde_json::json!({
        "accessToken": "live",
        "subscriptionType": null,
        "scopes": null
    });
    let typed = serde_json::json!({ "accessToken": "live" });
    assert!(login_values_equal(&null_subscription, &typed));
    assert!(login_values_equal(&typed, &null_subscription));
    assert!(
        login_values_equal(
            &serde_json::json!({}),
            &serde_json::json!({ "subscriptionType": null })
        ),
        "null-only blocks are one block"
    );
    assert!(
        !login_values_equal(
            &serde_json::json!({ "accessToken": "live" }),
            &serde_json::json!({ "accessToken": "other" })
        ),
        "a real difference still differs"
    );
    assert!(
        !login_values_equal(
            &serde_json::json!({ "accessToken": "live" }),
            &serde_json::json!({ "accessToken": "live", "scopes": ["user:inference"] })
        ),
        "a dropped non-null key still differs"
    );
    // A non-object block keeps the plain equality: it has no keys to drop.
    assert!(login_values_equal(
        &serde_json::json!("live"),
        &serde_json::json!("live")
    ));
    assert!(!login_values_equal(
        &serde_json::json!("live"),
        &serde_json::json!("other")
    ));
    assert!(!login_values_equal(
        &serde_json::json!({}),
        &serde_json::json!("live")
    ));
}

/// The item's login block differing from the store's only by a null-valued
/// key is still the same login: the carry widens to everything, so the item's
/// own blocks survive the merge, while the store's typed block wins inside
/// the login itself.
#[test]
fn merged_blob_keeps_everything_when_only_a_null_key_differs() {
    let incoming = serde_json::json!({
        "claudeAiOauth": { "accessToken": "live", "refreshToken": "live-ref" }
    });
    let existing = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "live",
            "refreshToken": "live-ref",
            "subscriptionType": null
        },
        "organizationUuid": "org-outgoing",
        "designOauth": { "accessToken": "d-acc" }
    });

    let merged = merged_blob(&incoming, Some(&existing), Keep::CarriedOnly);

    assert_eq!(merged["organizationUuid"], "org-outgoing");
    assert_eq!(merged["designOauth"]["accessToken"], "d-acc");
    assert!(
        merged["claudeAiOauth"].get("subscriptionType").is_none(),
        "the login block the store carries wins inside the login"
    );
}

/// A blob that differs from the item only by null-valued login keys costs no
/// write: the widened merge's only remaining difference IS those keys, and a
/// write would change nothing the item serves. Any other difference still
/// writes.
#[test]
fn merge_write_skips_when_only_null_valued_login_keys_differ() {
    let incoming = serde_json::json!({
        "claudeAiOauth": { "accessToken": "live", "refreshToken": "live-ref" }
    });
    let existing = serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "live",
            "refreshToken": "live-ref",
            "subscriptionType": null
        },
        "organizationUuid": "org-outgoing"
    });

    assert_eq!(
        merge_write(&incoming, Some(&existing), Keep::CarriedOnly),
        None,
        "a null-only difference in the login block must not spend a write"
    );

    let rotated = serde_json::json!({
        "claudeAiOauth": { "accessToken": "live", "refreshToken": "live-ref2" }
    });
    assert!(
        merge_write(&rotated, Some(&existing), Keep::CarriedOnly).is_some(),
        "a rotated pair still writes"
    );
}

// ── TECH-3: `security` subprocess deadline (no Keychain touched) ───────────────
//
// Exercise `run_with_deadline` with benign stand-in commands (`sleep` / `true`)
// so the timeout-and-kill path is proven without a real `/usr/bin/security`
// invocation — these run in `cargo test` (unlike the #[ignore]d round-trip).

#[test]
fn keychain_timeout_kills_a_hung_command() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("30");
    let start = Instant::now();
    let result = run_with_deadline(cmd, Duration::from_millis(300), None);
    let elapsed = start.elapsed();

    assert!(
        result.is_err(),
        "a command outrunning its deadline must return an error"
    );
    assert!(
        result.unwrap_err().to_string().contains("deadline"),
        "the error should name the deadline"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "the child must be killed near the deadline (was {elapsed:?}), not left to run 30s"
    );
}

// ── B2: the pipes drain concurrently with the poll loop (no Keychain touched) ──
//
// `run_with_deadline` used to read the child's piped output only after exit, on
// the premise "security produces only a few bytes of output". Past the ~64 KiB
// pipe buffer that premise is false — the 512 KiB argv cap admits items whose
// every read legs the child into write() blocking: the child never exits, dies
// at the deadline, and the read fails (the merge read as `None` with NO
// quarantine bytes; the verify read as a +10 s stall into `Unverified`). Both
// pipes are now drained by reader threads started before the poll loop.

/// A child that writes more than the pipe buffer (~64 KiB) to stdout and exits
/// must complete with ALL its bytes, not die at the deadline on a full pipe.
/// Pre-drain, this exact child blocked on `write(2)`, never exited, and was
/// killed at the deadline — the B2 defect.
#[test]
fn a_child_pasting_the_stdout_pipe_buffer_completes_with_all_its_bytes() {
    use std::process::Command;
    use std::time::Duration;

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "head -c 100000 /dev/zero"]);
    let out = run_with_deadline(cmd, Duration::from_secs(5), None)
        .expect("a big-output child completes well inside its deadline");
    assert!(out.status.success(), "the child exits 0: {out:?}");
    assert_eq!(
        out.stdout.len(),
        100_000,
        "every byte the child wrote must come back, past the ~64 KiB pipe buffer"
    );
    assert!(
        out.stderr.is_empty(),
        "nothing was written to stderr: {out:?}"
    );
}

/// The stderr twin: a child pasting the stderr pipe buffer must complete with
/// all its bytes too — a full stderr pipe blocks the child exactly as a full
/// stdout one does.
#[test]
fn a_child_pasting_the_stderr_pipe_buffer_completes_with_all_its_bytes() {
    use std::process::Command;
    use std::time::Duration;

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "head -c 100000 /dev/zero >&2"]);
    let out = run_with_deadline(cmd, Duration::from_secs(5), None)
        .expect("a big-stderr child completes well inside its deadline");
    assert!(out.status.success(), "the child exits 0: {out:?}");
    assert_eq!(
        out.stderr.len(),
        100_000,
        "every byte the child wrote to stderr must come back"
    );
    assert!(
        out.stdout.is_empty(),
        "nothing was written to stdout: {out:?}"
    );
}

/// A spent hold budget clamps to zero, and nothing can run in zero time, so the
/// refusal happens before the spawn. That ordering is the point: the payload is
/// written to the child's stdin BEFORE the deadline loop starts, so spawning
/// anyway would hand the credential JSON to a process killed at the first poll.
///
/// `/bin/echo` would exit 0 instantly if it were ever spawned, so the error here
/// cannot have come from the child.
#[test]
fn a_spent_budget_refuses_before_spawning_anything() {
    use std::process::Command;
    use std::time::Duration;

    let err = run_with_deadline(
        Command::new("/bin/echo"),
        Duration::ZERO,
        Some("pretend-credential-json\n"),
    )
    .expect_err("a spent budget must refuse, and /bin/echo would have succeeded");

    let msg = format!("{err:#}");
    assert!(
        msg.contains("budget is already spent"),
        "the refusal must name the budget rather than read as a timeout: {msg}"
    );
    assert!(
        !msg.contains("pretend-credential-json"),
        "the payload must never reach the error text: {msg}"
    );
}

#[test]
fn keychain_deadline_returns_output_for_a_fast_command() {
    use std::process::Command;
    use std::time::Duration;

    let cmd = Command::new("/usr/bin/true");
    let out = run_with_deadline(cmd, Duration::from_secs(5), None).expect("fast command succeeds");
    assert!(out.status.success(), "`true` exits 0 within the deadline");
}

// ── `security -i` plumbing: stdin transport + line quoting (no Keychain) ──────

#[test]
fn deadline_feeds_stdin_payload_and_closes_the_pipe() {
    use std::process::Command;
    use std::time::Duration;

    // `cat` exits only when stdin reaches EOF — proves the payload is written
    // AND the pipe is closed (a leaked handle would hang until the deadline).
    let cmd = Command::new("/bin/cat");
    let out = run_with_deadline(cmd, Duration::from_secs(5), Some("payload {\"a b\"}\n"))
        .expect("cat echoes stdin and exits on EOF");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "payload {\"a b\"}\n");
}

#[test]
fn security_quote_escapes_quotes_backslashes_and_wraps() {
    assert_eq!(security_quote("plain").expect("quote"), "\"plain\"");
    assert_eq!(
        security_quote(r#"{"k": "a b"}"#).expect("quote"),
        r#""{\"k\": \"a b\"}""#
    );
    assert_eq!(
        security_quote(r"back\slash").expect("quote"),
        r#""back\\slash""#
    );
}

#[test]
fn security_quote_refuses_embedded_newlines() {
    // `-i` is a line protocol — a newline inside a value would parse as a
    // second command. Refusal must be loud, never a silent truncation.
    assert!(security_quote("a\nb").is_err());
    assert!(security_quote("a\rb").is_err());
}

// ── Namespaced Keychain service name (hash computation, no Keychain touched) ──

#[test]
fn keychain_service_name_is_deterministic() {
    let name1 = keychain_service_for_config_dir(Path::new("/tmp")).expect("first");
    let name2 = keychain_service_for_config_dir(Path::new("/tmp")).expect("second");
    assert_eq!(name1, name2, "same path must produce the same service name");
}

#[test]
fn keychain_service_name_differs_for_different_paths() {
    let name1 = keychain_service_for_config_dir(Path::new("/tmp")).expect("tmp");
    let name2 = keychain_service_for_config_dir(Path::new("/")).expect("root");
    assert_ne!(name1, name2, "different paths must produce different names");
}

#[test]
fn keychain_service_suffix_is_8_hex_chars() {
    let name = keychain_service_for_config_dir(Path::new("/tmp")).expect("name");
    let suffix = name
        .strip_prefix("Claude Code-credentials-")
        .expect("prefix matches");
    assert_eq!(suffix.len(), 8, "suffix must be exactly 8 characters");
    assert!(
        suffix
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "suffix must be lowercase hexadecimal: got {suffix}"
    );
}

#[test]
fn keychain_service_canonicalization_resolves_dot_dot() {
    // A path with `..` must resolve to the same name as the direct path.
    let tmp = tempfile::tempdir().expect("tempdir");
    let sub = tmp.path().join("sub");
    std::fs::create_dir(&sub).expect("create sub dir");

    let via_dotdot = keychain_service_for_config_dir(&sub.join("..")).expect("via dotdot");
    let direct = keychain_service_for_config_dir(tmp.path()).expect("direct");
    assert_eq!(
        via_dotdot, direct,
        "`sub/..` must canonicalize to the parent directory"
    );
}

// ── KC-2: the transport ceilings (pure) ───────────────────────────────────────
//
// `security -i` reads ONE command per line into a bounded buffer. Past it the
// value is silently cut and the tail parsed as another command, leaving the item
// holding truncated JSON -- a destroyed login AND destroyed `mcpOAuth`. Harmless
// while the mirror wrote a 1-2 KB login-only blob; reachable now that the blob
// carries Claude Code's sibling keys. The boundary decision is pure, so both
// ceilings are pinned without a Keychain.

#[test]
fn stdin_carries_a_line_up_to_the_ceiling() {
    assert_eq!(
        put_transport(SECURITY_STDIN_LINE_MAX, 100).expect("at the ceiling"),
        PutTransport::Stdin,
    );
    assert_eq!(
        put_transport(SECURITY_STDIN_LINE_MAX + 1, 100).expect("one past it"),
        PutTransport::Argv,
        "one byte past the ceiling must leave the stdin transport, not truncate",
    );
}

#[test]
fn argv_takes_over_up_to_its_own_ceiling() {
    assert_eq!(
        put_transport(1_000_000, SECURITY_ARGV_VALUE_MAX).expect("at the argv ceiling"),
        PutTransport::Argv,
    );
    // Past the argv cap the write is refused outright: the cap holds a ~2x
    // margin under the measured E2BIG break (which itself fails safe, leaving
    // the item untouched), and a value that large is already pathological --
    // its size is dominated by carried `mcpOAuth` entries.
    assert!(put_transport(1_000_000, SECURITY_ARGV_VALUE_MAX + 1).is_err());
}

/// The ceiling is a measured fact of `security(1)`, not a tunable: the other
/// transport tests key off `SECURITY_STDIN_LINE_MAX` symbolically, so a
/// drifted constant passes them all — and one drifted to 4098+ routes
/// over-cap lines through stdin where `security` truncates destructively.
/// Pinned to literals instead, both directions. Measured on a macOS 26.5.2
/// host 2026-09-01: a 4097-byte line including the `\n` (4096 of text)
/// round-trips intact 6/6, a 4098-byte line truncates at 4096, so 4096 incl
/// `\n` (text <= 4095) is the safe key with 1-2 B of deliberate headroom.
#[test]
fn the_stdin_ceiling_is_pinned_to_the_measured_4096() {
    assert_eq!(
        put_transport(4096, 100).expect("a 4096-byte line resolves"),
        PutTransport::Stdin,
        "the constant drifted below 4096: conservative, but it abandons stdin for lines the \
         probe measured as safe"
    );
    assert_eq!(
        put_transport(4097, 100).expect("a 4097-byte line resolves"),
        PutTransport::Argv,
        "the constant drifted to 4097 or past: that spends the headroom under the destructive \
         4098-byte break, and past 4097 truncation returns"
    );
}

/// The refusal is the one user-facing string this module adds, and each clause
/// is a distinct claim — the size, the cap, why stdin cannot carry it, the
/// `mcpOAuth` remediation — so it is pinned by equality against a fixture that
/// fixes both interpolated values as literals. A deleted clause, a reworded
/// one, or a drifted `SECURITY_ARGV_VALUE_MAX` (the rendered literals no
/// longer match) reds here instead of shipping silently.
#[test]
fn the_over_cap_refusal_names_the_size_the_cap_and_the_remediation() {
    let err = put_transport(1_000_000, SECURITY_ARGV_VALUE_MAX + 1)
        .expect_err("one byte past the argv cap must refuse");
    assert_eq!(
        err.to_string(),
        "refusing to write a 524289-byte Keychain item: it is over the 524288-byte cap this \
         writer keeps below the exec limit (the stdin transport would truncate it instead of \
         failing). The item's size is dominated by the `mcpOAuth` entries carried beside the \
         login; disable MCP servers or plugins that carry OAuth entries until the item shrinks \
         below the cap",
    );
}

/// One `mcpOAuth`-shaped sibling entry, sized like the real ones Claude Code
/// writes (~420 escaped bytes each once quoting is applied).
fn mcp_entry(n: usize) -> (String, serde_json::Value) {
    (
        format!("plugin:test:server{n}|{n:016x}"),
        serde_json::json!({
            "serverName": format!("plugin:test:server{n}"),
            "serverUrl": format!("https://mcp.example{n}.com/mcp"),
            "accessToken": "",
            "discoveryState": {
                "authorizationServerUrl": format!("https://mcp.example{n}.com"),
                "resourceMetadataUrl":
                    format!("https://mcp.example{n}.com/.well-known/oauth-protected-resource"),
                "oauthMetadataFound": true
            },
            "clientId": format!("{n:0>36}"),
            "issuer": format!("https://mcp.example{n}.com"),
            "redirectUri": "http://localhost:3118/callback"
        }),
    )
}

/// An item whose composed `security -i` line exceeds that tool's 4096-byte input
/// cap. `entries` of the shape above plus a login is what a real switch carries.
fn oversized_item(entries: usize) -> serde_json::Value {
    let mut mcp = serde_json::Map::new();
    for n in 0..entries {
        let (key, value) = mcp_entry(n);
        mcp.insert(key, value);
    }
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "sk-ant-oat01-OVERSIZE",
            "refreshToken": "sk-ant-ort01-OVERSIZE",
            "expiresAt": 1_900_000_000_000i64,
            "scopes": ["user:inference", "user:profile"],
            "subscriptionType": "max"
        },
        "mcpOAuth": mcp
    })
}

// KC-3 -- the ceiling through the REAL `security`, on a throwaway service. Sized
// like an operator carrying a dozen-plus OAuth MCP servers beside the login: the
// case that used to come back truncated.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_blob_past_the_stdin_ceiling_round_trips_intact() {
    let service = format!("clauth-ceiling-test-{}", std::process::id());
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean");

    // Sized by VALUE around the cap; every leg's composed LINE still lands
    // past it — the 200-B access token, 74-B JSON scaffolding, 14 quote
    // escapes and the line wrapper (87 B here; the service name carries the
    // pid, so each digit of width moves it by one) add 375 B — so the loop
    // drives the argv transport at increasing depths. The under-ceiling side
    // of the boundary is KC-5's.
    for value_len in [
        SECURITY_STDIN_LINE_MAX - 200,
        SECURITY_STDIN_LINE_MAX + 200,
        32 * 1024,
    ] {
        let blob = serde_json::json!({
            "claudeAiOauth": { "accessToken": "a".repeat(200) },
            "mcpOAuth": { "srv": { "accessToken": "m".repeat(value_len) } },
        });
        put_blob_at(&service, account, &blob).expect("write");
        assert_eq!(
            read_blob_at(&service, account).expect("read").as_ref(),
            Some(&blob),
            "a {value_len}-byte value came back changed -- the transport truncated it",
        );
    }

    // The field shape that made this reachable (#76): an auto-switch carrying
    // twenty OAuth MCP discovery entries beside the login. Guarded so a
    // shrunken fixture cannot silently slide back under the cap and stop
    // exercising the argv branch.
    let realistic = oversized_item(20);
    let json_len = serde_json::to_string(&realistic).expect("serialize").len();
    assert!(
        json_len > SECURITY_STDIN_LINE_MAX,
        "fixture must exceed the line cap to exercise the argv branch, got {json_len}"
    );
    // The argv arm's disclosure, pinned where it fires: the capture diverts
    // the event line this thread raises, so this write leg can assert the
    // owner-ruled EDR give-up is actually disclosed, with the composed line's
    // own length and the literals the logline interpolates.
    let lines = LogLines::new();
    let _capture = lines.capture_here();
    put_blob_at(&service, account, &realistic).expect("write");
    drop(_capture);
    let realistic_line = add_generic_password_line(
        &service,
        account,
        &serde_json::to_string(&realistic).expect("serialize"),
    )
    .expect("compose");
    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth: Keychain item is {len} bytes on the `/usr/bin/security -i` line, over the \
             4096 cap; writing it through argv instead, where the token is visible to same-UID \
             `ps` for the life of the call",
            len = realistic_line.len()
        )],
        "the argv transport must disclose the ps exposure, naming the real line length and cap"
    );
    assert_eq!(
        read_blob_at(&service, account).expect("read").as_ref(),
        Some(&realistic),
        "the 20-entry mcpOAuth item came back changed -- the transport truncated it",
    );

    delete_at(&service, account).expect("cleanup");
}

/// KC-4 -- the rotation path over an oversized item. `Keep::Everything`
/// (`keychain_mirror_rotation`) carries every key except the login through
/// `profile::preserve_extra_blocks`, a superset of the allowlist the switch
/// path carries, so it composes an even longer line. Both funnel through
/// `put_blob_at`; this pins that the rotation caller is covered rather than
/// assumed.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn keychain_rotation_over_an_oversized_item_keeps_the_siblings() {
    let service = format!("clauth-test-rotate-{}", std::process::id());
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    // Seed the item the rotation will read and merge onto.
    let seeded = oversized_item(20);
    put_blob_at(&service, account, &seeded).expect("seed writes");

    // Rotate: a fresh login for the same account, everything else carried.
    let rotated = sample_creds("sk-ant-oat01-ROTATED", "sk-ant-ort01-ROTATED");
    let login = serde_json::to_value(&rotated).expect("serialize");
    merge_and_put_at(&service, account, &login, Keep::Everything).expect("rotation writes");

    let back = read_blob_at(&service, account)
        .expect("read")
        .expect("the item exists");
    assert_eq!(
        back.get("mcpOAuth"),
        seeded.get("mcpOAuth"),
        "every sibling survives a rotation byte-identical"
    );
    assert_eq!(
        back.pointer("/claudeAiOauth/accessToken")
            .and_then(serde_json::Value::as_str),
        Some("sk-ant-oat01-ROTATED"),
        "the fresh login replaced the old one"
    );

    delete_at(&service, account).expect("cleanup");
}

/// KC-5's throwaway service: pid zero-padded to a fixed width, so the composed
/// line length is deterministic across runs (a bare pid's digit count varies).
fn edge_service() -> String {
    format!("clauth-ceiling-edge-{:0>10}", std::process::id())
}

/// KC-5's fixture: a login-shaped blob whose composed `security -i` line lands
/// just under the measured ceiling — the 3711-B `mcpOAuth` token plus the
/// 200-B access token, 74-B JSON scaffolding, 14 quote escapes and 91-B line
/// wrapper total 4090 B.
fn near_ceiling_blob() -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": { "accessToken": "a".repeat(200) },
        "mcpOAuth": { "srv": { "accessToken": "m".repeat(3711) } },
    })
}

/// KC-5's length arithmetic, pinned where it runs on EVERY platform: the
/// ignored leg's window assert below executes only on macOS, so without this
/// the composed length is checked nowhere a Linux gate can see.
#[test]
fn the_near_ceiling_fixture_composes_just_under_the_measured_line_cap() {
    let json = serde_json::to_string(&near_ceiling_blob()).expect("serialize");
    let line =
        add_generic_password_line(&edge_service(), "clauth-test-account", &json).expect("compose");
    let line_len = line.len();
    assert!(
        (4090..=4096).contains(&line_len),
        "the fixture must compose a line just under the measured 4096-B ceiling, never over \
         it; composed {line_len} B"
    );
}

/// KC-5 -- the near side of the boundary KC-3 goes past: a line composed just
/// UNDER the measured ceiling, through the REAL `security`, so the stdin
/// transport is exercised at the boundary rather than only on KC-1's small
/// login-only blobs. The length is asserted off the composed string itself —
/// never the constant — so the leg cannot silently slide over the cap.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_line_just_under_the_stdin_ceiling_round_trips_intact() {
    let service = edge_service();
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    let blob = near_ceiling_blob();
    let json = serde_json::to_string(&blob).expect("serialize");
    let line = add_generic_password_line(&service, account, &json).expect("compose");
    let line_len = line.len();
    assert!(
        (4090..=4096).contains(&line_len),
        "this leg must ride stdin just under the measured 4096-B ceiling, composed {line_len} B"
    );
    put_blob_at(&service, account, &blob).expect("write");
    assert_eq!(
        read_blob_at(&service, account).expect("read").as_ref(),
        Some(&blob),
        "a {line_len}-byte line under the ceiling came back changed -- the transport truncated it",
    );

    delete_at(&service, account).expect("cleanup");
}

// ── KC-6: what a read-back proves about a write (pure, no Keychain touched) ────
//
// `add-generic-password` exiting 0 is not proof the item holds the bytes sent:
// the `-i` truncation (#66) exited 0 while the item held cut-off JSON. The
// four-way decision — match, mismatch, absent, unreadable — is pure, so the
// whole truth table is pinned without a Keychain.

/// A read-back equal to the written JSON is the only silent success. The `-w`
/// output carries a trailing newline the written JSON does not, so the compare
/// normalizes trailing whitespace and nothing else.
#[test]
fn verify_outcome_matches_a_read_back_equal_to_the_written_json() {
    let json = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-A"}}"#;
    assert_eq!(
        verify_outcome(Ok(Some(format!("{json}\n"))), json),
        VerifyOutcome::Verified,
        "the `-w` trailing newline is not part of the value"
    );
    assert_eq!(
        verify_outcome(Ok(Some(json.to_string())), json),
        VerifyOutcome::Verified,
        "a read-back with no trailing whitespace at all is also a match"
    );
}

/// A read-back with different bytes is a KNOWN-CORRUPT write, and the differing
/// bytes ride the outcome — they are what the quarantine file must hold. The
/// compare is on BYTES: leading whitespace is a different value, not a
/// formatting difference, and must not pass as a match.
#[test]
fn verify_outcome_carries_the_read_back_bytes_of_a_mismatch() {
    let written = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-A"}}"#;
    let truncated = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-"#;
    assert_eq!(
        verify_outcome(Ok(Some(format!("{truncated}\n"))), written),
        VerifyOutcome::Corrupt(format!("{truncated}\n")),
        "the differing bytes ride the outcome, for the quarantine file to hold"
    );
    assert_eq!(
        verify_outcome(Ok(Some(format!(" {written}\n"))), written),
        VerifyOutcome::Corrupt(format!(" {written}\n")),
        "the compare is on bytes, so leading whitespace is a mismatch, not a match"
    );
}

/// An item that reads back ABSENT (exit 44) after a write that reported
/// success: the write did not land, which is as known-corrupt as a mismatch —
/// but with no bytes to quarantine, the variant carries none.
#[test]
fn verify_outcome_marks_an_absent_item_vanished() {
    assert_eq!(
        verify_outcome(Ok(None), r#"{"claudeAiOauth":{}}"#),
        VerifyOutcome::Vanished,
    );
}

/// A read-back that cannot run — a budget clamped to zero, a deadline, a read
/// refusal over ssh — carries the rendered cause for the event line and is
/// SUCCESS for the caller: the write's own exit code said it landed, and an
/// unverifiable write must not fail a completed switch.
#[test]
fn verify_outcome_marks_a_failed_read_unverified_with_the_cause() {
    assert_eq!(
        verify_outcome(
            Err(anyhow::anyhow!(
                "/usr/bin/security exceeded its 10s deadline"
            )),
            "x"
        ),
        VerifyOutcome::Unverified("/usr/bin/security exceeded its 10s deadline".to_string()),
    );
    // The whole chain renders, not just the outer message: read failures
    // arrive context-wrapped ("failed to run ... find-generic-password"
    // around the exit-code error), and the event line names the real cause.
    let chained =
        anyhow::anyhow!("Keychain read failed (security exit 36): interaction not allowed")
            .context("failed to run /usr/bin/security find-generic-password");
    assert_eq!(
        verify_outcome(Err(chained), "x"),
        VerifyOutcome::Unverified(
            "failed to run /usr/bin/security find-generic-password: Keychain read failed \
             (security exit 36): interaction not allowed"
                .to_string()
        ),
    );
}

// ── KC-6b: the RULING on what a read-back proved (pure, no Keychain) ───────────
//
// The classification above was pinned from the start; the ruling was not, and
// one-line flips of it — a corrupt write completing a switch, an unverifiable
// one failing it — shipped green with every test passing. The mapping and the
// verdict are pure, so the owner-ruled dispositions are pinned without a
// Keychain; `verify_write` only executes them.

/// M1's owner ruling, the failing half: a write KNOWN corrupt — different
/// read-back bytes, or an item that read back absent after a reported success
/// — FAILS the switch. The corrupt arm quarantines the carried bytes first;
/// the absent arm has none to quarantine.
#[test]
fn a_write_known_corrupt_fails_the_switch() {
    let bytes = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNC"#.to_string();
    assert_eq!(
        write_disposition(VerifyOutcome::Corrupt(bytes.clone())),
        WriteDisposition::QuarantineAndFail(bytes),
        "a mismatched read-back is quarantined, then the write fails"
    );
    assert_eq!(
        write_disposition(VerifyOutcome::Vanished),
        WriteDisposition::Fail,
        "an absent read-back fails the write too — no bytes to quarantine"
    );
    assert!(
        disposition_verdict(&WriteDisposition::QuarantineAndFail(String::new())).is_err(),
        "completing a switch over a known-corrupt write is the one outcome M1 refuses"
    );
    assert!(
        disposition_verdict(&WriteDisposition::Fail).is_err(),
        "an absent-after-success write fails the switch as surely as a mismatched one"
    );
}

/// M1's owner ruling, the completing half: an UNVERIFIABLE write — the
/// read-back could not run at all — completes the switch with the cause named
/// on the event line, and a VERIFIED one completes silently.
#[test]
fn an_unverifiable_write_completes_the_switch() {
    assert_eq!(
        write_disposition(VerifyOutcome::Unverified("read refused".to_string())),
        WriteDisposition::CompleteWithNote("read refused".to_string()),
        "a read-back that cannot run completes the switch, naming why"
    );
    assert_eq!(
        write_disposition(VerifyOutcome::Verified),
        WriteDisposition::CompleteSilently,
        "a matched read-back is the only silent outcome"
    );
    assert!(
        disposition_verdict(&WriteDisposition::CompleteWithNote("x".to_string())).is_ok(),
        "an unverifiable write must not fail a completed switch"
    );
    assert!(
        disposition_verdict(&WriteDisposition::CompleteSilently).is_ok(),
        "a verified write completes, silently"
    );
}

/// The read-back bytes ride `Corrupt` and `QuarantineAndFail` for quarantine,
/// but never through `Debug` — the same hand-written redaction as
/// `UnparseableItem`'s, so a future `{:?}` render cannot put a session on a
/// log line.
#[test]
fn the_verify_outcome_and_disposition_debug_never_print_the_bytes() {
    let corrupt = VerifyOutcome::Corrupt(
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-SECRET"#.to_string(),
    );
    assert!(
        !format!("{corrupt:?}").contains("sk-ant-oat01-SECRET"),
        "VerifyOutcome's Debug prints a length, never the bytes: {corrupt:?}"
    );
    let disposition = write_disposition(corrupt);
    assert!(
        !format!("{disposition:?}").contains("sk-ant-oat01-SECRET"),
        "the disposition carries the same bytes and redacts them the same way: {disposition:?}"
    );
}

// ── KC-7: quarantine before overwrite/delete (pure decision + derivation) ──────
//
// Two sites used to destroy salvageable bytes on an unparseable read: the merge
// overwrote the item, the sign-out deleted it (#66/#76 — the corruption usually
// leaves an intact `claudeAiOauth` head). The salvage decision and the path it
// writes to are pure, so both are pinned without a Keychain.

/// Only an unparseable read has bytes to preserve; every other read failure saw
/// nothing and behaves exactly as it did before quarantine existed. The split
/// is what keeps a locked keychain or a spent budget from writing a quarantine
/// file full of nothing, and keeps the no-bytes event line (the re-authenticate
/// one) the one those failures take.
#[test]
fn carried_raw_quarantines_only_an_unparseable_reads_bytes() {
    let parse_error =
        serde_json::from_str::<serde_json::Value>("not json").expect_err("garbage fails to parse");
    let unparseable = anyhow::Error::new(UnparseableItem {
        raw: r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNC"#.to_string(),
        parse_error,
    });
    assert_eq!(
        carried_raw(&unparseable),
        Some(r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNC"#),
        "an unparseable read carries its raw bytes for the quarantine file"
    );
    // Every failure that saw no bytes: a deadline, a budget refusal, a UTF-8
    // failure, a read that errored on an exit code. None quarantine.
    for e in [
        anyhow::anyhow!("/usr/bin/security exceeded its 10.000s deadline and was killed"),
        anyhow::anyhow!(
            "/usr/bin/security not run: this lock hold's subprocess budget is already spent"
        ),
        anyhow::anyhow!("Keychain password is not UTF-8"),
        anyhow::anyhow!("Keychain read failed (security exit 36): interaction not allowed"),
    ] {
        assert!(
            carried_raw(&e).is_none(),
            "a read failure with no bytes must not quarantine: {e}"
        );
    }
}

/// The bytes ride the error for quarantine, but never through `Debug`: the
/// hand-written impl redacts `raw` to a length, because a derived `Debug` would
/// print live credential bytes and a stray `{:?}` on this error would put a
/// session on a log line (`ConsoleCredential`'s hand-written impl is the
/// precedent). Pinned by EQUALITY on the truncated input, so a revert to
/// printing serde's error (under any field name) reds.
#[test]
fn an_unparseable_items_debug_never_prints_the_bytes() {
    let raw = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNCATED"#;
    let parse_error =
        serde_json::from_str::<serde_json::Value>(raw).expect_err("a torn item fails the parse");
    let item = UnparseableItem {
        raw: format!("{raw}\n"),
        parse_error,
    };
    assert_eq!(
        format!("{item:?}"),
        "UnparseableItem { raw_len: 56, parse_position: Some(LineColumn { line: 1, column: 55 }) }"
    );
}

/// `UnparseableItem`'s `Display` pinned by EQUALITY: the two event lines that
/// name it check by `starts_with` and split past the position, so a `Display`
/// that re-appends serde's text after the position would keep both green. This
/// locks the whole rendering — the position alone, never serde's error. The
/// `{:#}` pin closes the same leak through `source()`: a plant that carries the
/// parse error as the item's source renders it after the position there.
#[test]
fn an_unparseable_items_display_is_the_position_alone() {
    let raw = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNCATED"#;
    let parse_error =
        serde_json::from_str::<serde_json::Value>(raw).expect_err("a torn item fails the parse");
    let item = UnparseableItem {
        raw: format!("{raw}\n"),
        parse_error,
    };
    assert_eq!(
        item.to_string(),
        "Keychain item is not valid JSON (line 1, column 55)"
    );
    assert_eq!(
        format!("{:#}", anyhow::Error::new(item)),
        "Keychain item is not valid JSON (line 1, column 55)"
    );
}

/// The per-event path: tree-placed (the quarantine dir is a sibling of
/// `profiles/`), timestamped (UTC — a filename must not carry `:`, which
/// Finder renders as a path separator), pid-separated (the daemon and a TUI
/// can salvage the same item in the same second), and service-identifiable
/// (the bare item and a namespaced per-config-dir one can both exist). An
/// epoch past chrono's range degrades to the raw seconds rather than
/// panicking or colliding.
#[test]
fn quarantine_path_is_timestamped_pid_separated_and_service_identified() {
    let base = Path::new("/home/op/.clauth");
    assert_eq!(
        quarantine_path(base, "Claude Code-credentials", 1_771_234_565, 4213),
        PathBuf::from(
            "/home/op/.clauth/keychain-quarantine/20260216T093605Z-4213-Claude Code-credentials.json"
        ),
    );
    assert_eq!(
        quarantine_path(
            base,
            "Claude Code-credentials-0123abcd",
            1_771_234_565,
            4213
        ),
        PathBuf::from(
            "/home/op/.clauth/keychain-quarantine/20260216T093605Z-4213-Claude Code-credentials-0123abcd.json"
        ),
    );
    // A separator in the service cannot escape the dir.
    assert_eq!(
        quarantine_path(base, "../evil", 0, 1),
        PathBuf::from("/home/op/.clauth/keychain-quarantine/19700101T000000Z-1-.._evil.json"),
        "`/` is sanitized, never a path separator",
    );
    assert_eq!(
        quarantine_path(base, "s", i64::MAX, 1).file_name(),
        Some(std::ffi::OsStr::new("9223372036854775807-1-s.json")),
        "an out-of-range epoch degrades to the raw seconds, still unique per event",
    );
}

/// The wording that tells an operator where the salvaged bytes went, and how to
/// get them back — pinned by equality because it renders during an incident,
/// and a clause that silently drops off the line costs the recovery it names.
/// The `{e}` of the failure arm is an io error from the quarantine write
/// itself, never `security` stderr.
#[test]
fn quarantine_tail_names_the_file_and_the_recovery_or_the_loss() {
    let path = PathBuf::from(
        "/home/op/.clauth/keychain-quarantine/20260216T093605Z-4213-Claude Code-credentials.json",
    );
    assert_eq!(
        quarantine_tail(&Ok(path)),
        "raw bytes are preserved at /home/op/.clauth/keychain-quarantine/20260216T093605Z-4213-Claude Code-credentials.json: the `claudeAiOauth` login head usually survives this corruption, so re-authenticate any MCP server that reports a signed-out session, or slice the login out of the quarantined file",
    );
    assert_eq!(
        quarantine_tail(&Err(anyhow::anyhow!("permission denied"))),
        "raw bytes could not be preserved (permission denied): re-authenticate any MCP server \
         that reports a signed-out session, or sign in again at claude.ai",
    );
}

// ── KC-8: write errors never embed stderr (GH #66's echo) ──────────────────────
//
// `security` echoed an escaped fragment of the WRITTEN VALUE into its stderr on
// the truncated-line path (`security: unknown command "CJuYW1lIjoi…"`), and
// that text rode `security_error` into event lines and `daemon.log`. A write
// failure now reports the exit code and the stderr byte COUNT, never the
// bytes; read and delete failures keep the bytes — no credential is ever sent
// on those calls, and the text is diagnostic.

/// A `security` failure with the given exit code and stderr, in the shape
/// `run_with_deadline` hands back. `code << 8` is the unix wait status for
/// "exited with `code`"; the signal row below builds a killed child directly.
fn security_output(code: i32, stderr: &str) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt;
    std::process::Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// The write-op message, pinned by full equality against a fixture that fixes
/// every interpolated value: exit 51 and a 57-byte stderr carrying exactly the
/// echoed-value shape observed in the field. The count is the RAW stderr
/// length — exactly the bytes withheld, all of them: the fixture pads both
/// ends (raw 57, trimmed 53) so an edit switching the count to the trimmed
/// length reds here instead of shipping a figure that does not name what was
/// withheld. The equality proves the marker absent and the count present; the
/// explicit `contains` assert names the defect class for whoever reads a
/// failure here.
#[test]
fn a_write_error_reports_the_exit_code_and_stderr_size_never_the_bytes() {
    let output = security_output(
        51,
        "  security: unknown command \"CJuYW1lIjoiZXhwIjoxNzA5fQ\"  ",
    );
    assert_eq!(
        output.stderr.len(),
        57,
        "the fixture must hold its padded shape"
    );
    let err = security_error(SecurityOp::Write, &output);
    assert_eq!(
        err.to_string(),
        "Keychain write failed (security exit 51): its 57-byte stderr is not shown, because \
         a write's stderr can echo the value being written",
    );
    assert!(
        !err.to_string().contains("CJuYW1lIjoi"),
        "the echoed value fragment must never reach a write error's text"
    );
    assert!(
        !err.to_string().contains("53-byte"),
        "the withheld figure is the raw byte count, never the trimmed one"
    );
    // A child killed by a signal has no exit code at all; the split holds.
    let signalled = {
        use std::os::unix::process::ExitStatusExt;
        std::process::Output {
            status: std::process::ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: b"x".to_vec(),
        }
    };
    assert_eq!(
        security_error(SecurityOp::Write, &signalled).to_string(),
        "Keychain write failed (security exit signal): its 1-byte stderr is not shown, because \
         a write's stderr can echo the value being written",
    );
}

/// The control: read and delete send no credential, so their errors keep the
/// stderr bytes — the diagnostic value (an ACL refusal reads differently from
/// a usage error) is why the embedding arm exists at all.
#[test]
fn read_and_delete_errors_still_embed_stderr() {
    let output = security_output(36, "SecKeychainSearchCopyNext: interaction not allowed");
    assert_eq!(
        security_error(SecurityOp::Read, &output).to_string(),
        "Keychain read failed (security exit 36): SecKeychainSearchCopyNext: interaction not allowed",
    );
    assert_eq!(
        security_error(SecurityOp::Delete, &output).to_string(),
        "Keychain delete failed (security exit 36): SecKeychainSearchCopyNext: interaction not allowed",
        "delete sends no credential either, and its stderr is diagnostic"
    );
}

/// The classified transient at the write site: a locked keychain (exit 36,
/// `errSecInteractionNotAllowed`) renders the classification's hardcoded cause
/// line instead of the suppressed-stderr wording, and the exit code rides the
/// error so the sites that ACT on a failure (the seed's retry, the sign-out's
/// skip) can classify it without parsing the text. The cause stays a literal
/// keyed on the classified code — the tool's stderr is never embedded for a
/// write, this code included.
#[test]
fn a_locked_keychain_write_failure_names_the_cause_and_carries_its_code() {
    let output = security_output(36, "SecKeychainSearchCopyNext: interaction not allowed");
    let err = security_error(SecurityOp::Write, &output);
    assert_eq!(
        err.to_string(),
        "Keychain write failed (security exit 36): the keychain is locked or cannot show a prompt \
         (errSecInteractionNotAllowed). It clears once the keychain is unlocked. Retry once it \
         has",
    );
    assert!(
        !err.to_string().contains("SecKeychainSearchCopyNext"),
        "the cause is the classification's hardcoded literal, never the tool's stderr"
    );
    assert_eq!(
        classified_exit(&err),
        crate::claude::SecurityExitClass::InteractionNotAllowed
    );
    // Every non-36 code keeps the suppressed-stderr wording and still carries
    // its code; a signalled child carries none at all.
    let other = security_error(SecurityOp::Write, &security_output(51, "x"));
    assert_eq!(
        classified_exit(&other),
        crate::claude::SecurityExitClass::Unclassified
    );
    assert_eq!(
        classified_exit(&other).cause(),
        None,
        "exit 51 stays unclassified: nothing measures it transient"
    );
    let signalled = {
        use std::os::unix::process::ExitStatusExt;
        std::process::Output {
            status: std::process::ExitStatus::from_raw(9),
            stdout: Vec::new(),
            stderr: b"x".to_vec(),
        }
    };
    assert_eq!(
        classified_exit(&security_error(SecurityOp::Write, &signalled)),
        crate::claude::SecurityExitClass::Unclassified
    );
}

// ── KC-9: the quarantine path over a REAL Keychain item ────────────────────────
//
// The merge site's salvage, end to end: a merge onto an item holding truncated
// JSON (#66/#76's defect shape — intact head, cut tail) must quarantine the
// corrupted bytes BEFORE the overwrite that would destroy them, still complete
// the write (the module's completing-the-switch posture), and say so on the
// event line. The healthy verify leg of that same write is silent, which this
// pins too: exactly one event line fires.

#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_merge_over_unparseable_bytes_quarantines_them_and_still_writes() {
    use std::process::Command;

    let service = format!("clauth-test-quarantine-{}", std::process::id());
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    // Seed the defect: truncated JSON, an intact `claudeAiOauth` head with its
    // tail cut — the exact shape the `-i` line truncation left in the field.
    // Staged through the same `-i` line the real write used, so the item holds
    // precisely what a truncated write would have left.
    let garbage = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNCATED"#;
    let line = add_generic_password_line(&service, account, garbage).expect("compose seed line");
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.arg("-i");
    let seeded = run_with_deadline(cmd, security_deadline(), Some(&line)).expect("run seed");
    assert!(
        seeded.status.success(),
        "seeding the garbage item: {seeded:?}"
    );

    // The quarantine write lands under `~/.clauth`, which under `cfg(test)`
    // must resolve to a sandbox — never the operator's real tree.
    let sandbox = HomeSandbox::new();
    let lines = LogLines::new();
    let _capture = lines.capture_here();

    // The merge path over the corrupted item: the read comes back unparseable,
    // the bytes are quarantined, the merge proceeds as over an absent item,
    // and the write lands and verifies (silently, on a healthy item).
    let incoming = serde_json::json!({
        "claudeAiOauth": { "accessToken": "sk-ant-oat01-INCOMING" }
    });
    merge_and_put_at(&service, account, &incoming, Keep::CarriedOnly)
        .expect("the switch still completes over a corrupted item");
    drop(_capture);

    // The event line: current shape plus the salvage, and the path it names is
    // the file that holds the bytes.
    let snapshot = lines.snapshot();
    assert_eq!(
        snapshot.len(),
        1,
        "one event line (the quarantine note; the healthy verify is silent): {snapshot:?}"
    );
    let event = &snapshot[0];
    assert!(
        event.starts_with(
            "clauth: could not read the macOS Keychain login before replacing it (Keychain item \
             is not valid JSON (line 1, column 55)"
        ),
        "the line keeps its position-only shape: {event}"
    );
    let (_, salvaged) = event
        .split_once(". Their raw bytes are preserved at ")
        .expect("the line names where the bytes went");
    let (path_text, _) = salvaged
        .split_once(": the `claudeAiOauth`")
        .expect("the line carries the recovery hint");
    let path = Path::new(path_text);
    assert!(
        path_text.contains(&service),
        "the quarantine file is service-identifiable: {path_text}"
    );
    assert_eq!(
        std::fs::read_to_string(path).expect("read the quarantined bytes"),
        format!("{garbage}\n"),
        "the quarantine file holds the item's raw bytes, trailing `-w` newline included"
    );

    // The write still completed: the item now holds the incoming store whole.
    assert_eq!(
        read_blob_at(&service, account).expect("read").as_ref(),
        Some(&incoming),
        "the merge over a corrupted item still writes the incoming store"
    );

    // The 0600/0700 tree invariant, at the new artifact: 0600 file
    // under a 0700 dir, exactly like the parked `mcp-logins.json`.
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(path)
            .expect("quarantine file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "the quarantined bytes are owner-only");
        let dir_mode = std::fs::metadata(path.parent().expect("quarantine dir"))
            .expect("quarantine dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "the quarantine dir is owner-only");
    }

    drop(sandbox);
    delete_at(&service, account).expect("cleanup");
}

/// KC-10 — the verify leg's CALL SITE and its `CompleteWithNote` ruling,
/// against a real Keychain. The stageable read failure is the module doc's own
/// probe shape: an item ACL'd to another binary (`-T /usr/bin/false`, the
/// shape CC's own item has). The write lands silently (writes are gated on the
/// keychain being unlocked, never the item's trust list); the verify READ then
/// hits the ACL — an unanswered dialog at a console, a read refusal headless —
/// either way the read cannot run, the write is named landed-but-unverified on
/// one event line, and the switch completes. No Linux leg can kill a deleted
/// `verify_write` call (nothing there can spawn `/usr/bin/security`); this leg
/// is what kills it, on macOS only.
#[test]
#[ignore = "touches the real login Keychain (throwaway service, ACL-seeded); the verify read blocks up to SECURITY_TIMEOUT at a console — run explicitly with --ignored"]
fn an_unverifiable_write_lands_and_completes_the_switch() {
    use std::process::Command;

    let service = format!("clauth-test-acl-{}", std::process::id());
    let account = "clauth-test-account";
    // Seed a FRESH item (no -U: -T belongs to the create) whose trust list
    // names only /usr/bin/false, so our own find cannot read it back quietly.
    let mut seed = Command::new(SECURITY_BIN);
    seed.args([
        "add-generic-password",
        "-s",
        &service,
        "-a",
        account,
        "-w",
        "seed-value",
        "-T",
        "/usr/bin/false",
    ]);
    let seeded = run_with_deadline(seed, security_deadline(), None).expect("seed the ACL'd item");
    assert!(
        seeded.status.success(),
        "seeding the ACL'd item: {seeded:?}"
    );

    // The staged arm completes with a note, but an unexpected Corrupt
    // read-back would quarantine — the sandbox keeps that off the operator's
    // tree (and `clauth_dir` panics unsandboxed under cfg(test)).
    let sandbox = HomeSandbox::new();
    let lines = LogLines::new();
    let _capture = lines.capture_here();

    let blob = serde_json::json!({ "claudeAiOauth": { "accessToken": "sk-ant-oat01-ACL" } });
    let result = put_blob_at(&service, account, &blob);
    drop(_capture);

    assert!(
        result.is_ok(),
        "an unverifiable write must not fail a completed switch: {result:?}"
    );
    let snapshot = lines.snapshot();
    assert_eq!(
        snapshot.len(),
        1,
        "exactly the landed-but-unverified line — the write itself is silent, and a healthy \
         verify says nothing: {snapshot:?}"
    );
    let event = &snapshot[0];
    assert!(
        event.starts_with(
            "clauth: the macOS Keychain write landed but could not be read back to verify ("
        ),
        "the line names the write as landed but unverified: {event}"
    );
    assert!(
        event.ends_with(
            "the switch stays complete. If Claude Code reports a signed-out or broken session, \
             retrying the switch re-runs the write"
        ),
        "and names the remedy: {event}"
    );

    drop(sandbox);
    // Best-effort cleanup: deleting an item ACL'd to another binary may itself
    // prompt, and a leftover throwaway item is the acceptable residue of a
    // failed cleanup — not worth burning SECURITY_TIMEOUT or redding the leg.
    let _ = delete_at(&service, account);
}

/// KC-11 — the sign-out site's quarantine-before-delete, against a real
/// Keychain item: the DESTRUCTIVE half of M2 (KC-9 pins the merge site's
/// overwrite half). A sign-out over an item holding truncated JSON salvages
/// the corrupted bytes BEFORE the delete that would destroy them, still
/// deletes, and says so on the event line. Drives `sign_out_at` on a throwaway
/// service — `keychain_sign_out` itself is hardwired to the real item.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_sign_out_over_unparseable_bytes_quarantines_them_and_still_deletes() {
    use std::process::Command;

    let service = format!("clauth-test-signout-{}", std::process::id());
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    // Seed the defect exactly like KC-9: truncated JSON, an intact
    // `claudeAiOauth` head with its tail cut, staged through the same
    // `security -i` line a truncated write used.
    let garbage = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-TRUNCATED"#;
    let line = add_generic_password_line(&service, account, garbage).expect("compose seed line");
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.arg("-i");
    let seeded = run_with_deadline(cmd, security_deadline(), Some(&line)).expect("run seed");
    assert!(
        seeded.status.success(),
        "seeding the garbage item: {seeded:?}"
    );

    // The quarantine write lands under `~/.clauth`, which under `cfg(test)`
    // must resolve to a sandbox — never the operator's real tree.
    let sandbox = HomeSandbox::new();
    let lines = LogLines::new();
    let _capture = lines.capture_here();

    // The sign-out over the corrupted item: the read comes back unparseable,
    // the bytes are quarantined, and the delete still runs.
    sign_out_at(&service, account, false)
        .expect("the sign-out still completes over a corrupted item");
    drop(_capture);

    // The event line: current shape plus the salvage, and the path it names is
    // the file that holds the bytes.
    let snapshot = lines.snapshot();
    assert_eq!(
        snapshot.len(),
        1,
        "one event line — the quarantine note over the delete: {snapshot:?}"
    );
    let event = &snapshot[0];
    assert!(
        event.starts_with(
            "clauth: signed Claude Code out of the macOS Keychain by deleting the item: it could \
             not be read first (Keychain item is not valid JSON (line 1, column 55)"
        ),
        "the line keeps its position-only shape: {event}"
    );
    let (_, salvaged) = event
        .split_once(". Their raw bytes are preserved at ")
        .expect("the line names where the bytes went");
    let (path_text, _) = salvaged
        .split_once(": the `claudeAiOauth`")
        .expect("the line carries the recovery hint");
    let path = Path::new(path_text);
    assert!(
        path_text.contains(&service),
        "the quarantine file is service-identifiable: {path_text}"
    );
    assert_eq!(
        std::fs::read_to_string(path).expect("read the quarantined bytes"),
        format!("{garbage}\n"),
        "the quarantine file holds the item's raw bytes, trailing `-w` newline included"
    );

    // The delete still happened: the item is gone.
    assert!(
        read_blob_at(&service, account).expect("read").is_none(),
        "the sign-out still deletes the corrupted item"
    );

    drop(sandbox);
    delete_at(&service, account).expect("cleanup");
}

/// KC-12 — an item past the pipe buffer, end to end: a ~100 KiB blob (over the
/// ~64 KiB pipe buffer, under the 512 KiB argv cap) writes through the argv
/// transport, reads back byte-identical, and its verify leg completes
/// `Verified` — the only silent outcome. Pre-drain this leg died at the 10 s
/// deadline on BOTH read legs: the verify read stalled into `Unverified`, and
/// the read-back `expect` panicked after its own 10 s stall — the B2 deadlock.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn an_item_past_the_pipe_buffer_round_trips_and_verifies() {
    let service = format!("clauth-test-drain-{}", std::process::id());
    let account = "clauth-test-account";
    delete_at(&service, account).expect("pre-clean delete is idempotent");

    // ~100 KiB of value: past the pipe buffer, composed line far past the
    // 4096-byte stdin ceiling (argv transport), far under the 512 KiB cap.
    let blob = serde_json::json!({
        "claudeAiOauth": { "accessToken": "a".repeat(200) },
        "mcpOAuth": { "srv": { "accessToken": "m".repeat(100 * 1024) } },
    });

    // The write rides argv (one disclosure line) and its verify leg reads the
    // ~100 KiB item back through the drain — byte-identical, so SILENT: no
    // landed-but-unverified line may appear.
    let lines = LogLines::new();
    let _capture = lines.capture_here();
    put_blob_at(&service, account, &blob).expect("write + verify complete");
    drop(_capture);
    let snapshot = lines.snapshot();
    assert_eq!(
        snapshot.len(),
        1,
        "exactly the argv disclosure — a byte-identical read-back is the only silent verify \
         outcome: {snapshot:?}"
    );
    assert!(
        snapshot[0].contains("writing it through argv"),
        "the one line is the transport disclosure: {snapshot:?}"
    );
    assert!(
        !snapshot[0].contains("could not be read back to verify"),
        "the verify leg completed, not landed-unverified: {snapshot:?}"
    );

    // The read leg drains the same ~100 KiB and parses it back byte-identical.
    assert_eq!(
        read_blob_at(&service, account).expect("read").as_ref(),
        Some(&blob),
        "an item past the pipe buffer round-trips byte-identical through the drain"
    );

    delete_at(&service, account).expect("cleanup");
}

/// KC-13 — the census decision + delete leg against the real Keychain, without
/// ever running the production census loop against the operator's real items:
/// two throwaway namespaced items under the operator's own account — one whose
/// dir still exists (live), one whose dir was removed after minting (the
/// clean-teardown orphan the walk-derived sweep cannot reach) — are judged over
/// the real `security dump-keychain` text. The live set fed to the pure
/// decision is every namespaced service the dump lists EXCEPT the throwaway
/// orphan, so the decision returns exactly that orphan and never a service the
/// operator still owns (the historical orphans and any live twin included).
/// The delete leg then removes only the throwaway orphan. The production loop
/// (`census_namespaced_items`) is not called here: it dumps the whole login
/// Keychain and would delete every genuinely orphaned service it found, none of
/// which this test owns.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn the_census_collects_unexplained_items_and_spares_live_dirs() {
    let home = HomeSandbox::new();
    // The census gate walks the profiles root and fails closed on one it
    // cannot read; a fresh sandbox has none.
    std::fs::create_dir_all(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles"),
    )
    .expect("mkdir profiles root");
    // Live: the dir still exists, so it explains its item.
    let live_dir = home.home().join("census-live");
    std::fs::create_dir_all(&live_dir).expect("mkdir live dir");
    let live_service = keychain_service_for_config_dir(&live_dir).expect("derive live service");
    // Orphan: the clean-teardown shape — the dir existed while the item was
    // minted, then vanished, so no walked dir can explain the item.
    let orphan_dir = home.home().join("census-orphan");
    std::fs::create_dir_all(&orphan_dir).expect("mkdir orphan dir");
    let orphan_service =
        keychain_service_for_config_dir(&orphan_dir).expect("derive orphan service");
    std::fs::remove_dir(&orphan_dir).expect("teardown removes the dir");

    let account = account().expect("macOS login name");
    let _cleanup = CensusItems(vec![
        (live_service.clone(), account.clone()),
        (orphan_service.clone(), account.clone()),
    ]);
    let creds = serde_json::to_value(sample_creds(
        "sk-ant-oat01-CENSUS-LIVE",
        "sk-ant-ort01-CENSUS-LIVE",
    ))
    .expect("serialize");
    put_blob_at(&live_service, &account, &creds).expect("mint live item");
    put_blob_at(&orphan_service, &account, &creds).expect("mint orphan item");

    // The real dump, read-only: this is the text the production census parses.
    let dump = dump_keychain().expect("dump the real Keychain");
    // Spare every namespaced service the dump lists except the throwaway
    // orphan, so the decision selects exactly the orphan and nothing the
    // operator owns.
    let every_namespaced: BTreeSet<String> = crate::claude::census_orphan_keychain_services(
        &dump,
        &BTreeSet::new(),
        &BTreeSet::from([live_service.clone(), orphan_service.clone()]),
    )
    .into_iter()
    .collect();
    assert!(
        every_namespaced.contains(&orphan_service),
        "the dump lists the throwaway orphan: {every_namespaced:?}"
    );
    assert!(
        every_namespaced.contains(&live_service),
        "the dump lists the throwaway live item: {every_namespaced:?}"
    );
    let live: BTreeSet<String> = every_namespaced
        .iter()
        .filter(|service| *service != &orphan_service)
        .cloned()
        .collect();
    assert_eq!(
        crate::claude::census_orphan_keychain_services(
            &dump,
            &live,
            &BTreeSet::from([live_service.clone(), orphan_service.clone()]),
        ),
        vec![orphan_service.clone()],
        "exactly the one namespaced service no live dir explains is collected"
    );

    // The salvage-then-delete leg the production census drives, on the
    // throwaway only: the gate takes the flock, walks the live set and stamps
    // the in-flight record the delete must carry.
    let gate = crate::runtime::census_delete_gate(&orphan_service)
        .expect("census gate")
        .expect("the orphan is not live");
    salvage_delete_namespaced_item(&gate).expect("collect the orphan");
    assert!(
        read_blob_at(&orphan_service, &account)
            .expect("read orphan")
            .is_none(),
        "the census collects the item no existing dir explains"
    );
    assert!(
        read_blob_at(&live_service, &account)
            .expect("read live")
            .is_some(),
        "the census never touches a live dir's item"
    );
}

/// KC-14 — the census's per-orphan budget window, on a throwaway item: the
/// orphan's gate waits out a peer holding the state flock past half the
/// (overridden) budget, and the arm that follows must still leave the delete
/// its WHOLE window — armed after the hold, it spends none of it. The arm
/// reads [`crate::lock::subprocess_budget`], the seam both direct arms read,
/// so the test override reaches it here. The production census loop is not
/// called (KC-13's header: it would delete every genuinely orphaned service
/// this test does not own); the arm's placement between the gate and the
/// delete inside that loop is pinned on every platform by
/// `lock::tests::every_direct_keychain_budget_arm_reads_the_seam_past_its_hold`.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_flock_held_past_the_budget_still_leaves_the_delete_its_whole_window() {
    let home = HomeSandbox::new();
    std::fs::create_dir_all(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles"),
    )
    .expect("mkdir profiles root");
    // The clean-teardown shape: the dir existed while the item was minted,
    // then vanished, so no walked dir can explain the item.
    let orphan_dir = home.home().join("census-budget-orphan");
    std::fs::create_dir_all(&orphan_dir).expect("mkdir orphan dir");
    let orphan_service =
        keychain_service_for_config_dir(&orphan_dir).expect("derive orphan service");
    std::fs::remove_dir(&orphan_dir).expect("teardown removes the dir");

    let account = account().expect("macOS login name");
    let _cleanup = CensusItems(vec![(orphan_service.clone(), account.clone())]);
    let creds = serde_json::to_value(sample_creds(
        "sk-ant-oat01-CENSUS-BUDGET",
        "sk-ant-ort01-CENSUS-BUDGET",
    ))
    .expect("serialize");
    put_blob_at(&orphan_service, &account, &creds).expect("mint orphan item");

    let budget = std::time::Duration::from_secs(6);
    let held = std::time::Duration::from_secs(4);
    crate::lock::set_subprocess_budget_override(Some(budget));
    let holder = crate::testutil::hold_state_flock();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(held);
        drop(holder);
    });

    // The census's per-orphan sequence: the flock-held gate waits out the
    // peer, and only then does the arm open the budget the delete runs under.
    let started = std::time::Instant::now();
    let gate = crate::runtime::census_delete_gate(&orphan_service)
        .expect("census gate")
        .expect("the orphan is not live");
    let waited = started.elapsed();
    let _budget = crate::lock::SharedSubprocessBudget::arm(crate::lock::subprocess_budget());
    let remaining = crate::lock::armed_budget_remaining();
    salvage_delete_namespaced_item(&gate).expect("collect the orphan");
    releaser.join().expect("releaser");
    crate::lock::set_subprocess_budget_override(None);

    assert!(waited >= held, "the gate waited out the peer: {waited:?}");
    assert!(
        remaining.is_some_and(|left| left > budget - std::time::Duration::from_millis(500)),
        "the flock hold spent the delete's budget: {remaining:?} left"
    );
    assert!(
        read_blob_at(&orphan_service, &account)
            .expect("read orphan")
            .is_none(),
        "the census collects the item no existing dir explains"
    );
}

/// The probe-context pin, macOS-only like the census it gates (`mod keychain`
/// is `#[cfg(target_os = "macos")]`): under `MCP_PROBE_ENV` the census returns
/// before its first `security` subprocess, so the probe's 3 s kill budget pays
/// no census. Without the gate, the census reaches the dump and then fails to
/// derive the live set against this test's empty sandboxed home — a fail-closed
/// error that logs — so the empty snapshot here is the observable that the gate
/// short-circuited the whole call.
#[test]
fn the_census_pays_no_subprocess_under_the_probe() {
    let home = HomeSandbox::new();
    let lines = LogLines::new();
    let _capture = lines.capture_here();
    let _probe = EnvPin::new(
        &home,
        &[(crate::mcp::MCP_PROBE_ENV, Some(std::ffi::OsStr::new("1")))],
    );
    census_namespaced_items();
    assert!(
        lines.snapshot().is_empty(),
        "the probe census must not log, hence not reach the dump: {:?}",
        lines.snapshot()
    );
}

/// Panic-safe cleanup for the census round-trip: each minted item is deleted
/// on drop, so an assertion failure cannot leak a throwaway item into the
/// operator's Keychain (the `ThrowawayItem` pattern, extended to a
/// runtime-derived service name only this test knows).
struct CensusItems(Vec<(String, String)>);

impl Drop for CensusItems {
    fn drop(&mut self) {
        for (service, account) in &self.0 {
            if let Err(e) = delete_at(service, account) {
                eprintln!("clauth-test: cleaning up {service} failed: {e:#}");
            }
        }
    }
}

// ── the bare item holding a login no store saved (GH #106) ─────────────────

/// An install whose `on_read` refuses the item it read writes nothing: the
/// successor pair a bare `claude` left there survives, and the same install
/// lands once `on_read` lets it. Drives `merge_and_put_reporting_at` on a
/// throwaway service — `keychain_install` itself is hardwired to the real item.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_refused_install_leaves_the_item_whole() {
    let service = format!("clauth-test-unsaved-{}", std::process::id());
    let account = "clauth-test-account";
    let _throwaway = ThrowawayItem {
        service: service.clone(),
        account: "clauth-test-account",
    };
    delete_at(&service, account).expect("pre-clean delete is idempotent");
    let successor = sample_creds("sk-ant-oat01-SUCCESSOR", "sk-ant-ort01-SUCCESSOR");
    put_login(&service, account, &successor, Keep::CarriedOnly);
    let incoming = serde_json::to_value(sample_creds("sk-ant-oat01-ACTIVE", "sk-ant-ort01-ACTIVE"))
        .expect("serialize");

    let written =
        merge_and_put_reporting_at(&service, account, &incoming, Keep::CarriedOnly, |_| false)
            .expect("a refusal is no error");
    assert!(!written);
    assert_eq!(
        read_login(&service, account).expect("login").access_token,
        "sk-ant-oat01-SUCCESSOR"
    );

    let written =
        merge_and_put_reporting_at(&service, account, &incoming, Keep::CarriedOnly, |_| true)
            .expect("write");
    assert!(written);
    assert_eq!(
        read_login(&service, account).expect("login").access_token,
        "sk-ant-oat01-ACTIVE"
    );
}

/// A sign-out whose `may_replace` refuses leaves the item whole, and signs it
/// out once `may_replace` lets it.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn a_refused_sign_out_leaves_the_item_whole() {
    let service = format!("clauth-test-unsaved-signout-{}", std::process::id());
    let account = "clauth-test-account";
    let _throwaway = ThrowawayItem {
        service: service.clone(),
        account: "clauth-test-account",
    };
    delete_at(&service, account).expect("pre-clean delete is idempotent");
    let _sandbox = HomeSandbox::new();
    let lines = LogLines::new();
    let _capture = lines.capture_here();
    let successor = sample_creds("sk-ant-oat01-SUCCESSOR", "sk-ant-ort01-SUCCESSOR");
    put_login(&service, account, &successor, Keep::CarriedOnly);

    let signed_out = sign_out_unless_at(&service, account, false, |_| false, |_| false)
        .expect("a refusal is no error");
    assert!(!signed_out);
    assert_eq!(
        read_login(&service, account).expect("login").access_token,
        "sk-ant-oat01-SUCCESSOR"
    );

    let signed_out =
        sign_out_unless_at(&service, account, false, |_| true, |_| false).expect("sign out");
    assert!(signed_out);
    assert!(
        read_blob_at(&service, account).expect("read").is_none(),
        "an item holding only the login is deleted"
    );
}

/// The daemon leg end to end over a real item: a sibling's successor pair in
/// the item lands in that sibling's store, then the active login goes back
/// through the writer guard. The `/profile` probe is faked and the restore
/// writes the throwaway service — `claude::correct_bare_keychain_item` reads
/// and writes the real item.
#[test]
#[ignore = "touches the real login Keychain (throwaway service); macOS re-prompts each rebuild — run explicitly with --ignored"]
fn the_bare_item_leg_saves_a_siblings_successor_then_restores() {
    let service = format!("clauth-test-rescue-{}", std::process::id());
    let account = "clauth-test-account";
    let _throwaway = ThrowawayItem {
        service: service.clone(),
        account: "clauth-test-account",
    };
    delete_at(&service, account).expect("pre-clean delete is idempotent");
    let _sandbox = HomeSandbox::new();
    let store = |name: &str| {
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name))
            .expect("profile dir")
            .join("credentials.json")
    };
    for (name, creds, uuid) in [
        (
            "a",
            sample_creds("sk-ant-oat01-A", "sk-ant-ort01-A"),
            "uuid-a",
        ),
        (
            "b",
            sample_creds("sk-ant-oat01-B-OLD", "sk-ant-ort01-B-OLD"),
            "uuid-b",
        ),
    ] {
        crate::profile::save_profile(&crate::profile::Profile::new(name.to_string(), None, None))
            .expect("save");
        std::fs::write(store(name), serde_json::to_vec_pretty(&creds).expect("ser"))
            .expect("write store");
        std::fs::write(
            store(name).with_file_name(crate::profile_cache::ACCOUNT_ID_CACHE_FILE),
            serde_json::to_vec(uuid).expect("ser"),
        )
        .expect("write account id");
    }
    let state = crate::profile::AppState {
        active_profile: Some("a".into()),
        profiles: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    crate::profile::save_app_state(&state).expect("persist state");
    let mut successor = sample_creds("sk-ant-oat01-B-NEW", "sk-ant-ort01-B-NEW");
    if let Some(login) = successor.claude_ai_oauth.as_mut() {
        login.expires_at = Some(1_900_000_000_001);
    }
    put_login(&service, account, &successor, Keep::CarriedOnly);
    let item = read_blob_at(&service, account)
        .expect("read")
        .expect("the item exists");
    let active_store: serde_json::Value =
        serde_json::from_slice(&std::fs::read(store("a")).expect("read")).expect("parse");

    let lines = LogLines::new();
    let capture = lines.capture_here();
    crate::claude::correct_bare_item(
        &item,
        Some(&crate::profile::ProfileName::from("a")),
        |_| Ok(crate::profile::AccountId::from("uuid-b")),
        |placed| {
            merge_and_put_reporting_at(
                &service,
                account,
                &active_store,
                Keep::CarriedOnly,
                |replaced| crate::claude::bare_item_may_be_replaced(replaced, placed),
            )
        },
    );
    drop(capture);

    let b_store: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(store("b")).expect("read")).expect("parse");
    assert_eq!(
        b_store
            .claude_ai_oauth
            .expect("login")
            .refresh_token
            .as_deref(),
        Some("sk-ant-ort01-B-NEW")
    );
    assert_eq!(
        read_login(&service, account).expect("login").access_token,
        "sk-ant-oat01-A"
    );
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth: saved the Keychain login Claude Code wrote into b and put a back".to_string()
        ]
    );
}

/// The item a Claude Code login leaves: the login beside an MCP-server login.
fn unsaved_item() -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "item-acc",
            "refreshToken": "item-ref",
            "expiresAt": 1_900_000_000_000_u64,
            "scopes": ["user:inference", "user:profile"],
            "subscriptionType": "max"
        },
        "mcpOAuth": { "server": { "accessToken": "mcp-acc" } }
    })
}

/// A profile `work` saved the item's login: it is the active account in
/// `config` and on disk, among `roster`, the live path is the link to its
/// store, and the armed item still holds what `unsaved_item` put there.
fn assert_saved_and_active(config: &AppConfig, roster: &[&str], keychain: &FakeKeychain) {
    let state = crate::profile::load_app_state().expect("state");
    assert_eq!(state.active_profile.as_deref(), Some("work"));
    assert_eq!(config.state.active_profile.as_deref(), Some("work"));
    assert_eq!(
        state
            .profiles
            .iter()
            .map(ProfileName::as_str)
            .collect::<Vec<_>>(),
        roster
    );
    let store = crate::profile::profile_dir(&ProfileName::from("work"))
        .expect("dir")
        .join("credentials.json");
    let saved: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(&store).expect("read store")).expect("parse store");
    assert_eq!(
        saved
            .claude_ai_oauth
            .expect("login")
            .refresh_token
            .as_deref(),
        Some("item-ref")
    );
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    assert_eq!(std::fs::read_link(&live).expect("the live link"), store);
    assert_eq!(keychain.bare_item(), Some(format!("{}\n", unsaved_item())));
}

#[test]
fn a_dropped_fake_keychain_disarms_and_gives_back_what_it_displaced() {
    let outer = FakeKeychain::arm(Some(&unsaved_item()));
    let inner = FakeKeychain::arm(None);
    assert_eq!(inner.bare_item(), None);
    drop(inner);
    assert_eq!(outer.bare_item(), Some(format!("{}\n", unsaved_item())));
    assert!(super::enabled(), "the outer guard still arms this thread");
    drop(outer);
    assert!(!super::enabled());

    let unwound = std::panic::catch_unwind(|| {
        let _keychain = FakeKeychain::arm(None);
        std::panic::resume_unwind(Box::new("unwinds through the guard"));
    });
    assert!(unwound.is_err());
    assert!(!super::enabled(), "an unwind disarms too");
}

/// A `/profile` that answers the account lookup of a test about something
/// else: a capture and a saved switch send one before they save.
fn answered_lookups(home: &HomeSandbox) -> EndpointSandbox<'_> {
    let (base, _server) = crate::testutil::serve_endpoints(4, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-item"}}"#.to_string())
    });
    EndpointSandbox::new(home, &base)
}

#[test]
fn a_first_capture_saves_the_login_the_item_holds() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let mut config = crate::profile::load_config().expect("config");

    let captured =
        crate::actions::capture_current_login(&mut config, "work", false).expect("capture");

    assert!(captured.active);
    assert_saved_and_active(&config, &["work"], &keychain);
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &ProfileName::from("work"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        )
        .as_deref(),
        Some("uuid-item"),
        "the capture keeps the account its login belongs to"
    );
}

/// The item's `designOauth` block follows the login a first capture takes out
/// of it: the install saves what the item holds beside that login into the new
/// profile's store.
#[test]
fn a_first_capture_saves_the_items_design_login_into_the_new_store() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    crate::profile::save_app_state(&crate::profile::AppState {
        preserve_non_login_keys: true,
        ..Default::default()
    })
    .expect("persist state");
    let design = serde_json::json!({
        "accessToken": "design-acc",
        "refreshToken": "design-ref",
        "expiresAt": 4_102_444_800_000_i64
    });
    let mut item = unsaved_item();
    item["designOauth"] = design.clone();
    let _keychain = FakeKeychain::arm(Some(&item));
    let mut config = crate::profile::load_config().expect("config");

    let captured =
        crate::actions::capture_current_login(&mut config, "work", false).expect("capture");

    assert!(captured.active);
    let store = crate::profile::profile_dir(&ProfileName::from("work"))
        .expect("dir")
        .join("credentials.json");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&store).expect("read store")).expect("parse store");
    assert_eq!(saved["designOauth"], design);
}

#[test]
fn a_capture_beside_only_an_api_key_profile_saves_the_login_the_item_holds() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    crate::profile::save_profile(&crate::profile::Profile::new(
        "keyed".to_string(),
        None,
        Some("sk-ant-api-key".to_string()),
    ))
    .expect("save");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["keyed".into()],
        ..Default::default()
    })
    .expect("persist state");
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let mut config = crate::profile::load_config().expect("config");

    let captured =
        crate::actions::capture_current_login(&mut config, "work", false).expect("capture");

    assert!(captured.active);
    assert_saved_and_active(&config, &["keyed", "work"], &keychain);
}

#[test]
fn saving_the_item_as_the_first_profile_activates_it() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let mut config = crate::profile::load_config().expect("config");
    let login = crate::claude::unsaved_bare_item_login(&unsaved_item()).expect("unsaved login");

    crate::actions::save_bare_item_as_profile(&mut config, "work", login, None).expect("save");

    assert_saved_and_active(&config, &["work"], &keychain);
}

/// The guard's refusal survives the first-account allowance: the store holds a
/// fresh login, so the item's unsaved one is what the install would destroy.
#[test]
fn a_first_create_with_another_login_leaves_an_unsaved_item_and_rolls_back() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::create_profile_from_login(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        sample_creds("fresh-acc", "fresh-ref"),
        None,
        None,
    )
    .expect_err("the guard refuses");

    assert_eq!(
        err.to_string(),
        "profile 'work' not created, the attempt was rolled back: the macOS Keychain holds a \
         login no profile owns. Save it first with 'clauth capture <name>' under another name, \
         or with the '+ capture current login' row on the '+ new' form"
    );
    assert_eq!(
        format!("{err:#}"),
        err.to_string(),
        "the refusal carries no second cause line"
    );
    assert_eq!(
        short_form(&err),
        "save the macOS Keychain's login first: use the '+ capture current login' row"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );
    assert!(
        crate::profile::load_app_state()
            .expect("state")
            .profiles
            .is_empty(),
        "no roster row"
    );
    assert!(config.profiles.is_empty(), "no in-memory record either");
    assert_eq!(keychain.bare_item(), Some(format!("{}\n", unsaved_item())));
}

/// An install the writer guard refuses publishes no link: a relink onto
/// `other` over an item holding a login no store saved fails with the guard's
/// refusal, and the live link still points at `work`'s store while the item
/// keeps its login.
#[test]
fn an_install_the_guard_refuses_publishes_no_link() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    for name in ["work", "other"] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(sample_creds(&format!("at-{name}"), &format!("rt-{name}")));
        save_profile(&profile).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "other".into()],
        ..AppState::default()
    })
    .expect("save state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link");
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let link_before = std::fs::read_link(&live).expect("the live link");
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));

    let err = crate::claude::force_link_profile_credentials(&ProfileName::from("other"))
        .expect_err("the guard refuses");

    assert_eq!(
        format!("{err:#}"),
        "the macOS Keychain holds a login no clauth account has saved; not switching, so that \
         login is not lost; save it first with:  clauth capture <name>"
    );
    assert_eq!(
        std::fs::read_link(&live).expect("the live link"),
        link_before,
        "the link stays on work's store"
    );
    assert_eq!(keychain.bare_item(), Some(format!("{}\n", unsaved_item())));
}

/// `unsaved_item` after a Claude Code refresh: the same login block shape with
/// a rotated pair.
fn rotated_item() -> serde_json::Value {
    let mut rotated = unsaved_item();
    rotated["claudeAiOauth"]["accessToken"] = "item-acc2".into();
    rotated["claudeAiOauth"]["refreshToken"] = "item-ref2".into();
    rotated
}

/// A first capture whose store's typed round trip dropped a null-valued key
/// the item's login block still holds is the same login as the item's, so the
/// install keeps the item's own blocks and the skip sees no other change: the
/// item is not even rewritten.
#[test]
fn a_null_key_capture_keeps_the_items_own_blocks() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let mut item = unsaved_item();
    item["claudeAiOauth"]["subscriptionType"] = serde_json::Value::Null;
    item["designOauth"] = serde_json::json!({ "accessToken": "d-acc", "refreshToken": "d-ref" });
    item["organizationUuid"] = "org-1".into();
    let keychain = FakeKeychain::arm(Some(&item));
    let mut config = crate::profile::load_config().expect("config");

    let captured =
        crate::actions::capture_current_login(&mut config, "work", false).expect("capture");

    assert!(captured.active);
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", item)),
        "a login block differing only by a null-valued key is the same login, so the \
         item keeps organizationUuid and designOauth untouched"
    );
}

/// With `preserve_non_login_keys` off the store never takes the item's design
/// login, but the item still keeps it: the login is the item's own, so the
/// install's carry preserves the block and the skip sees no other change.
#[test]
fn a_null_key_capture_keeps_the_design_login_with_preserve_off() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    crate::profile::save_app_state(&crate::profile::AppState {
        preserve_non_login_keys: false,
        ..Default::default()
    })
    .expect("persist state");
    let mut item = unsaved_item();
    item["claudeAiOauth"]["subscriptionType"] = serde_json::Value::Null;
    item["designOauth"] = serde_json::json!({ "accessToken": "d-acc", "refreshToken": "d-ref" });
    let keychain = FakeKeychain::arm(Some(&item));
    let mut config = crate::profile::load_config().expect("config");

    crate::actions::capture_current_login(&mut config, "work", false).expect("capture");

    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", item)),
        "the item keeps its designOauth beside the login it serves"
    );
}

/// The text a toast shows for a first account's refusal.
fn short_form(err: &anyhow::Error) -> String {
    err.downcast_ref::<crate::actions::FirstAccountRefusal>()
        .expect("a first account's refusal")
        .short_text()
}

/// A plain live file holding `login` at the live path, which Claude Code left
/// or an undo detached.
fn plain_live_file(login: &ClaudeCredentials) -> PathBuf {
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir");
    std::fs::write(&live, serde_json::to_string(login).expect("json")).expect("live file");
    live
}

/// The item holds the login a first capture takes and a plain live file holds
/// another: capturing again could never clear that, so the refusal names the
/// file, and with the file gone the same capture succeeds.
#[test]
fn a_first_capture_beside_a_plain_file_with_another_login_names_the_file() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let live = plain_live_file(&sample_creds("file-acc", "file-ref"));
    let file_bytes = std::fs::read(&live).expect("live bytes");
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("the file guard refuses");

    assert_eq!(
        format!("{err:#}"),
        "profile 'work' not created, the attempt was rolled back: the live \
         ~/.claude/.credentials.json holds a different login from the macOS Keychain, and Claude \
         Code reads the Keychain first. Move that file out of ~/.claude, then run 'clauth \
         capture work' again: refusing to replace .credentials.json: live file differs from \
         profile 'work'"
    );
    assert_eq!(
        short_form(&err),
        "move ~/.claude/.credentials.json away, then try again: it differs from the macOS \
         Keychain's login"
    );
    assert_eq!(
        std::fs::read(&live).expect("live bytes"),
        file_bytes,
        "the refusal leaves the file's login where it was"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the item keeps its login"
    );

    std::fs::remove_file(&live).expect("move the file away");
    assert!(
        crate::actions::capture_current_login(&mut config, "work", false)
            .expect("the capture the refusal promised")
            .active,
        "the first account activates"
    );
}

/// With no item in the Keychain there is nothing to read first, so a fresh
/// login's refusal over a plain live file keeps its capture advice.
#[test]
fn a_first_create_over_a_plain_file_with_no_item_keeps_the_capture_advice() {
    let _home = HomeSandbox::new();
    let _keychain = FakeKeychain::arm(None);
    plain_live_file(&sample_creds("file-acc", "file-ref"));
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::create_profile_from_login(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        sample_creds("fresh-acc", "fresh-ref"),
        None,
        None,
    )
    .expect_err("the file guard refuses");

    assert_eq!(
        format!("{err:#}"),
        "profile 'work' not created, the attempt was rolled back: the live \
         ~/.claude/.credentials.json holds a login no profile owns. Save it first with 'clauth \
         capture work', or with the '+ capture current login' row on the '+ new' form: refusing \
         to replace .credentials.json: live file differs from profile 'work'"
    );
}

/// The undo removes a link only over the login its store holds, and only the
/// link this create published: every other case is the detach's.
#[test]
fn the_undo_removes_the_link_only_over_the_login_its_store_holds() {
    let _home = HomeSandbox::new();
    let dir = crate::profile::profile_dir(&ProfileName::from("work")).expect("dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let store = dir.join("credentials.json");
    std::fs::write(&store, unsaved_item().to_string()).expect("store");
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir");
    std::os::unix::fs::symlink(&store, &live).expect("link");
    let may = |absent| crate::claude::undo_may_remove_live_link(absent, &store);

    let _keychain = FakeKeychain::arm(Some(&unsaved_item()));
    assert!(may(true), "the item holds the store's login");
    assert!(!may(false), "a live path that predates the create");

    let moved = FakeKeychain::arm(Some(&rotated_item()));
    assert!(!may(true), "the item holds another login");
    drop(moved);

    std::fs::remove_file(&live).expect("rm");
    std::fs::write(&live, b"{}").expect("regular");
    assert!(!may(true), "a regular file is another writer's");
    std::fs::remove_file(&live).expect("rm");
    let elsewhere = live.with_file_name("elsewhere.json");
    std::os::unix::fs::symlink(&elsewhere, &live).expect("link");
    assert!(!may(true), "a link to anywhere else is another writer's");
}

#[test]
fn merge_write_still_writes_a_top_level_difference_beside_an_equal_login() {
    let login = serde_json::json!({ "accessToken": "live", "refreshToken": "live-ref" });
    let item = serde_json::json!({ "claudeAiOauth": login });
    let richer =
        serde_json::json!({ "claudeAiOauth": login, "designOauth": { "accessToken": "d" } });
    assert!(
        merge_write(&richer, Some(&item), Keep::CarriedOnly).is_some(),
        "a store key the item lacks still writes"
    );
    let shell = serde_json::json!({ "accessToken": "", "refreshToken": "" });
    let item = serde_json::json!({ "claudeAiOauth": shell, "organizationUuid": "org-item" });
    let store = serde_json::json!({ "claudeAiOauth": shell, "organizationUuid": "org-store" });
    assert!(
        merge_write(&store, Some(&item), Keep::CarriedOnly).is_some(),
        "a differing top-level value still writes"
    );
}

/// A failed item read proves nothing about the login the store holds, so a
/// refusal over a plain file keeps its capture advice, though this store holds
/// the very login the item holds.
#[test]
fn a_first_create_over_a_plain_file_with_an_unreadable_item_keeps_the_capture_advice() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();
    plain_live_file(&sample_creds("file-acc", "file-ref"));
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::create_profile_from_login(
        &mut config,
        "work".to_string(),
        Default::default(),
        None,
        sample_creds("item-acc", "item-ref"),
        None,
        None,
    )
    .expect_err("the file guard refuses");

    assert_eq!(
        format!("{err:#}"),
        "profile 'work' not created, the attempt was rolled back: the live \
         ~/.claude/.credentials.json holds a login no profile owns. Save it first with 'clauth \
         capture work', or with the '+ capture current login' row on the '+ new' form: refusing \
         to replace .credentials.json: live file differs from profile 'work'"
    );
    assert_eq!(
        short_form(&err),
        "save the live login first: use the '+ capture current login' row"
    );
}

/// An item that cannot be read may hold an unsaved login, and the install a
/// capture runs would replace it unread, so a failed read refuses every
/// capture that holds a login, with the read's failure as the error.
#[test]
fn a_failed_item_read_refuses_a_capture_alone_and_beside_a_live_login() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("nothing readable to capture");

    assert_eq!(
        err.to_string(),
        "could not read the macOS Keychain, so nothing was captured"
    );
    assert_eq!(
        format!("{err:#}"),
        "could not read the macOS Keychain, so nothing was captured: Keychain read failed \
         (security exit 36): the keychain is locked or cannot show a prompt \
         (errSecInteractionNotAllowed). It clears once the keychain is unlocked. Retry once it has"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );

    let live = plain_live_file(&sample_creds("file-acc", "file-ref"));
    let file_bytes = std::fs::read(&live).expect("live bytes");
    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("the install would replace an item it never read");
    assert_eq!(
        err.to_string(),
        "could not read the macOS Keychain, so nothing was captured"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the unread item keeps its login"
    );
    assert_eq!(
        std::fs::read(&live).expect("live bytes"),
        file_bytes,
        "the file keeps its login"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );
}

/// An endpoint and key with no login put nothing over the unread item, so a
/// failed read leaves them to capture.
#[test]
fn a_failed_item_read_captures_an_endpoint_with_no_login() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();
    let settings = crate::claude::claude_settings_path().expect("settings path");
    std::fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &settings,
        serde_json::json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://api.example.com",
                "ANTHROPIC_AUTH_TOKEN": "sk-endpoint",
            }
        })
        .to_string(),
    )
    .expect("settings");
    let mut config = crate::profile::load_config().expect("config");

    crate::actions::capture_current_login(&mut config, "work", false)
        .expect("no login to protect the item from");

    let profile = config
        .find(&ProfileName::from("work"))
        .expect("the capture lands");
    assert_eq!(
        (profile.base_url.as_deref(), profile.api_key.as_deref()),
        (Some("https://api.example.com"), Some("sk-endpoint"))
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the unread item keeps its login"
    );
}

/// A capture whose snapshot read the item, then whose install's read fails:
/// the sink refuses as a capture, in the capture's own words, with the
/// created profile rolled back. The item's login is the thing at stake, so
/// nothing replaces it unread.
#[test]
fn a_capture_whose_install_read_fails_refuses_as_a_capture() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let keychain = std::sync::Arc::new(FakeKeychain::arm(Some(&unsaved_item())));
    crate::actions::set_seed_order_hook("work", {
        let keychain = std::sync::Arc::clone(&keychain);
        std::sync::Arc::new(move |_| keychain.lock_reads())
    });
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("the install would replace an item it never read");

    assert_eq!(
        format!("{err:#}"),
        "profile 'work' not created, the attempt was rolled back: could not read the macOS \
         Keychain, so nothing was captured: Keychain read failed (security exit 36): the \
         keychain is locked or cannot show a prompt (errSecInteractionNotAllowed). It clears \
         once the keychain is unlocked. Retry once it has"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the unread item keeps its login"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );
}

/// A capture into the ACTIVE profile whose item read fails at the relink's
/// install: the store already took the login, so the refusal is the
/// relink's, never "nothing was captured".
#[test]
fn a_capture_into_the_active_profile_whose_relink_read_fails_refuses_as_a_relink() {
    let home = HomeSandbox::new();
    let keychain = std::sync::Arc::new(FakeKeychain::arm(Some(&unsaved_item())));
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-work"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    // `work` is active and stores an older pair of the account the item's
    // login belongs to, so the capture saves into it.
    let mut work = crate::profile::Profile::new("work".to_string(), None, None);
    work.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: Some(1_000),
            scopes: None,
            subscription_type: None,
            ..OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&work).expect("save work");
    crate::profile::save_app_state(&crate::profile::AppState {
        active_profile: Some("work".into()),
        profiles: vec![ProfileName::from("work")],
        ..Default::default()
    })
    .expect("state");
    crate::profile_cache::write_profile_cache(
        &ProfileName::from("work"),
        crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        &"uuid-work".to_string(),
    );
    std::fs::write(
        crate::profile::home_dir()
            .expect("home")
            .join(".claude.json"),
        br#"{"numStartups":1,"oauthAccount":{"accountUuid":"uuid-work"}}"#,
    )
    .expect("write ~/.claude.json");
    // The item read fails at the relink's install: the seed hook locks the
    // reads after the snapshot read and before the store write.
    crate::actions::set_seed_order_hook("work", {
        let keychain = std::sync::Arc::clone(&keychain);
        std::sync::Arc::new(move |_| keychain.lock_reads())
    });
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("the relink refuses the unread item");

    assert_eq!(
        format!("{err:#}"),
        "could not read the macOS Keychain, and it may hold a login no clauth account has \
         saved; not relinking, so that login is not lost"
    );
    assert_eq!(
        crate::profile::load_profile(&ProfileName::from("work"))
            .expect("load")
            .refresh_token()
            .map(str::to_string)
            .as_deref(),
        Some("item-ref"),
        "the store took the login before the relink refused"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the unread item keeps its login"
    );
}

/// A login beside an endpoint is still a login the install would put over the
/// unread item.
#[test]
fn a_failed_item_read_refuses_a_login_beside_an_endpoint() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();
    plain_live_file(&sample_creds("file-acc", "file-ref"));
    let settings = crate::claude::claude_settings_path().expect("settings path");
    std::fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &settings,
        serde_json::json!({ "env": { "ANTHROPIC_BASE_URL": "https://api.example.com" } })
            .to_string(),
    )
    .expect("settings");
    let mut config = crate::profile::load_config().expect("config");

    let err = crate::actions::capture_current_login(&mut config, "work", false)
        .expect_err("the install would replace an item it never read");

    assert_eq!(
        err.to_string(),
        "could not read the macOS Keychain, so nothing was captured"
    );
    assert_eq!(keychain.bare_item(), Some(format!("{}\n", unsaved_item())));
}

/// The CLI's sentence ends in what the rollback left, for every guard.
#[test]
fn a_first_account_refusal_ends_in_what_the_rollback_left() {
    use crate::actions::{FirstAccountGuard, FirstAccountRefusal};
    let text = |guard| {
        FirstAccountRefusal::new(
            &"work".into(),
            guard,
            " (rollback could not remove the profile directory: denied)".to_string(),
        )
        .to_string()
    };
    assert_eq!(
        text(FirstAccountGuard::KeychainItem),
        "profile 'work' not created, the attempt was rolled back: the macOS Keychain holds a \
         login no profile owns. Save it first with 'clauth capture <name>' under another name, \
         or with the '+ capture current login' row on the '+ new' form (rollback could not \
         remove the profile directory: denied)"
    );
    assert_eq!(
        text(FirstAccountGuard::LiveFile),
        "profile 'work' not created, the attempt was rolled back: the live \
         ~/.claude/.credentials.json holds a login no profile owns. Save it first with 'clauth \
         capture work', or with the '+ capture current login' row on the '+ new' form (rollback \
         could not remove the profile directory: denied)"
    );
    assert_eq!(
        text(FirstAccountGuard::LiveFileBesideItem),
        "profile 'work' not created, the attempt was rolled back: the live \
         ~/.claude/.credentials.json holds a different login from the macOS Keychain, and Claude \
         Code reads the Keychain first. Move that file out of ~/.claude, then run 'clauth \
         capture work' again (rollback could not remove the profile directory: denied)"
    );
}

/// A capture refuses a failed read under every path to its settle, with the
/// read's own cause.
#[test]
fn a_failed_item_read_refuses_a_capture_with_its_cause() {
    use crate::claude::{
        BareItemWriter, settle_bare_keychain_item, settle_bare_keychain_item_off_loop,
    };
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();

    let refused = "could not read the macOS Keychain, so nothing was captured: Keychain read \
                   failed (security exit 36): the keychain is locked or cannot show a prompt \
                   (errSecInteractionNotAllowed). It clears once the keychain is unlocked. \
                   Retry once it has";
    let err = settle_bare_keychain_item(BareItemWriter::Capture).expect_err("a capture refuses");
    assert_eq!(format!("{err:#}"), refused);
    let err =
        settle_bare_keychain_item_off_loop(BareItemWriter::Capture).expect_err("a capture refuses");
    assert_eq!(format!("{err:#}"), refused);
}

/// A failed read refuses the capture, but the live file's login is still
/// unsaved: the row stays up for the press to explain, and no refresh toasts.
#[test]
fn a_failed_item_read_keeps_the_capture_row_up_without_a_toast() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    keychain.lock_reads();
    let mut app = crate::tui::App::new(crate::profile::load_config().expect("config"));

    app.refresh_unsaved_live_login();
    assert!(!app.unsaved_live_login, "no live login, nothing to offer");

    plain_live_file(&sample_creds("file-acc", "file-ref"));
    app.refresh_unsaved_live_login();
    assert!(app.unsaved_live_login, "the file's login stays offered");
    assert!(app.toasts.is_empty(), "a refresh never toasts");
}

/// A failed roster write on a first capture removes the live link it
/// published instead of detaching it: the item already serves the login, and
/// a detached plaintext file would read as a foreign login after Claude
/// Code's next refresh and refuse every later capture. With no live file, a
/// retry after the item rotates succeeds.
#[test]
fn a_failed_first_roster_write_removes_the_link_and_retry_after_rotation_succeeds() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let mut config = crate::profile::load_config().expect("config");
    {
        let _fail = crate::profile::FailAppStateSave::new(&home);
        crate::actions::capture_current_login(&mut config, "work", false).expect_err("fail");
    }
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    assert!(
        live.symlink_metadata().is_err(),
        "the undo removes the link: no live file remains"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );
    assert!(
        crate::profile::load_app_state()
            .expect("state")
            .profiles
            .is_empty(),
        "no roster row"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the item still serves the login, untouched"
    );

    put_blob_at(super::SERVICE, "fake-keychain-account", &rotated_item()).expect("rotate");
    let captured =
        crate::actions::capture_current_login(&mut config, "work", false).expect("retry");
    assert!(
        captured.active,
        "the retried capture activates the first account"
    );
    assert!(
        live.symlink_metadata()
            .expect("the link the retry published")
            .file_type()
            .is_symlink(),
        "the live link is back after the retry"
    );
}

/// A live regular file that predates the create keeps the detach: the undo
/// does not remove a file the create did not make, and the login the live
/// slot served stays readable as a regular file once its store is gone.
#[test]
fn a_live_file_that_predates_the_create_keeps_the_detach() {
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    std::fs::create_dir_all(live.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &live,
        serde_json::to_vec(&sample_creds("item-acc", "item-ref")).expect("serialize"),
    )
    .expect("pre-existing live file");
    let mut config = crate::profile::load_config().expect("config");
    {
        let _fail = crate::profile::FailAppStateSave::new(&home);
        crate::actions::capture_current_login(&mut config, "work", false).expect_err("fail");
    }

    let meta = live.symlink_metadata().expect("the live file remains");
    assert!(
        !meta.file_type().is_symlink(),
        "the undo detached the link to a regular file"
    );
    let parsed: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(&live).expect("read live")).expect("parse live");
    assert_eq!(
        parsed
            .claude_ai_oauth
            .expect("login")
            .refresh_token
            .as_deref(),
        Some("item-ref"),
        "the login the live slot served stays readable"
    );
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile dir"
    );
    assert!(
        crate::profile::load_app_state()
            .expect("state")
            .profiles
            .is_empty(),
        "no roster row"
    );
    assert_eq!(
        keychain.bare_item(),
        Some(format!("{}\n", unsaved_item())),
        "the item is untouched by the detach"
    );
}

// ── writes over an item clauth could not read ───────────────────────────────

/// One login, marked so a test can tell whose bytes the item holds.
fn unread_login(mark: &str) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": format!("at-{mark}"),
            "refreshToken": format!("rt-{mark}"),
            "expiresAt": 1_900_000_000_000_u64,
            "scopes": ["user:inference", "user:profile"],
            "subscriptionType": "max"
        }
    })
}

/// Whether the item holds `mark`'s login, read off the fake's raw bytes.
fn item_holds(keychain: &FakeKeychain, mark: &str) -> bool {
    keychain
        .bare_item()
        .is_some_and(|item| item.contains(&format!("rt-{mark}")))
}

/// A sandboxed keychain whose item clauth wrote, reads refused with `code`.
fn item_clauth_wrote(code: i32) -> (HomeSandbox, FakeKeychain) {
    let home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    super::keychain_install(&unread_login("ours"), |_| true).expect("the first write lands");
    keychain.fail_reads(code);
    (home, keychain)
}

const UNREAD_REFUSAL: &str = "could not read the macOS Keychain, and it may hold a login no \
                              clauth account has saved; not switching, so that login is not \
                              lost; run the command again from a terminal to choose";

/// `security` prints the modified time beside the created time: only `mdat`
/// answers, off the bytes measured on macOS 27.0.1.
#[test]
fn the_modified_time_reads_off_the_attributes_security_prints() {
    let attributes = "keychain: \"/Users/x/Library/Keychains/login.keychain-db\"\n\
        class: \"genp\"\n\
        attributes:\n    \
        \"acct\"<blob>=\"probeuser\"\n    \
        \"cdat\"<timedate>=0x32303236313130363131323634315A00  \"20261106112641Z\\000\"\n    \
        \"mdat\"<timedate>=0x32303236313130363131323733355A00  \"20261106112735Z\\000\"\n    \
        \"svce\"<blob>=\"mdatprobe\"\n";
    assert_eq!(super::parse_mdat(attributes), Some("20261106112735Z"));
    assert_eq!(super::parse_mdat("attributes:\n"), None);
}

/// The real attributes line ends the printed value with a literal NUL byte
/// (the hex's trailing `00`), which the parse strips: the record and the
/// proof compare the same clean value.
#[test]
fn the_modified_time_parse_strips_the_real_nul() {
    let attributes = "keychain: \"/Users/x/Library/Keychains/login.keychain-db\"\n\
        class: \"genp\"\n\
        attributes:\n    \
        \"mdat\"<timedate>=0x32303236313130363131323733355A00  \"20261106112735Z\0\"\n    \
        \"svce\"<blob>=\"mdatprobe\"\n";
    assert_eq!(super::parse_mdat(attributes), Some("20261106112735Z"));
}

#[test]
fn a_write_over_an_unread_item_with_no_record_of_ours_refuses() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    let err = super::keychain_install(&unread_login("new"), |_| true).expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(item_holds(&keychain, "theirs"), "the item is untouched");
}

#[test]
fn a_write_over_an_unread_item_that_changed_since_ours_refuses() {
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.foreign_write(&unread_login("refreshed"));

    let err = super::keychain_install(&unread_login("new"), |_| true).expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(item_holds(&keychain, "refreshed"), "the item is untouched");
}

#[test]
fn a_write_over_an_unread_item_unchanged_since_ours_lands() {
    let (_home, keychain) = item_clauth_wrote(36);

    assert!(super::keychain_install(&unread_login("new"), |_| true).expect("lands"));

    assert!(
        item_holds(&keychain, "new"),
        "the proof lets the write land"
    );
}

/// The proof follows clauth's latest write, not its first: each landed write
/// moves the record, or the second unread write would read as changed.
#[test]
fn every_landed_write_moves_the_record() {
    let (_home, keychain) = item_clauth_wrote(36);

    super::keychain_install(&unread_login("second"), |_| true).expect("lands");
    super::keychain_install(&unread_login("third"), |_| true).expect("lands");

    assert!(item_holds(&keychain, "third"));
}

/// The record outlives this process, and only its owner can read it.
#[test]
fn the_record_lands_in_clauth_dir_readable_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_home, _keychain) = item_clauth_wrote(36);

    let path = super::item_stamp_path().expect("the path resolves");
    let mode = std::fs::metadata(&path)
        .expect("the record exists")
        .permissions()
        .mode();

    assert_eq!(mode & 0o777, 0o600);
}

/// A person's `replace`, or the daemon: the permit lands the write, and ends
/// with its placement.
#[test]
fn the_permit_replaces_an_unread_item_and_ends_with_its_placement() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.foreign_write(&unread_login("refreshed"));

    {
        let _permit = BareItemPlacement::enter(None).replacing_unread();
        // A settle's own placement nests under the permit and keeps it.
        {
            let _settled = BareItemPlacement::enter(None);
            super::keychain_install(&unread_login("first"), |_| true).expect("lands");
        }
        assert!(item_holds(&keychain, "first"));
        keychain.foreign_write(&unread_login("again"));
        super::keychain_install(&unread_login("second"), |_| true).expect("lands");
        assert!(item_holds(&keychain, "second"));
    }

    keychain.foreign_write(&unread_login("refreshed"));
    super::keychain_install(&unread_login("third"), |_| true).expect_err("the permit ended");
    assert!(item_holds(&keychain, "refreshed"));
}

/// Token rotation keeps today's rule with no permit: it names its own loss on
/// the event line and writes.
#[test]
fn a_rotation_mirror_writes_over_an_unread_item_with_no_permit() {
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.foreign_write(&unread_login("refreshed"));
    let rotated: ClaudeCredentials =
        serde_json::from_value(unread_login("rotated")).expect("a login");

    super::keychain_mirror_rotation(&rotated).expect("the mirror writes");

    assert!(item_holds(&keychain, "rotated"));
}

/// Exit 1 is a failure the old sign-out deleted over.
#[test]
fn a_sign_out_over_an_unread_item_that_changed_refuses() {
    let (_home, keychain) = item_clauth_wrote(1);
    keychain.foreign_write(&unread_login("refreshed"));

    let err = super::keychain_sign_out(false, |_| true, |_| false).expect_err("refuses");

    assert_eq!(
        format!("{err:#}"),
        UNREAD_REFUSAL.replace("not switching", "not signing out")
    );
    assert!(item_holds(&keychain, "refreshed"), "the item stays");
}

#[test]
fn a_sign_out_over_an_unread_item_unchanged_since_ours_lands() {
    let (_home, keychain) = item_clauth_wrote(1);

    assert!(super::keychain_sign_out(false, |_| true, |_| false).expect("lands"));

    assert_eq!(keychain.bare_item(), None);
}

#[test]
fn the_permit_signs_out_an_unread_item() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);
    keychain.foreign_write(&unread_login("refreshed"));

    let _permit = BareItemPlacement::enter(None).replacing_unread();
    assert!(super::keychain_sign_out(false, |_| true, |_| false).expect("lands"));

    assert_eq!(keychain.bare_item(), None);
}

/// Exit 36 leaves the item alone, so `clauth delete` keeps working over ssh:
/// changed or not, nothing refuses and nothing is deleted.
#[test]
fn a_sign_out_over_exit_36_leaves_the_item_and_goes_on() {
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.foreign_write(&unread_login("refreshed"));

    assert!(!super::keychain_sign_out(false, |_| true, |_| false).expect("skips"));

    assert!(item_holds(&keychain, "refreshed"), "the item stays");
}

/// The settle asks before anything moves. Only a settle under the daemon's
/// permit keeps the old rule.
#[test]
fn a_changed_unread_item_asks_every_writer_but_a_capture() {
    use crate::claude::{
        BareItemPlacement, BareItemSettle, BareItemSettled, BareItemUnplaced, BareItemWriter,
        settle_bare_keychain_item, settle_bare_keychain_item_off_loop,
    };
    let (_home, keychain) = item_clauth_wrote(1);
    keychain.foreign_write(&unread_login("refreshed"));
    let writers = [
        BareItemWriter::Switch,
        BareItemWriter::SignOut,
        BareItemWriter::Relink,
    ];

    for writer in writers {
        assert_eq!(
            settle_bare_keychain_item(writer).expect("the settle answers"),
            BareItemSettle::NeedsChoice(BareItemUnplaced::Unread),
            "{writer:?}"
        );
        let refused = settle_bare_keychain_item_off_loop(writer).expect_err("nobody to ask");
        assert_eq!(
            format!("{refused:#}"),
            format!("{:#}", BareItemUnplaced::Unread.refusal(writer)),
            "{writer:?}"
        );
    }

    let _permit = BareItemPlacement::enter(None).replacing_unread();
    for writer in writers {
        assert_eq!(
            settle_bare_keychain_item_off_loop(writer).expect("the daemon goes on"),
            BareItemSettled::default(),
            "{writer:?}"
        );
    }
}

/// Exit 36 leaves the item alone on a sign-out, so there is nothing to ask;
/// a write over the same item still asks.
#[test]
fn exit_36_over_a_changed_item_settles_a_sign_out_and_asks_a_write() {
    use crate::claude::{
        BareItemSettle, BareItemSettled, BareItemUnplaced, BareItemWriter,
        settle_bare_keychain_item,
    };
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.foreign_write(&unread_login("refreshed"));

    assert_eq!(
        settle_bare_keychain_item(BareItemWriter::SignOut).expect("the sign-out goes on"),
        BareItemSettle::Settled(BareItemSettled::default())
    );
    for writer in [BareItemWriter::Switch, BareItemWriter::Relink] {
        assert_eq!(
            settle_bare_keychain_item(writer).expect("the settle answers"),
            BareItemSettle::NeedsChoice(BareItemUnplaced::Unread),
            "{writer:?}"
        );
    }
}

/// A proved item settles for every writer but a capture: a capture exists to
/// save the login, and an unread one cannot be saved.
#[test]
fn an_unread_item_unchanged_since_ours_settles_every_writer_but_a_capture() {
    use crate::claude::{
        BareItemSettle, BareItemSettled, BareItemWriter, settle_bare_keychain_item,
    };
    let (_home, _keychain) = item_clauth_wrote(36);

    for writer in [
        BareItemWriter::Switch,
        BareItemWriter::SignOut,
        BareItemWriter::Relink,
    ] {
        assert_eq!(
            settle_bare_keychain_item(writer).expect("the write goes on"),
            BareItemSettle::Settled(BareItemSettled::default()),
            "{writer:?}"
        );
    }
    let err = settle_bare_keychain_item(BareItemWriter::Capture).expect_err("a capture refuses");
    assert!(
        format!("{err:#}")
            .starts_with("could not read the macOS Keychain, so nothing was captured"),
        "{err:#}"
    );
}

/// A person's `replace` answers for the item as the question found it: a
/// login written after the answer refuses instead of being replaced.
#[test]
fn a_replace_answer_bound_to_the_question_time_refuses_over_a_newer_login() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);
    let as_of = super::unread_bare_item_modified_at();
    keychain.foreign_write(&unread_login("refreshed"));

    let _permit = BareItemPlacement::enter(None).replacing_unread_as_of(as_of);
    let err = super::keychain_install(&unread_login("new"), |_| true).expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(item_holds(&keychain, "refreshed"), "the newer login stays");
}

/// The same answer still lands while the item's modified time equals what
/// the question read.
#[test]
fn a_replace_answer_lands_while_the_item_still_holds_the_question_time() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);
    let as_of = super::unread_bare_item_modified_at();

    let _permit = BareItemPlacement::enter(None).replacing_unread_as_of(as_of);
    super::keychain_install(&unread_login("new"), |_| true).expect("lands");

    assert!(item_holds(&keychain, "new"));
}

/// An answer that bound to nothing refuses over an item the record does not
/// prove: another program wrote it after clauth's write.
#[test]
fn a_replace_answer_with_no_question_time_refuses_over_a_foreign_write() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);
    keychain.foreign_write(&unread_login("refreshed"));

    let _permit = BareItemPlacement::enter(None).replacing_unread_as_of(None);
    let err = super::keychain_install(&unread_login("new"), |_| true).expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(item_holds(&keychain, "refreshed"), "the newer login stays");
}

/// clauth's own recorded write after the question leaves the item provably
/// clauth's: the answer still lands, as a write with no answer would.
#[test]
fn a_replace_answer_lands_over_a_later_write_clauth_recorded() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);
    let as_of = super::unread_bare_item_modified_at();
    {
        let _daemon = BareItemPlacement::enter(None).replacing_unread();
        super::keychain_install(&unread_login("mirror"), |_| true).expect("clauth's write lands");
    }

    let _permit = BareItemPlacement::enter(None).replacing_unread_as_of(as_of);
    super::keychain_install(&unread_login("new"), |_| true).expect("lands");

    assert!(item_holds(&keychain, "new"));
}

/// A question whose modified-time read gave nothing still lands over an item
/// the record proves clauth's own: the record is the proof, not the answer.
#[test]
fn a_replace_answer_with_no_question_time_lands_over_a_record_proven_item() {
    use crate::claude::BareItemPlacement;
    let (_home, keychain) = item_clauth_wrote(1);

    let _permit = BareItemPlacement::enter(None).replacing_unread_as_of(None);
    super::keychain_install(&unread_login("new"), |_| true).expect("lands");

    assert!(
        item_holds(&keychain, "new"),
        "the item is clauth's to replace"
    );
}

/// Exit 44 at the write stays a write: the item is gone, so there is
/// nothing to lose, and the write creates it afresh.
#[test]
fn a_replace_answer_still_writes_over_an_item_absent_at_the_write() {
    use crate::claude::BareItemPlacement;
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    keychain.fail_reads(1);

    let _permit = BareItemPlacement::enter(None)
        .replacing_unread_as_of(Some("whatever-the-question-read".to_string()));
    super::keychain_install(&unread_login("new"), |_| true).expect("the write creates the item");

    assert!(item_holds(&keychain, "new"));
}

/// A read that failed WITH BYTES keeps the old rule at the write: the bytes
/// land in the quarantine file first, then the write heals the item, with no
/// record and no permit.
#[test]
fn an_unparseable_item_keeps_the_old_rule_and_quarantines_the_bytes() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    super::fake::write(
        super::SERVICE,
        "{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-TRUNC",
    );

    super::keychain_install(&unread_login("new"), |_| true).expect("the old rule writes");

    assert!(item_holds(&keychain, "new"), "the write heals the item");
    let quarantine = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("keychain-quarantine");
    let mut saved = std::fs::read_dir(&quarantine)
        .expect("the quarantine dir")
        .map(|entry| entry.expect("an entry").path());
    let path = saved.next().expect("one quarantine file");
    assert!(
        saved.next().is_none(),
        "one quarantine file, got more in {}",
        quarantine.display()
    );
    assert_eq!(
        std::fs::read(&path).expect("the quarantined bytes"),
        b"{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-TRUNC\n",
        "the quarantine file holds the bytes exactly as `security -w` printed them"
    );
}

/// The sign-out keeps the old rule over unparseable bytes too: quarantine
/// first, then delete.
#[test]
fn a_sign_out_over_an_unparseable_item_quarantines_then_deletes() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    super::fake::write(super::SERVICE, "not json");

    assert!(super::keychain_sign_out(false, |_| true, |_| false).expect("deletes"));

    assert_eq!(keychain.bare_item(), None, "the item is gone");
    let quarantine = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("keychain-quarantine");
    let saved: Vec<PathBuf> = std::fs::read_dir(&quarantine)
        .expect("the quarantine dir")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    assert_eq!(saved.len(), 1, "one quarantine file");
    assert_eq!(
        std::fs::read(&saved[0]).expect("the quarantined bytes"),
        b"not json\n",
        "the quarantine file holds the bytes exactly as `security -w` printed them"
    );
}

/// The settle keeps the old rule over a read that failed with bytes, for
/// every writer but a capture: the write goes on (the sink quarantines);
/// a capture's refusal does not move.
#[test]
fn an_unparseable_item_settles_every_writer_but_a_capture() {
    use crate::claude::{
        BareItemSettle, BareItemSettled, BareItemWriter, settle_bare_keychain_item,
    };
    let _home = HomeSandbox::new();
    let _keychain = FakeKeychain::arm(None);
    super::fake::write(super::SERVICE, "not json");

    for writer in [
        BareItemWriter::Switch,
        BareItemWriter::SignOut,
        BareItemWriter::Relink,
    ] {
        assert_eq!(
            settle_bare_keychain_item(writer).expect("the old rule goes on"),
            BareItemSettle::Settled(BareItemSettled::default()),
            "{writer:?}"
        );
    }
    let err = settle_bare_keychain_item(BareItemWriter::Capture).expect_err("a capture refuses");
    assert!(
        format!("{err:#}")
            .starts_with("could not read the macOS Keychain, so nothing was captured"),
        "{err:#}"
    );
}

/// A switch onto a profile that stores no login performs a sign-out, whose
/// settle over exit 36 goes on and leaves the item alone: the command no
/// longer refuses with the unread-item question nobody can answer.
#[test]
fn a_switch_onto_a_loginless_target_goes_on_over_exit_36() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    for name in ["work", "empty"] {
        let mut profile = Profile::new(name.to_string(), None, None);
        if name == "work" {
            profile.credentials = Some(sample_creds("at-work", "rt-work"));
        }
        save_profile(&profile).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "empty".into()],
        ..AppState::default()
    })
    .expect("state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link");
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    let switched = crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("empty"),
        std::io::empty(),
    );

    switched.expect("the sign-out settle goes on over exit 36, so the switch completes");
    assert!(
        UnreadRoute::config().state.active_profile.as_deref() == Some("empty"),
        "the switch landed"
    );
    assert!(
        item_holds(&keychain, "theirs"),
        "exit 36 leaves the item alone"
    );
}

// ── every route over an item clauth could not read ──────────────────────────

/// `work` active and linked, `other` beside it, each with its own stored login,
/// and an item reads fail on with a code of the test's.
struct UnreadRoute {
    home: HomeSandbox,
    keychain: FakeKeychain,
    live: PathBuf,
    bytes_before: Vec<Vec<u8>>,
}

impl UnreadRoute {
    /// The item holds a login no store saved, and clauth holds no record of it.
    fn new(code: i32) -> Self {
        let home = HomeSandbox::new();
        Self::accounts();
        let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
        keychain.fail_reads(code);
        Self::rig(home, keychain)
    }

    /// The item is what clauth last wrote.
    fn proved(code: i32) -> Self {
        let home = HomeSandbox::new();
        Self::accounts();
        let keychain = FakeKeychain::arm(None);
        super::keychain_install(&unread_login("ours"), |_| true).expect("the first write lands");
        keychain.fail_reads(code);
        Self::rig(home, keychain)
    }

    fn accounts() {
        use crate::profile::{AppState, Profile, save_app_state, save_profile};
        let mut profiles = Vec::new();
        for name in ["work", "other"] {
            let mut profile = Profile::new(name.to_string(), None, None);
            profile.credentials = Some(sample_creds(&format!("at-{name}"), &format!("rt-{name}")));
            save_profile(&profile).expect("save profile");
            profiles.push(ProfileName::from(name));
        }
        save_app_state(&AppState {
            active_profile: Some("work".into()),
            profiles,
            ..AppState::default()
        })
        .expect("save state");
        crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link");
    }

    fn rig(home: HomeSandbox, keychain: FakeKeychain) -> Self {
        let live = crate::profile::claude_dir()
            .expect("claude dir")
            .join(".credentials.json");
        let mut rig = Self {
            home,
            keychain,
            live,
            bytes_before: Vec::new(),
        };
        rig.bytes_before = rig.bytes();
        rig
    }

    fn store(name: &str) -> PathBuf {
        crate::profile::profile_dir(&ProfileName::from(name))
            .expect("dir")
            .join("credentials.json")
    }

    /// The two stores and the live slot, as they read now.
    fn bytes(&self) -> Vec<Vec<u8>> {
        [Self::store("work"), Self::store("other"), self.live.clone()]
            .iter()
            .map(|path| std::fs::read(path).unwrap_or_default())
            .collect()
    }

    fn config() -> AppConfig {
        crate::profile::load_config().expect("config")
    }

    fn handle() -> crate::profile::ConfigHandle {
        std::sync::Arc::new(crate::lockorder::RankedMutex::new(Self::config()))
    }

    fn active() -> Option<ProfileName> {
        crate::profile::load_app_state()
            .expect("state")
            .active_profile
    }

    fn assert_nothing_moved(&self) {
        assert!(
            item_holds(&self.keychain, "theirs"),
            "the item is untouched"
        );
        assert_eq!(Self::active(), Some(ProfileName::from("work")));
        assert_eq!(self.bytes(), self.bytes_before, "no store or link moved");
    }

    fn assert_reported(err: &anyhow::Error) {
        assert!(
            err.is::<crate::FailureReported>(),
            "the settle refused, before anything ran: {err:#}"
        );
    }
}

/// `args` as a `clauth login` command line.
fn login_args(args: &[&str]) -> crate::cli::LoginArgs {
    use clap::Parser as _;
    let argv = std::iter::once("clauth").chain(args.iter().copied());
    match crate::cli::Cli::parse_from(argv).command {
        Some(crate::cli::Command::Login(args)) => args,
        other => panic!("{args:?} must reach login, got {other:?}"),
    }
}

#[test]
fn a_cli_switch_refuses_above_its_gate() {
    let route = UnreadRoute::new(36);

    let err = crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("other"),
        std::io::empty(),
    )
    .expect_err("nobody can answer");

    UnreadRoute::assert_reported(&err);
    route.assert_nothing_moved();
}

#[test]
fn a_cli_switch_over_an_item_clauth_wrote_lands() {
    let route = UnreadRoute::proved(36);

    crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("other"),
        std::io::empty(),
    )
    .expect("the item is clauth's own");

    assert!(item_holds(&route.keychain, "other"));
    assert_eq!(UnreadRoute::active(), Some(ProfileName::from("other")));
}

/// A switch onto the active account writes the item when the live slot serves
/// a login another account stores: the settle sees that too.
#[test]
fn a_cli_switch_onto_the_active_account_settles_the_relink_it_will_write() {
    let route = UnreadRoute::new(36);
    std::fs::remove_file(&route.live).expect("drop the link");
    plain_live_file(&sample_creds("at-other", "rt-other"));
    assert!(crate::claude::live_login_saved_elsewhere(
        &ProfileName::from("work")
    ));

    let err = crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("work"),
        std::io::empty(),
    )
    .expect_err("nobody can answer");

    UnreadRoute::assert_reported(&err);
    assert!(item_holds(&route.keychain, "theirs"));
}

/// A switch onto the active account with nothing to relink reads the item once,
/// for a rolling bearer left behind, and an unread one stops nothing.
#[test]
fn a_cli_switch_onto_the_active_account_with_nothing_to_write_asks_nothing() {
    let route = UnreadRoute::new(36);

    crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("work"),
        std::io::empty(),
    )
    .expect("nothing to do");

    assert_eq!(route.keychain.reads(), 1);
    route.assert_nothing_moved();
}

/// The reconcile's `save it into the active account` keeps a capture's refusal:
/// nothing saved, nothing written.
#[test]
fn a_cli_save_of_the_live_login_refuses_before_the_store_moves() {
    let route = UnreadRoute::new(36);
    let _endpoints = answered_lookups(&route.home);
    std::fs::remove_file(&route.live).expect("drop the link");
    plain_live_file(&sample_creds("at-new", "rt-new"));

    let err = crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("work"),
        std::io::Cursor::new(b"y\n".to_vec()),
    )
    .expect_err("an unread item stops the save");

    UnreadRoute::assert_reported(&err);
    assert!(item_holds(&route.keychain, "theirs"));
    assert_eq!(
        std::fs::read(UnreadRoute::store("work")).expect("store"),
        route.bytes_before[0],
        "the store keeps its login"
    );
}

/// The first account's refusal lands before the browser opens: a finished
/// login is what it would otherwise waste.
#[test]
fn a_first_login_refuses_before_the_browser() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    let err = crate::cmd_login(login_args(&["login", "work"])).expect_err("refuses");

    UnreadRoute::assert_reported(&err);
    assert!(item_holds(&keychain, "theirs"));
    assert!(
        !crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "no profile"
    );
}

#[test]
fn a_reauth_of_the_active_account_refuses_before_the_browser() {
    let route = UnreadRoute::new(36);

    let err = crate::cmd_login(login_args(&["login", "work"])).expect_err("refuses");

    UnreadRoute::assert_reported(&err);
    route.assert_nothing_moved();
}

/// An api-key account beside nothing else: no `credentials.json`, an api key,
/// and `active` naming it.
fn api_key_route(keychain_code: i32) -> (HomeSandbox, FakeKeychain) {
    use crate::profile::{AppState, Profile, ProfileName, save_app_state, save_profile};
    let home = HomeSandbox::new();
    let mut profile = Profile::new(
        "api".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-old".to_string()),
    );
    profile.credentials = None;
    save_profile(&profile).expect("save api");
    save_app_state(&AppState {
        active_profile: Some(ProfileName::from("api")),
        profiles: vec![ProfileName::from("api")],
        ..AppState::default()
    })
    .expect("state");
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(keychain_code);
    (home, keychain)
}

/// `clauth static-token <api> --clear` on an api-key account relinks onto
/// nothing: the write only signs the item out, and over exit 36 the settle
/// goes on with no question, so the token clears.
#[test]
fn a_static_token_clear_of_an_api_key_account_goes_on_over_exit_36() {
    use crate::profile::{ProfileName, load_app_state, profile_dir};
    let (_home, keychain) = api_key_route(36);
    let sidecar = profile_dir(&ProfileName::from("api"))
        .expect("dir")
        .join("session-token.json");
    std::fs::write(
        &sidecar,
        br#"{"claudeAiOauth":{"accessToken":"sk-static"}}"#,
    )
    .expect("sidecar");

    crate::cmd_static_token_clear("api", true).expect("exit 36 leaves the item alone");

    assert!(item_holds(&keychain, "theirs"), "the item stays");
    assert!(!sidecar.exists(), "the token cleared");
    assert_eq!(
        load_app_state().expect("state").active_profile.as_deref(),
        Some("api"),
        "the account stays active"
    );
}

/// `clauth login <api> --api-key` reauth of an api-key account relinks onto
/// nothing: the write only signs the item out, and over exit 36 the settle
/// goes on with no question, so the re-key lands.
#[test]
fn an_api_key_reauth_of_the_active_account_goes_on_over_exit_36() {
    use crate::profile::{ProfileName, load_profile};
    let (_home, keychain) = api_key_route(36);

    crate::cmd_login(login_args(&[
        "login",
        "api",
        "--api-key",
        "sk-new",
        "--base-url",
        "https://api.example.com",
    ]))
    .expect("exit 36 leaves the item alone");

    assert!(item_holds(&keychain, "theirs"), "the item stays");
    assert_eq!(
        load_profile(&ProfileName::from("api"))
            .expect("profile")
            .api_key
            .as_deref(),
        Some("sk-new"),
        "the re-key landed"
    );
}

/// `clauth login <new> --api-key` as the first account writes no item at
/// all: nothing asks, the account lands and stays unactivated.
#[test]
fn an_api_key_login_as_the_first_account_touches_no_item() {
    use crate::profile::{ProfileName, load_app_state, profile_dir};
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    crate::cmd_login(login_args(&[
        "login",
        "fresh",
        "--api-key",
        "sk-new",
        "--base-url",
        "https://api.example.com",
    ]))
    .expect("the first api-key account lands");

    assert!(item_holds(&keychain, "theirs"), "the item stays");
    assert_eq!(keychain.reads(), 0, "no item read");
    assert!(
        profile_dir(&ProfileName::from("fresh"))
            .expect("dir")
            .exists(),
        "the profile was created"
    );
    assert!(
        load_app_state().expect("state").active_profile.is_none(),
        "the first api-key account stays unactivated"
    );
}

#[test]
fn a_delete_of_the_active_account_refuses_with_nothing_stopped() {
    let route = UnreadRoute::new(1);

    let err = crate::cmd_delete("work", true, false).expect_err("refuses");

    UnreadRoute::assert_reported(&err);
    route.assert_nothing_moved();
    assert!(
        UnreadRoute::config()
            .find(&ProfileName::from("work"))
            .is_some()
    );
}

/// Exit 36 leaves the item alone: the account goes, over ssh too.
#[test]
fn a_delete_of_the_active_account_goes_on_over_exit_36() {
    let route = UnreadRoute::new(36);

    crate::cmd_delete("work", true, false).expect("exit 36 leaves the item alone");

    assert!(
        UnreadRoute::config()
            .find(&ProfileName::from("work"))
            .is_none()
    );
    assert!(item_holds(&route.keychain, "theirs"), "the item stays");
}

#[test]
fn the_static_token_commands_refuse_before_they_touch_a_token() {
    let route = UnreadRoute::new(36);
    let sidecar = UnreadRoute::store("work").with_file_name("session-token.json");
    let mint = br#"{"claudeAiOauth":{"accessToken":"mint-work"}}"#;
    std::fs::write(&sidecar, mint).expect("sidecar");

    for (name, err) in [
        (
            "static-token",
            crate::cmd_static_token("work").expect_err("refuses"),
        ),
        (
            "static-token --clear",
            crate::cmd_static_token_clear("work", true).expect_err("refuses"),
        ),
    ] {
        assert!(err.is::<crate::FailureReported>(), "{name}: {err:#}");
        assert_eq!(std::fs::read(&sidecar).expect("sidecar"), mint, "{name}");
    }
    assert!(item_holds(&route.keychain, "theirs"));
}

#[test]
fn rolling_token_refuses_before_its_arm() {
    let route = UnreadRoute::new(36);

    let err = crate::cmd_rolling_token("work").expect_err("refuses");

    UnreadRoute::assert_reported(&err);
    assert!(
        !crate::profile::load_profile(&ProfileName::from("work"))
            .expect("profile")
            .rolling_token,
        "nothing armed"
    );
    route.assert_nothing_moved();
}

/// A locked read through the MCP tool's switch: nobody to ask, and the reply
/// carries the refusal whole.
#[test]
fn an_mcp_switch_refuses_in_its_reply() {
    let route = UnreadRoute::new(36);

    let err = crate::actions::switch_profile_noninteractive(
        &UnreadRoute::handle(),
        &ProfileName::from("other"),
        None,
        |_: &str, _: Option<&str>| panic!("no refresh runs above a refused settle"),
        None,
    )
    .expect_err("refuses");

    match err.kind {
        crate::actions::SwitchErrorKind::Refused(sentence) => assert_eq!(sentence, UNREAD_REFUSAL),
        other => panic!("a refusal, got {other:?}"),
    }
    route.assert_nothing_moved();
}

/// A REST request runs on a thread of the daemon's own process: it holds no
/// permit, whatever the daemon's legs hold.
#[test]
fn a_rest_switch_answers_the_refusal_with_a_409() {
    use crate::testutil::{TOKEN, body_json, call, ctx_with, req};
    let route = UnreadRoute::new(36);
    let ctx = ctx_with(UnreadRoute::handle());

    let answer = call(
        &ctx,
        &req(
            "POST",
            "/api/v1/switch",
            Some(TOKEN),
            r#"{"profile":"other"}"#,
        ),
    );

    assert_eq!(answer.status, 409);
    let body = body_json(&answer);
    assert_eq!(body["error"], "switch_refused", "{body}");
    assert_eq!(body["reason"], UNREAD_REFUSAL, "{body}");
    route.assert_nothing_moved();
}

#[test]
fn the_daemons_boot_relink_writes_over_an_unread_item() {
    let route = UnreadRoute::new(36);

    crate::daemon::tests::relink_at_boot("work");

    assert!(item_holds(&route.keychain, "work"), "the relink wrote");
    assert!(
        !crate::claude::bare_item_replacing_unread(),
        "the permit ended"
    );
}

/// A refused boot relink reads as a relink in both of its lines: the settle's
/// refusal keeps the startup relink's empty retry tail, and the write's guard
/// refusal says `not relinking`, never `not switching`.
#[test]
fn a_refused_daemons_boot_relink_says_not_relinking() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    for name in ["work", "other"] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(sample_creds(&format!("at-{name}"), &format!("rt-{name}")));
        save_profile(&profile).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "other".into()],
        ..AppState::default()
    })
    .expect("save state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link");
    // A login no store saved, expired by its own clock: the settle cannot
    // place it without a lookup, and the write's guard refuses it.
    let mut item = unsaved_item();
    item["claudeAiOauth"]["expiresAt"] = serde_json::json!(1_000_000_000_000_u64);
    let keychain = FakeKeychain::arm(Some(&item));
    let lines = LogLines::new();
    let capture = lines.capture_here();

    crate::daemon::tests::relink_at_boot("work");

    drop(capture);
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth daemon: the macOS Keychain holds a login no clauth account has saved (its \
             access token expired or was revoked); not relinking, so that login is not lost; save \
             it first with:  clauth capture <name>"
                .to_string(),
            "clauth: the macOS Keychain holds a login no clauth account claims; left it in place"
                .to_string(),
            "clauth daemon: the macOS Keychain holds a login no clauth account has saved; not \
             relinking, so that login is not lost; save it first with:  clauth capture <name>; \
             .credentials.json was not relinked to 'work'"
                .to_string(),
        ]
    );
    assert_eq!(keychain.bare_item(), Some(format!("{item}\n")));
}

/// A sign-out the writer guard refuses surfaces as a failure, never as a
/// sign-out that landed: the forcing relink of an account storing no login
/// leaves the live file and the item exactly as they were.
#[test]
fn a_refused_sign_out_keeps_the_live_file() {
    use crate::claude::{BareItemPlacement, BareItemWriter};
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    let mut work = Profile::new("work".to_string(), None, None);
    work.credentials = Some(sample_creds("at-work", "rt-work"));
    save_profile(&work).expect("save the login account");
    save_profile(&Profile::new(
        "k".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-k".to_string()),
    ))
    .expect("save the key-only account");
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "k".into()],
        ..AppState::default()
    })
    .expect("save state");
    crate::claude::force_link_profile_credentials(&ProfileName::from("work")).expect("link");
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let before = std::fs::read(&live).expect("read the live file");
    let keychain = FakeKeychain::arm(Some(&unsaved_item()));

    let err = {
        let _placed = BareItemPlacement::enter_for(None, BareItemWriter::SignOutOnly);
        crate::claude::force_link_profile_credentials(&ProfileName::from("k"))
            .expect_err("the guard refuses the sign-out")
    };

    assert_eq!(
        format!("{err:#}"),
        "the macOS Keychain holds a login no clauth account has saved; not signing out, so that \
         login is not lost; save it first with:  clauth capture <name>"
    );
    assert_eq!(
        std::fs::read(&live).expect("re-read the live file"),
        before,
        "the live file still holds work's login"
    );
    assert_eq!(keychain.bare_item(), Some(format!("{}\n", unsaved_item())));
}

#[test]
fn the_daemons_switch_drain_writes_over_an_unread_item() {
    let route = UnreadRoute::new(36);

    crate::daemon::tests::drain_queued_switch("other");

    assert_eq!(UnreadRoute::active(), Some(ProfileName::from("other")));
    assert!(item_holds(&route.keychain, "other"), "the switch wrote");
    assert!(
        !crate::claude::bare_item_replacing_unread(),
        "the permit ended"
    );
}

/// A queued switch onto the account already active writes no item, so the
/// drain settles none: every Keychain read can raise a dialog on the Mac's
/// screen.
#[test]
fn the_daemons_switch_drain_onto_the_active_account_reads_no_item() {
    let route = UnreadRoute::new(36);
    let reads = route.keychain.reads();
    let attribute_reads = route.keychain.attribute_reads();

    let queued = crate::daemon::tests::drain_queued_switch("work");

    assert_eq!(queued, Vec::<String>::new(), "the no-op switch landed");
    assert_eq!(route.keychain.reads(), reads, "the drain read no item");
    assert_eq!(
        route.keychain.attribute_reads(),
        attribute_reads,
        "the drain read no modified time"
    );
    route.assert_nothing_moved();
}

#[test]
fn the_daemons_switch_off_drain_signs_out_an_unread_item() {
    let route = UnreadRoute::new(1);

    crate::daemon::tests::drain_queued_switch_off();

    assert_eq!(UnreadRoute::active(), None);
    assert_eq!(route.keychain.bare_item(), None, "the sign-out deleted");
    assert!(
        !crate::claude::bare_item_replacing_unread(),
        "the permit ended"
    );
}

/// The heal leg's own read is what stops it; a read failing between that one
/// and the write's goes on under the leg's permit.
#[test]
fn the_daemons_heal_leg_writes_past_its_own_read() {
    let route = UnreadRoute::new(36);

    let wrote = crate::claude::restore_bare_item(Some(&ProfileName::from("work")), None)
        .expect("the leg writes");

    assert!(wrote);
    assert!(item_holds(&route.keychain, "work"));
    assert!(
        !crate::claude::bare_item_replacing_unread(),
        "the permit ended"
    );
}

#[test]
fn the_prompt_asks_for_an_unread_item_in_its_own_words() {
    use crate::claude::{BareItemUnplaced, BareItemWriter};

    let (lines, choose) =
        crate::actions::bare_item_prompt(&BareItemUnplaced::Unread, BareItemWriter::Switch);

    assert_eq!(
        lines,
        [
            "clauth: could not read the macOS Keychain, and it may hold a login no clauth account \
             has saved",
            "  p  replace  switch anyway; a login only the Keychain holds is lost for good",
            "  c  cancel   leave everything as it is",
            "  tip: run this on the Mac's own screen and allow the Keychain dialog, then clauth \
             can read it",
        ]
    );
    assert_eq!(choose, "choose [p/c]: ");
}

/// Every other question keeps its `save` row.
#[test]
fn the_prompt_keeps_the_save_row_for_a_login_it_read() {
    use crate::claude::{BareItemUnplaced, BareItemWriter};

    let (lines, choose) = crate::actions::bare_item_prompt(
        &BareItemUnplaced::UnknownAccount,
        BareItemWriter::SignOut,
    );

    assert_eq!(
        lines[1..],
        [
            "  s  save     save it as an account (asks for a name if none matches), then sign out",
            "  p  replace  sign out anyway; that account will need a browser login again",
            "  c  cancel   leave everything as it is",
        ]
    );
    assert_eq!(choose, "choose [s/p/c]: ");
}

/// What the prompt over an unread item makes of `lines`, typed in order and
/// then a closed stdin.
fn asked(
    config: &mut AppConfig,
    lines: &[&str],
) -> anyhow::Result<crate::claude::BareItemPlacement> {
    use crate::claude::{BareItemSettle, BareItemUnplaced, BareItemWriter};
    let mut typed: std::collections::VecDeque<String> =
        lines.iter().map(ToString::to_string).collect();
    let mut answers = move || Ok(typed.pop_front().unwrap_or_default());
    crate::actions::bare_item_placement_answering(
        config,
        BareItemWriter::Switch,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Unread),
        Some(&mut answers),
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
}

#[test]
fn the_prompts_replace_lets_the_held_write_land() {
    let route = UnreadRoute::new(36);
    let mut config = UnreadRoute::config();

    let placed = asked(&mut config, &["p\n"]).expect("replace");
    crate::claude::force_link_profile_credentials(&ProfileName::from("other")).expect("lands");

    assert!(item_holds(&route.keychain, "other"));
    drop(placed);
    assert!(
        !crate::claude::bare_item_replacing_unread(),
        "the permit ended"
    );
}

#[test]
fn the_prompts_cancel_leaves_everything() {
    let route = UnreadRoute::new(36);

    let err = asked(&mut UnreadRoute::config(), &["c\n"]).expect_err("cancel");

    UnreadRoute::assert_reported(&err);
    assert!(!crate::claude::bare_item_replacing_unread());
    route.assert_nothing_moved();
}

/// No `save` row stands for an unread login, so `s` is a miss: a second one
/// cancels, as any second miss does.
#[test]
fn the_prompt_takes_no_save_for_an_unread_login() {
    let route = UnreadRoute::new(36);
    let mut config = UnreadRoute::config();

    let err = asked(&mut config, &["s\n", "save\n"]).expect_err("two misses cancel");
    UnreadRoute::assert_reported(&err);
    assert_eq!(route.keychain.reads(), 0, "a miss reads no item to save");

    let _placed = asked(&mut config, &["s\n", "p\n"]).expect("a miss asks once more");
    assert!(crate::claude::bare_item_replacing_unread());
}

/// A closed stdin answers nothing, so it replaces nothing.
#[test]
fn the_prompt_cancels_on_a_closed_stdin() {
    let route = UnreadRoute::new(36);

    let err = asked(&mut UnreadRoute::config(), &[]).expect_err("cancel");

    UnreadRoute::assert_reported(&err);
    route.assert_nothing_moved();
}

/// With no terminal there is no prompt: the refusal goes to stderr and the
/// command fails.
#[test]
fn no_terminal_refuses_an_unread_item() {
    use crate::claude::{BareItemSettle, BareItemUnplaced, BareItemWriter};
    let route = UnreadRoute::new(36);

    let err = crate::actions::bare_item_placement_answering(
        &mut UnreadRoute::config(),
        BareItemWriter::Switch,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Unread),
        None,
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
    .expect_err("nobody can answer");

    UnreadRoute::assert_reported(&err);
    assert!(!crate::claude::bare_item_replacing_unread());
    route.assert_nothing_moved();
}

/// The no-terminal refusal reads nothing at all: the modified time a
/// `replace` would bind to is read only once somebody can answer.
#[test]
fn a_no_terminal_refusal_reads_no_item_attribute() {
    use crate::claude::{BareItemSettle, BareItemUnplaced, BareItemWriter};
    let route = UnreadRoute::new(36);

    let err = crate::actions::bare_item_placement_answering(
        &mut UnreadRoute::config(),
        BareItemWriter::Switch,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Unread),
        None,
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
    .expect_err("nobody can answer");

    UnreadRoute::assert_reported(&err);
    assert_eq!(
        route.keychain.attribute_reads(),
        0,
        "no attribute read to refuse"
    );
}

/// A modified time nothing can read proves nothing, and a write refuses as it
/// does with no record.
#[test]
fn an_attribute_read_that_fails_proves_nothing() {
    let (_home, keychain) = item_clauth_wrote(36);
    keychain.fail_attribute_reads();

    let err = super::keychain_install(&unread_login("new"), |_| true).expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(item_holds(&keychain, "ours"));
}

/// No item at the attribute read (exit 44) has nothing to lose. The read fails
/// at exit 1: a locked keychain's 36 answers that an absent item is absent.
#[test]
fn a_failed_read_over_no_item_writes() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    keychain.fail_reads(1);

    assert!(super::keychain_install(&unread_login("new"), |_| true).expect("lands"));

    assert!(item_holds(&keychain, "new"));
}

/// The record is a convenience: failing to take it costs the next unread
/// write a question, never this write.
#[test]
fn a_failed_stamp_never_fails_the_write() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    keychain.fail_attribute_reads();

    assert!(super::keychain_install(&unread_login("new"), |_| true).expect("lands"));

    assert!(item_holds(&keychain, "new"));
    assert!(!super::item_stamp_path().expect("path").exists());
}

#[test]
fn deleting_the_item_ends_the_record() {
    let (_home, keychain) = item_clauth_wrote(1);
    assert!(super::item_stamp_path().expect("path").exists());

    super::keychain_sign_out(false, |_| true, |_| false).expect("lands");

    assert_eq!(keychain.bare_item(), None);
    assert!(!super::item_stamp_path().expect("path").exists());
}

/// A rotation's write is clauth's own: it moves the record like any other.
#[test]
fn a_rotation_mirror_moves_the_record() {
    let (_home, keychain) = item_clauth_wrote(36);
    let rotated: ClaudeCredentials =
        serde_json::from_value(unread_login("rotated")).expect("a login");

    super::keychain_mirror_rotation(&rotated).expect("the mirror writes");

    super::keychain_install(&unread_login("next"), |_| true).expect("still clauth's own");
    assert!(item_holds(&keychain, "next"));
}

/// The namespaced items stay outside the rule: their legs retry on their own,
/// and they take no record.
#[test]
fn a_namespaced_item_keeps_the_degrade_and_takes_no_record() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(None);
    let service = crate::claude::namespaced_keychain_service(Path::new("/tmp/runtime"));
    put_blob_at(&service, "fake-keychain-account", &unread_login("session")).expect("seed");
    keychain.fail_reads(36);

    merge_and_put_at(
        &service,
        "fake-keychain-account",
        &unread_login("next"),
        Keep::CarriedOnly,
    )
    .expect("the degrade writes");

    assert!(!super::item_stamp_path().expect("path").exists());
}

/// The adoption's own check refuses with the store untouched: a store holding
/// the login would read as no first login, and nothing would relink it again.
#[test]
fn a_first_login_adoption_refuses_before_the_store_moves() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);
    save_profile(&Profile::new("work".to_string(), None, None)).expect("save profile");
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-live", "rt-live"));
    let mut config = UnreadRoute::config();

    let err = crate::claude::adopt_first_login(&mut config, &ProfileName::from("work"))
        .expect_err("refuses");

    assert_eq!(format!("{err:#}"), UNREAD_REFUSAL);
    assert!(crate::claude::is_bare_item_unread_refusal(&err));
    assert!(
        !UnreadRoute::store("work").exists(),
        "the store took nothing"
    );
    assert!(item_holds(&keychain, "theirs"));
}

/// A sign-out over exit 36 whose write would first adopt a first login the
/// active account's live file holds: the settle asks as for any unread item,
/// so a person at a terminal gets the question, never a refusal from the
/// adoption that a rerun meets again.
#[test]
fn a_sign_out_over_exit_36_with_a_first_login_pending_asks() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let home = HomeSandbox::new();
    let _endpoints = answered_lookups(&home);
    for name in ["work", "empty"] {
        save_profile(&Profile::new(name.to_string(), None, None)).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "empty".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-first", "rt-first"));
    assert!(
        crate::claude::is_first_login(&ProfileName::from("work")).expect("first"),
        "the active account's live file holds a first login"
    );
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);
    assert!(
        crate::claude::switch_settle_writer(&ProfileName::from("empty"))
            == crate::claude::BareItemWriter::SignOut,
        "a switch onto an account with no login signs out"
    );

    let settle = crate::claude::settle_bare_keychain_item(crate::claude::BareItemWriter::SignOut)
        .expect("settle");
    assert!(
        matches!(
            settle,
            crate::claude::BareItemSettle::NeedsChoice(crate::claude::BareItemUnplaced::Unread)
        ),
        "the settle asks"
    );
    drop(settle);
    let switched = crate::actions::switch_profile_cli(
        UnreadRoute::config(),
        &ProfileName::from("empty"),
        std::io::empty(),
    );
    assert!(
        switched
            .as_ref()
            .err()
            .is_some_and(|e| e.is::<crate::FailureReported>()),
        "the settle's own no-terminal refusal, not the adoption's: {:?}",
        switched.as_ref().err()
    );
    assert!(
        !UnreadRoute::store("work").exists(),
        "the store took nothing"
    );
    assert!(item_holds(&keychain, "theirs"));
}

/// A person's `replace` answer to the sign-out's question carries the grant
/// through the write: the adoption the sign-out performs and the sign-out
/// itself both go on.
#[test]
fn a_cli_replace_answer_lets_the_adoption_and_the_sign_out_go_on() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    for name in ["work", "empty"] {
        save_profile(&Profile::new(name.to_string(), None, None)).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "empty".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-first", "rt-first"));
    assert!(
        crate::claude::is_first_login(&ProfileName::from("work")).expect("first"),
        "the active account's live file holds a first login"
    );
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    let settle = crate::claude::settle_bare_keychain_item(crate::claude::BareItemWriter::SignOut)
        .expect("settle");
    assert!(
        matches!(settle, crate::claude::BareItemSettle::NeedsChoice(_)),
        "the settle asks"
    );
    let mut answers = || -> std::io::Result<String> { Ok("p\n".to_string()) };
    let mut config = UnreadRoute::config();
    let _placed = crate::actions::bare_item_placement_answering(
        &mut config,
        crate::claude::BareItemWriter::SignOut,
        settle,
        Some(&mut answers),
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
    .expect("the answer carries the grant");

    let config = std::sync::Arc::new(crate::lockorder::RankedMutex::new(UnreadRoute::config()));
    crate::actions::switch_profile_gated(&config, &ProfileName::from("empty"), true)
        .expect("the grant lets the write go on");

    assert_eq!(
        crate::profile::load_app_state()
            .expect("state")
            .active_profile,
        Some(ProfileName::from("empty")),
        "the switch onto the login-less account landed"
    );
    assert!(
        UnreadRoute::store("work").exists(),
        "the adoption captured the live login"
    );
    assert!(
        std::fs::read_to_string(UnreadRoute::store("work"))
            .expect("store")
            .contains("rt-first"),
        "the store holds the live login"
    );
    assert!(
        item_holds(&keychain, "first"),
        "the adoption's relink wrote the live login into the item"
    );
}

/// The CLI's reconcile save (`clauth switch <active>` answering the save of
/// the live login) whose relink read fails after the store took the login:
/// the sink refuses in the relink's words, without the terminal advice,
/// never "nothing was captured".
#[test]
fn a_reconcile_save_whose_relink_read_fails_refuses_as_a_relink() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    // `work` is active and stores an older pair; the live file holds the
    // newer login the save captures.
    let mut work = Profile::new("work".to_string(), None, None);
    work.credentials = Some(sample_creds("at-old", "rt-old"));
    save_profile(&work).expect("save work");
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-new", "rt-new"));
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    let mut config = UnreadRoute::config();

    let settle =
        crate::claude::settle_bare_keychain_item(crate::claude::BareItemWriter::HeldCapture)
            .expect("the settle reads the item");
    assert!(
        matches!(settle, crate::claude::BareItemSettle::Settled(_)),
        "a readable item settles a held capture"
    );
    // The settle's read worked; the relink's fails.
    keychain.fail_reads(36);
    let _placed = crate::actions::bare_item_placement_answering(
        &mut config,
        crate::claude::BareItemWriter::HeldCapture,
        settle,
        None,
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
    .expect("the placement");

    let config = UnreadRoute::handle();
    let err = crate::actions::switch_profile_reconciled_for_gated(
        &config,
        &ProfileName::from("work"),
        Some(&ProfileName::from("work")),
        crate::actions::AnsweredLogin::Live,
        true,
    )
    .expect_err("the relink refuses the unread item");

    assert_eq!(
        format!("{err:#}"),
        "could not read the macOS Keychain, and it may hold a login no clauth account has \
         saved; not relinking, so that login is not lost"
    );
    assert!(
        std::fs::read_to_string(UnreadRoute::store("work"))
            .expect("store")
            .contains("rt-new"),
        "the store took the live login before the relink refused"
    );
    assert!(
        item_holds(&keychain, "theirs"),
        "the item is what it was: {:?}",
        keychain.bare_item()
    );
}

/// `clauth delete <active>` over exit 36 while the active account's live file
/// holds a first login, answered `d` at the unsaved-login question: the
/// delete's sign-out never adopts that login, so exit 36 leaves the item alone
/// and the delete goes on.
#[test]
fn a_delete_over_exit_36_with_a_first_login_pending_goes_on() {
    use crate::profile::{
        AppState, Profile, load_app_state, profile_dir, save_app_state, save_profile,
    };
    let home = HomeSandbox::new();
    // The question probes `/profile` for the live login's address; a 404
    // renders it `unknown`, which this test does not read.
    let (base, _served) = crate::testutil::serve_endpoints(4, |_, _| (404, String::new()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    for name in ["work", "other"] {
        save_profile(&Profile::new(name.to_string(), None, None)).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "other".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-first", "rt-first"));
    assert!(
        crate::claude::is_first_login(&ProfileName::from("work")).expect("first"),
        "the active account's live file holds a first login"
    );
    let keychain = FakeKeychain::arm(Some(&unread_login("theirs")));
    keychain.fail_reads(36);

    let deleted = crate::delete_confirmed("work", true, crate::DeleteConfirm::Prompt(&b"d\n"[..]));

    assert!(
        deleted.is_ok(),
        "the delete went on: {:?}",
        deleted.as_ref().err()
    );
    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is gone"
    );
    assert_eq!(load_app_state().expect("state").active_profile, None);
    assert!(
        item_holds(&keychain, "theirs"),
        "exit 36 left the item alone"
    );
}

/// `work` active with a stored login, `other` beside it, a plain live file
/// holding `rt-new`, a login no store saved, and the item holding `item`'s
/// login. Every `/profile` lookup answers one account, which both stores'
/// tokens also answer, so the item's settle cannot place it.
fn unsaved_delete_fixture<'h>(
    home: &'h HomeSandbox,
    item: &str,
) -> (crate::testutil::EndpointSandbox<'h>, FakeKeychain) {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let (base, _served) = crate::testutil::serve_endpoints(16, |path, _| {
        if path.starts_with("/api/oauth/profile") {
            (
                200,
                r#"{"account":{"uuid":"u-new","email":"b@example.com"}}"#.to_string(),
            )
        } else {
            (404, String::new())
        }
    });
    let endpoints = crate::testutil::EndpointSandbox::new(home, &base);
    for name in ["work", "other"] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(sample_creds(&format!("at-{name}"), &format!("rt-{name}")));
        save_profile(&profile).expect("save profile");
    }
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into(), "other".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-new", "rt-new"));
    let keychain = FakeKeychain::arm(Some(&unread_login(item)));
    (endpoints, keychain)
}

/// `clauth delete <active>` answered `d` at the unsaved-login question while
/// the item holds that same login: the answer covers the item too, so the
/// delete signs the item out and goes on with no Keychain question.
#[test]
fn a_delete_answered_d_signs_out_an_item_holding_that_same_login() {
    use crate::profile::{load_app_state, profile_dir};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "new");

    let deleted = crate::delete_confirmed("work", false, crate::DeleteConfirm::Prompt(&b"d\n"[..]));

    assert!(
        deleted.is_ok(),
        "the delete went on: {:?}",
        deleted.as_ref().err()
    );
    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is gone"
    );
    assert_eq!(load_app_state().expect("state").active_profile, None);
    assert!(
        !item_holds(&keychain, "new"),
        "the delete signed the item out: {:?}",
        keychain.bare_item()
    );
}

/// The near miss: the item holds another login no store saved. `d` answered
/// for the live file's login alone, so the item's settle still cannot place
/// it, and with nobody to ask the delete refuses with nothing moved.
#[test]
fn a_delete_answered_d_still_refuses_over_an_item_holding_another_login() {
    use crate::profile::{load_app_state, profile_dir};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "elsewhere");
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let live_before = std::fs::read(&live).expect("live bytes");

    let deleted = crate::delete_confirmed("work", false, crate::DeleteConfirm::Prompt(&b"d\n"[..]));

    assert!(deleted.is_err(), "the delete refused");
    assert!(
        profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is kept"
    );
    assert_eq!(
        load_app_state().expect("state").active_profile,
        Some(ProfileName::from("work"))
    );
    assert_eq!(
        std::fs::read(&live).expect("live bytes"),
        live_before,
        "the live login is untouched"
    );
    assert!(
        item_holds(&keychain, "elsewhere"),
        "the item is what it was: {:?}",
        keychain.bare_item()
    );
}

/// The item holds the live file's login under a newer access token (the same
/// refresh chain, mirrored at another time): the refresh token names the
/// login, so `d` covers the item and the delete signs it out.
#[test]
fn a_delete_answered_d_covers_an_item_whose_access_token_moved() {
    use crate::profile::{load_app_state, profile_dir};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "new");
    let mut item = unread_login("new");
    item["claudeAiOauth"]["accessToken"] = serde_json::json!("at-rotated");
    keychain.foreign_write(&item);

    let deleted = crate::delete_confirmed("work", false, crate::DeleteConfirm::Prompt(&b"d\n"[..]));

    assert!(
        deleted.is_ok(),
        "the delete went on: {:?}",
        deleted.as_ref().err()
    );
    assert!(
        !profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is gone"
    );
    assert_eq!(load_app_state().expect("state").active_profile, None);
    assert!(
        !item_holds(&keychain, "new"),
        "the delete signed the item out: {:?}",
        keychain.bare_item()
    );
}

/// The item shares the live file's access token but holds another refresh
/// chain: another login, so `d` covers nothing and the delete refuses with
/// nothing moved.
#[test]
fn a_delete_answered_d_still_refuses_over_an_item_sharing_only_its_access_token() {
    use crate::profile::{load_app_state, profile_dir};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "new");
    let mut item = unread_login("new");
    item["claudeAiOauth"]["refreshToken"] = serde_json::json!("rt-other-chain");
    keychain.foreign_write(&item);
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let live_before = std::fs::read(&live).expect("live bytes");

    let deleted = crate::delete_confirmed("work", false, crate::DeleteConfirm::Prompt(&b"d\n"[..]));

    assert!(deleted.is_err(), "the delete refused");
    assert!(
        profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is kept"
    );
    assert_eq!(
        load_app_state().expect("state").active_profile,
        Some(ProfileName::from("work"))
    );
    assert_eq!(
        std::fs::read(&live).expect("live bytes"),
        live_before,
        "the live login is untouched"
    );
    assert!(
        item_holds(&keychain, "other-chain"),
        "the item is what it was: {:?}",
        keychain.bare_item()
    );
}

/// `d` covers the item only until the item's own question is answered: a
/// `save` there whose read fails leaves the login unsaved, and the settle
/// after it asks again instead of taking the earlier `d`, even once the item
/// reads as the live file's login.
#[test]
fn a_save_at_the_items_question_ends_what_d_covered() {
    use crate::claude::{BareItemSettle, BareItemUnplaced, BareItemWriter};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "new");
    let answered = crate::claude::live_file_fingerprint();
    // The cover's read and the save's read fail; every read after them
    // answers.
    keychain.fail_next_reads(2);
    let mut typed: std::collections::VecDeque<&str> = ["s\n", "c\n"].into();
    let asks = std::cell::Cell::new(0);
    let mut answers = || {
        asks.set(asks.get() + 1);
        Ok(typed.pop_front().unwrap_or_default().to_string())
    };

    let placed = crate::actions::bare_item_placement_answering(
        &mut crate::profile::load_config().expect("config"),
        BareItemWriter::SignOutOnly,
        BareItemSettle::NeedsChoice(BareItemUnplaced::UnknownAccount),
        Some(&mut answers),
        crate::actions::UnsavedLoginAnswer::Discard(answered),
    );

    assert!(
        placed.is_err(),
        "the second question's cancel held the write"
    );
    assert_eq!(asks.get(), 2, "the item was asked about again");
    assert!(item_holds(&keychain, "new"), "the item is what it was");
}

/// The prompt input that moves the live file to `mark`'s login and the item
/// to the same, then answers `d`: the question read the old live file, so
/// the answer names it while the settle meets the new one.
struct MoveThenAnswer<'a> {
    keychain: &'a FakeKeychain,
    mark: &'a str,
    moved: bool,
    done: bool,
}

impl std::io::Read for MoveThenAnswer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.moved {
            plain_live_file(&sample_creds(
                &format!("at-{}", self.mark),
                &format!("rt-{}", self.mark),
            ));
            self.keychain.foreign_write(&unread_login(self.mark));
            self.moved = true;
        }
        if self.done {
            return Ok(0);
        }
        self.done = true;
        let line = b"d\n";
        let n = line.len().min(buf.len());
        buf[..n].copy_from_slice(&line[..n]);
        Ok(n)
    }
}

/// The question read the live file holding `rt-new`; while it was open the
/// live file moved to `rt-moved`, which the item now holds too. The answer
/// named the old login, so it covers nothing: with nobody to ask, the
/// delete refuses and nothing moves.
#[test]
fn a_moved_live_file_never_lets_the_answer_cover_the_item() {
    use crate::profile::{load_app_state, profile_dir};
    let home = HomeSandbox::new();
    let (_endpoints, keychain) = unsaved_delete_fixture(&home, "new");
    let live = crate::profile::claude_dir()
        .expect("claude dir")
        .join(".credentials.json");
    let moved_bytes =
        serde_json::to_vec(&sample_creds("at-moved", "rt-moved")).expect("moved json");

    let deleted = crate::delete_confirmed(
        "work",
        false,
        crate::DeleteConfirm::Prompt(std::io::BufReader::new(MoveThenAnswer {
            keychain: &keychain,
            mark: "moved",
            moved: false,
            done: false,
        })),
    );

    assert!(deleted.is_err(), "the delete refused");
    assert!(
        profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .exists(),
        "the account is kept"
    );
    assert_eq!(
        load_app_state().expect("state").active_profile,
        Some(ProfileName::from("work"))
    );
    assert_eq!(
        std::fs::read(&live).expect("live bytes"),
        moved_bytes,
        "the moved live login is untouched"
    );
    assert!(
        item_holds(&keychain, "moved"),
        "the item is what it was: {:?}",
        keychain.bare_item()
    );
}

/// A first-login adoption with no permit over a readable item: the
/// adoption's check reads the item to refuse it unread, and the install's
/// merge reads it again to judge the write, so the adoption costs two
/// secret reads.
#[test]
fn a_readable_first_login_adoption_reads_the_item_twice() {
    use crate::profile::{AppState, Profile, save_app_state, save_profile};
    let _home = HomeSandbox::new();
    save_profile(&Profile::new("work".to_string(), None, None)).expect("save profile");
    save_app_state(&AppState {
        active_profile: Some("work".into()),
        profiles: vec!["work".into()],
        ..AppState::default()
    })
    .expect("save state");
    plain_live_file(&sample_creds("at-first", "rt-first"));
    // Claude Code wrote the same login into the item, so the merge
    // reproduces it and no write (nor its read-back) runs.
    let keychain = FakeKeychain::arm(Some(&unread_login("first")));
    let mut config = UnreadRoute::config();

    crate::claude::adopt_first_login(&mut config, &ProfileName::from("work"))
        .expect("the adoption lands");

    assert_eq!(
        keychain.reads(),
        2,
        "two secret reads: the check's and the merge's"
    );
    assert!(
        std::fs::read_to_string(UnreadRoute::store("work"))
            .expect("store")
            .contains("rt-first"),
        "the adoption captured the live login"
    );
    assert!(item_holds(&keychain, "first"), "the item is what it was");
}

/// A write landing between the adoption's check and the install's merge is
/// judged at the merge: the guard sees the item as it is then, and a block
/// the write added survives the install.
#[test]
fn a_write_after_the_adoption_check_is_judged_at_the_merge() {
    let _home = HomeSandbox::new();
    let keychain = FakeKeychain::arm(Some(&unread_login("ours")));
    // Bound across the install: a check whose returned value carries its
    // read would keep that read live at the merge, and this test reds it.
    #[allow(clippy::let_unit_value)]
    let _checked = crate::keychain::refuse_unread_bare_item().expect("the item reads");
    let mut foreign = unread_login("theirs");
    foreign["mcpOAuth"] = serde_json::json!({"server": {"token": "foreign"}});
    keychain.foreign_write(&foreign);
    let seen = std::cell::Cell::new(String::new());
    crate::keychain::keychain_install(&unread_login("incoming"), |item| {
        seen.set(item.to_string());
        true
    })
    .expect("the install lands");
    let seen = seen.into_inner();
    assert!(
        seen.contains("rt-theirs"),
        "the merge judged the item as it is at the merge: {seen}"
    );
    assert!(
        keychain.bare_item().expect("item").contains("foreign"),
        "the block the write added survives the install"
    );
}
