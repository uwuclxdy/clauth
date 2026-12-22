//! The bare Keychain item's rescue rules over real profile stores: the writer
//! guard, the carry into an owner's store, the pre-flock settle every switch,
//! sign-out and guarded relink runs, and the daemon leg, driven with a fake
//! `/profile` probe and a recording restore. The `security` glue around them
//! is macOS-only; these run on every platform.

use super::*;
use crate::profile::{AccountId, ProfileName, save_profile};
use crate::testutil::HomeSandbox;
use std::cell::RefCell;
use std::fs;

/// Every fixture login expires this far into the future (epoch ms, 2096), so
/// only a test that asks for an expired item meets one; `expires` keeps the
/// fixtures' relative order.
const FUTURE_MS: i64 = 4_000_000_000_000;

fn pair(access: &str, refresh: &str, expires: i64) -> serde_json::Value {
    serde_json::json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": FUTURE_MS + expires,
        }
    })
}

/// A login whose access token expired a minute ago.
fn expired_pair(access: &str, refresh: &str) -> serde_json::Value {
    let past = i64::try_from(crate::usage::now_ms()).expect("epoch ms fits i64") - 60_000;
    serde_json::json!({
        "claudeAiOauth": { "accessToken": access, "refreshToken": refresh, "expiresAt": past }
    })
}

fn store(name: &str) -> std::path::PathBuf {
    profile_dir(&ProfileName::from(name))
        .expect("profile dir")
        .join("credentials.json")
}

/// The carry into `name`'s store, on the account `name` holds now.
fn carry(name: &str, item: &serde_json::Value) -> anyhow::Result<BareItemCarry> {
    carry_bare_item_login_into(
        &ProfileName::from(name),
        Some(&crate::testutil::profile_id(name)),
        item,
    )
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).expect("read")).expect("parse")
}

/// Save `name` holding `login` in its `credentials.json`, with `account`
/// cached as its account id when given.
fn profile_holding(name: &str, login: &serde_json::Value, account: Option<&str>) {
    save_profile(&crate::profile::Profile::new(name.to_string(), None, None)).expect("save");
    fs::write(store(name), serde_json::to_vec_pretty(login).expect("ser")).expect("write store");
    if let Some(account) = account {
        // Straight to the file: the cache writer skips a name the roster,
        // written after the profiles, does not carry yet.
        fs::write(
            store(name).with_file_name(crate::profile_cache::ACCOUNT_ID_CACHE_FILE),
            serde_json::to_vec(&AccountId::from(account)).expect("ser"),
        )
        .expect("write account id");
    }
}

/// Save `name` with no login of its own: an api-key or third-party profile.
fn keyless_profile(name: &str) {
    save_profile(&crate::profile::Profile::new(name.to_string(), None, None)).expect("save");
}

fn roster(names: &[&str], active: &str) {
    let state = crate::profile::AppState {
        active_profile: Some(active.into()),
        profiles: names.iter().map(|n| ProfileName::from(*n)).collect(),
        ..Default::default()
    };
    crate::profile::save_app_state(&state).expect("persist state");
}

fn spend(name: &str, refresh: &str) {
    let record = vec![crate::codex_auth::token_fingerprint(refresh)];
    fs::write(
        store(name).with_file_name("auth.spent.json"),
        serde_json::to_vec(&record).expect("ser"),
    )
    .expect("write spent record");
}

/// A live rotation stage beside `name`'s store (`oauth::STAGE_FILE`).
fn stage(name: &str) {
    fs::write(store(name).with_file_name("credentials.json.staged"), b"{}").expect("stage");
}

/// A parseable stage beside `name`'s store whose base is the fingerprint of
/// the refresh token the store held, so a readable store holding `base_refresh`
/// makes the pair live. `base_access` is that old login's access token.
fn live_stage(name: &str, base_refresh: &str, base_access: &str, access: &str, refresh: &str) {
    let staged = serde_json::json!({
        "base": crate::codex_auth::token_fingerprint(base_refresh),
        "base_access": base_access,
        "creds": pair(access, refresh, 2),
    });
    fs::write(
        store(name).with_file_name("credentials.json.staged"),
        serde_json::to_vec(&staged).expect("ser"),
    )
    .expect("stage");
}

fn sha256(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

const LEFT: &str =
    "clauth: the macOS Keychain holds a login no clauth account claims; left it in place";

/// What a [`correct_bare_item`] run did: the restore's `placed` argument per
/// call, the probe's token per call, and the lines it raised.
struct Leg {
    restores: Vec<Option<[u8; 32]>>,
    probes: Vec<String>,
    lines: Vec<String>,
}

/// One leg run: `probed` is the `/profile` answer (`Err` carries the cause),
/// `restored` what every restore call reports.
fn run_leg_with(
    item: &serde_json::Value,
    active: Option<&str>,
    probed: Result<&str, &str>,
    restored: bool,
) -> Leg {
    let restores = RefCell::new(Vec::new());
    let probes = RefCell::new(Vec::new());
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let active = active.map(ProfileName::from);
    correct_bare_item(
        item,
        active.as_ref(),
        |token| {
            probes.borrow_mut().push(token.to_string());
            probed
                .map(AccountId::from)
                .map_err(|cause| anyhow::anyhow!("{cause}"))
        },
        |placed| {
            restores.borrow_mut().push(placed.copied());
            Ok(restored)
        },
    );
    drop(capture);
    Leg {
        restores: restores.into_inner(),
        probes: probes.into_inner(),
        lines: lines.snapshot(),
    }
}

/// A leg run whose probe answers `account`, or fails when `None`.
fn run_leg(item: &serde_json::Value, active: &str, account: Option<&str>) -> Leg {
    run_leg_with(item, Some(active), account.ok_or("no answer"), true)
}

fn line(text: &str) -> Vec<String> {
    vec![format!("clauth: {text}")]
}

// ── the writer guard ───────────────────────────────────────────────────────

#[test]
fn a_writer_leaves_an_item_no_store_saved_and_says_so() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), None);
    roster(&["a"], "a");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let replaceable = bare_item_may_be_replaced(&pair("succ-acc", "succ-ref", 2000), None);
    drop(capture);
    assert!(!replaceable);
    assert_eq!(lines.snapshot(), vec![LEFT.to_string()]);
}

/// Issue #158: a first account's create links its store before the roster
/// write names it, so a guard that only searches the roster refuses to install
/// the very login the store holds. Replacing an item with its own login loses
/// nothing, whatever the roster says.
#[test]
fn an_install_replaces_an_item_only_when_its_store_holds_that_login() {
    let _home = HomeSandbox::new();
    let store = pair("first-acc", "first-ref", 1000);
    profile_holding("work", &store, None);
    assert!(
        !bare_item_may_be_replaced(&store, None),
        "no roster names the new profile yet, so the roster search alone refuses"
    );

    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert!(
        bare_item_may_take_source(&store, &store, None),
        "the store holds the item's login"
    );
    assert!(
        bare_item_may_take_source(&pair("newer-acc", "first-ref", 2000), &store, None),
        "a rotating pair matches on its refresh token alone"
    );
    drop(capture);
    assert!(
        lines.snapshot().is_empty(),
        "an install that loses nothing raises no line: {:?}",
        lines.snapshot()
    );

    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let replaceable =
        bare_item_may_take_source(&pair("other-acc", "other-ref", 2000), &store, None);
    drop(capture);
    assert!(
        !replaceable,
        "a login the store does not hold stays guarded: replacing it would lose it"
    );
    assert_eq!(lines.snapshot(), vec![LEFT.to_string()]);
}

/// The placement a save or replace answer settled still passes when the store
/// holds another login, which is what a prompt's `replace` asks for.
#[test]
fn an_install_keeps_honouring_a_settled_placement() {
    let _home = HomeSandbox::new();
    let item = pair("other-acc", "other-ref", 2000);
    let key = crate::usage::identity_key("other-acc");
    assert!(bare_item_may_take_source(
        &item,
        &pair("first-acc", "first-ref", 1000),
        Some(&key)
    ));
}

/// A pair is held by its refresh token alone: a store sharing only the access
/// token holds another chain, and replacing the item would strand this one.
#[test]
fn an_install_does_not_take_a_shared_access_token_for_the_login() {
    let _home = HomeSandbox::new();
    assert!(!bare_item_may_take_source(
        &pair("shared-acc", "item-ref", 2000),
        &pair("shared-acc", "store-ref", 1000),
        None
    ));
}

#[test]
fn a_writer_replaces_an_item_that_strands_nothing() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), None);
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    roster(&["a", "b"], "a");
    spend("b", "spent-ref");
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert!(
        bare_item_may_be_replaced(&pair("newer-acc", "b-ref", 5000), None),
        "a store holds its refresh token"
    );
    assert!(
        bare_item_may_be_replaced(&pair("x-acc", "spent-ref", 5000), None),
        "the server consumed its refresh token"
    );
    assert!(
        bare_item_may_be_replaced(
            &pair("placed-acc", "placed-ref", 5000),
            Some(&sha256("placed-acc"))
        ),
        "the daemon leg settled it"
    );
    assert!(
        bare_item_may_be_replaced(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "mint-acc" } }),
            None
        ),
        "no refresh token to strand"
    );
    assert!(bare_item_may_be_replaced(
        &serde_json::json!({ "mcpOAuth": {} }),
        None
    ));
    drop(capture);
    assert!(lines.snapshot().is_empty(), "{:?}", lines.snapshot());
}

/// No roster at all: the state a first capture's relink runs in, since the
/// roster names the new profile only after the link (#158).
fn empty_roster() {
    crate::profile::save_app_state(&crate::profile::AppState::default()).expect("persist state");
}

/// #158: the first capture saves the Keychain login into its new profile,
/// then installs that profile over the item before the roster names it. The
/// roster search alone finds no store holding the login; the install's own
/// source does, so the write strands nothing and goes ahead, unlogged.
#[test]
fn a_first_capture_installs_over_the_login_it_just_saved() {
    let _home = HomeSandbox::new();
    empty_roster();
    let item = pair("live-acc", "live-ref", 1000);
    profile_holding("main", &item, None);
    let source = read_json(&store("main"));
    let guard_lines = crate::logline::LogLines::new();
    let guard_capture = guard_lines.capture_here();
    assert!(
        !bare_item_may_be_replaced(&item, None),
        "the roster search alone misses the new profile's store"
    );
    drop(guard_capture);
    assert_eq!(guard_lines.snapshot(), vec![LEFT.to_string()]);
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert!(bare_item_may_take_source(&item, &source, None));
    drop(capture);
    assert!(lines.snapshot().is_empty(), "{:?}", lines.snapshot());
}

/// A second capture of another login installs the same way: its store holds
/// the item's login, whichever profile the roster already names. A mint,
/// which carries no refresh token, is held by its access token.
#[test]
fn a_second_capture_of_another_login_installs_over_it() {
    let _home = HomeSandbox::new();
    profile_holding("main", &pair("main-acc", "main-ref", 1000), None);
    roster(&["main"], "main");
    let item = pair("work-acc", "work-ref", 2000);
    profile_holding("work", &item, None);
    assert!(bare_item_may_take_source(
        &item,
        &read_json(&store("work")),
        None
    ));
    let mint = serde_json::json!({ "claudeAiOauth": { "accessToken": "mint-acc" } });
    let tier = bare_item_login_tier(&mint).expect("a mint holds a login");
    assert_eq!(
        tier,
        ("accessToken", "mint-acc"),
        "a mint matches on its access token"
    );
    assert!(store_holds_login_tier(&mint, tier));
    assert!(
        !store_holds_login_tier(
            &serde_json::json!({ "claudeAiOauth": { "accessToken": "other-acc" } }),
            tier
        ),
        "another mint holds another login"
    );
}

/// The source's own login is no licence to replace a different one: a create
/// whose store holds another login than the item's still refuses while no
/// store saved the item's, roster or not, and says so.
#[test]
fn an_install_that_would_orphan_an_unsaved_login_still_refuses() {
    let _home = HomeSandbox::new();
    empty_roster();
    profile_holding("main", &pair("fresh-acc", "fresh-ref", 3000), None);
    let unsaved = pair("live-acc", "live-ref", 1000);
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let replaceable = bare_item_may_take_source(&unsaved, &read_json(&store("main")), None);
    drop(capture);
    assert!(!replaceable);
    assert_eq!(lines.snapshot(), vec![LEFT.to_string()]);
    let same_access = serde_json::json!({
        "claudeAiOauth": { "accessToken": "live-acc", "refreshToken": "other-ref" }
    });
    assert!(
        !bare_item_may_take_source(&unsaved, &same_access, None),
        "a rotating pair matches on its refresh token alone"
    );
}

/// Every real writer of the bare item runs the guard over the bytes it
/// replaces, and every switch, sign-out and guarded-relink entry settles the
/// item before it takes the state flock: the macOS glue cannot build here,
/// so dropping either ships green on every platform without this pin.
#[test]
fn every_bare_item_writer_runs_the_guard_and_settles_first() {
    let src = include_str!("../../src/claude.rs");
    let body = |start: &str| {
        let from = src.split_once(start).expect("fn defined").1;
        from.split_once("\n}\n")
            .expect("fn body closes")
            .0
            .to_string()
    };
    let mirror = body("fn keychain_mirror_source(");
    assert!(
        mirror.contains("bare_item_may_take_source(item, &store, placed)"),
        "the relink's install guards the item it replaces"
    );
    assert!(
        mirror.contains("bare_item_may_be_replaced(item, placed)"),
        "the relink's sign-out guards the item it replaces"
    );
    assert!(
        body("pub(crate) fn clear_claude_credentials(")
            .contains("bare_item_may_be_replaced(item, None)"),
        "the wrap-off sign-out guards the item it deletes"
    );
    for (file, text) in [
        ("src/actions.rs", include_str!("../../src/actions.rs")),
        ("src/main.rs", include_str!("../../src/main.rs")),
        ("src/tui/app.rs", include_str!("../../src/tui/app.rs")),
    ] {
        assert!(
            text.contains("settle_bare_keychain_item("),
            "{file} settles the bare item before a switch, sign-out or relink"
        );
    }
    for writer in [
        "pub(crate) fn force_link_profile_credentials(",
        "pub(crate) fn link_profile_credentials(",
    ] {
        assert!(
            body(writer).contains("== ItemWrite::Refused"),
            "{writer} fails before it publishes the link when its guard refuses"
        );
    }
}

/// The body of the item at `start` in `text`, up to its closing brace at
/// `close` (`"\n}\n"` for a free fn, `"\n    }\n"` for a method).
fn item_body<'a>(text: &'a str, start: &str, close: &str) -> &'a str {
    let from = text.split_once(start).expect("item defined").1;
    from.split_once(close).expect("item body closes").0
}

/// Where `needle` first sits in `body`, failing with the entry's name.
fn at(body: &str, needle: &str, entry: &str) -> usize {
    body.find(needle)
        .unwrap_or_else(|| panic!("{entry} calls {needle}"))
}

/// Every entry that settles the bare item does so ABOVE its AUTH-1 gate or
/// rolling arm: when the switch targets the item's owner, the gate refreshes
/// the owner's consumed predecessor, gets `invalid_grant` and quarantines it,
/// so a settle below the gate never runs. The daemon's two
/// drains settle without blocking the run loop on HTTP; `boot` runs
/// before the watchdog and settles in full.
#[test]
fn every_settle_runs_above_its_gate_and_no_drain_blocks_on_a_probe() {
    const SETTLE: &str = "settle_bare_keychain_item(";
    const OFF_LOOP: &str = "settle_bare_keychain_item_off_loop(";
    let actions = include_str!("../../src/actions.rs");
    let main = include_str!("../../src/main.rs");
    let app = include_str!("../../src/tui/app.rs");
    let tick = include_str!("../../src/daemon/tick.rs");
    let daemon = include_str!("../../src/daemon/mod.rs");
    for (entry, text, gate) in [
        (
            "pub(crate) fn switch_profile_cli(",
            actions,
            "ensure_installable(",
        ),
        // The gate lives in the tail fn now; the caller settles above the
        // tail's call, so the settle still runs above the gate on every path.
        (
            "pub(crate) fn switch_profile_noninteractive(",
            actions,
            "switch_after_settle(",
        ),
        // The rolling arm lives in the shared arm half; both of its callers
        // settle the bare item above the arm-half call, which keeps the
        // settle above the arm on every path (the CLI's and the TUI
        // worker's).
        ("fn cmd_rolling_token(", main, "arm_rolling_token("),
        ("fn start_rolling_switch(", app, "arm_rolling_token("),
        ("fn spawn_switch_gate<", app, "ensure_installable("),
    ] {
        let body = item_body(text, entry, "\n}\n");
        assert!(
            at(body, SETTLE, entry) < at(body, gate, entry),
            "{entry} settles the bare item above its {gate}"
        );
    }
    assert!(
        item_body(actions, "fn switch_after_settle(", "\n}\n").contains("ensure_installable("),
        "the switch tail owns the AUTH-1 gate the settle runs above"
    );
    // The pre-arm half runs before the settle in both rolling callers, so a
    // refused switch settles nothing.
    for (entry, text) in [
        ("fn cmd_rolling_token(", main),
        ("fn start_rolling_switch(", app),
    ] {
        let body = item_body(text, entry, "\n}\n");
        assert!(
            at(body, "precheck_rolling_token(", entry) < at(body, SETTLE, entry),
            "{entry} refuses the switch before it settles"
        );
    }
    assert!(
        item_body(actions, "pub(crate) fn arm_rolling_token(", "\n}\n")
            .contains("crate::oauth::arm_rolling_token("),
        "the shared arm half owns the rolling arm"
    );
    for entry in [
        "pub(super) fn drain_pending_switch(&mut self)",
        "pub(super) fn drain_pending_switch_off(&mut self)",
    ] {
        let body = item_body(tick, entry, "\n    }\n");
        assert!(
            !body.contains(SETTLE),
            "{entry} never probes `/profile` on the run loop"
        );
        assert!(body.contains(OFF_LOOP), "{entry} settles off the loop");
    }
    let drain = item_body(
        tick,
        "pub(super) fn drain_pending_switch(&mut self)",
        "\n    }\n",
    );
    assert!(
        at(drain, OFF_LOOP, "drain_pending_switch")
            < at(
                drain,
                "ensure_installable_from_main_loop(",
                "drain_pending_switch"
            ),
        "the drain settles above its AUTH-1 gate"
    );
    assert!(
        item_body(daemon, "    fn boot(&self) {", "\n    }\n")
            .contains("relink_active_at_boot(&active)"),
        "the daemon's boot takes its one relink"
    );
    assert!(
        item_body(daemon, "fn relink_active_at_boot(", "\n}\n").contains(SETTLE),
        "the daemon settles the bare item at boot, before its first relink"
    );
}

/// An entry's settled placement reaches every writer guard on its thread
/// while it lives, and no further.
#[test]
fn a_writer_replaces_the_item_its_entry_settled_and_only_inside_the_entry() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), None);
    roster(&["a"], "a");
    let item = pair("placed-acc", "placed-ref", 5000);
    {
        let _placed = BareItemPlacement::enter(Some(sha256("placed-acc")));
        assert!(bare_item_may_be_replaced(&item, None));
    }
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let after = bare_item_may_be_replaced(&item, None);
    drop(capture);
    assert!(!after, "the placement ends with its scope");
    assert_eq!(lines.snapshot(), vec![LEFT.to_string()]);
}

// ── the carry into an owner's store ────────────────────────────────────────

#[test]
fn the_carry_saves_a_later_login_into_the_store() {
    let _home = HomeSandbox::new();
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    let item = pair("succ-acc", "succ-ref", 2000);
    assert_eq!(carry("b", &item).expect("carry"), BareItemCarry::Saved);
    assert_eq!(read_json(&store("b")), item);
}

/// A bare-item carry that copied the item's login into the owner's store
/// spawns the copy-back anchor worker: the carried login has no other anchor
/// site, so the worker looks it up after the hold and anchors while the store
/// still holds it.
#[test]
fn a_bare_item_carry_anchors_the_login_it_copied() {
    let home = HomeSandbox::new();
    let (base, server) = crate::testutil::serve_endpoints(1, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-item"}}"#.to_string())
    });
    let endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    let item = pair("succ-acc", "succ-ref", 2000);
    assert_eq!(carry("b", &item).expect("carry"), BareItemCarry::Saved);
    crate::testutil::join_background_tasks();
    drop(endpoints);
    let seen = server.join().expect("listener");
    assert_eq!(
        seen.iter()
            .filter(|p| p.starts_with("/api/oauth/profile"))
            .count(),
        1,
        "the anchor worker's lookup is the carry's only request: {seen:?}"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &ProfileName::from("b"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        )
        .as_deref(),
        Some("uuid-item"),
        "the copy-back anchor worker anchors the login the carry copied"
    );
}

/// The item is whatever account's Claude Code last wrote it, so the keys
/// beside its login (MCP logins, identity keys) may be another account's:
/// the carry takes the login and keeps the store's own keys.
#[test]
fn the_carry_takes_the_login_alone() {
    let _home = HomeSandbox::new();
    let own_mcp = serde_json::json!({ "b-server": { "accessToken": "b-mcp" } });
    let mut held = pair("b-acc", "b-ref", 1000);
    held["mcpOAuth"] = own_mcp.clone();
    profile_holding("b", &held, None);
    let mut item = pair("succ-acc", "succ-ref", 2000);
    item["mcpOAuth"] = serde_json::json!({ "a-server": { "accessToken": "a-mcp" } });
    item["organizationUuid"] = serde_json::json!("org-of-a");
    assert_eq!(carry("b", &item).expect("carry"), BareItemCarry::Saved);
    let saved = read_json(&store("b"));
    assert_eq!(saved["claudeAiOauth"]["accessToken"], "succ-acc");
    assert_eq!(saved["claudeAiOauth"]["refreshToken"], "succ-ref");
    assert_eq!(saved["mcpOAuth"], own_mcp);
    assert!(saved.get("organizationUuid").is_none(), "{saved}");
}

#[test]
fn the_carry_keeps_a_store_that_outranks_or_outlived_the_item() {
    let _home = HomeSandbox::new();
    profile_holding("later", &pair("l-acc", "l-ref", 3000), None);
    profile_holding("spent", &pair("s-acc", "s-ref", 1000), None);
    spend("spent", "succ-ref");
    let item = pair("succ-acc", "succ-ref", 2000);
    for name in ["later", "spent"] {
        let before = fs::read(store(name)).expect("read");
        assert_eq!(
            carry(name, &item).expect("carry"),
            BareItemCarry::Kept,
            "{name}"
        );
        assert_eq!(fs::read(store(name)).expect("read"), before, "{name}");
    }
}

#[test]
fn the_carry_refuses_what_it_cannot_judge() {
    let _home = HomeSandbox::new();
    profile_holding("unread", &pair("u-acc", "u-ref", 1000), None);
    fs::write(
        store("unread").with_file_name("auth.spent.json"),
        b"not json",
    )
    .expect("write record");
    profile_holding("pending", &pair("p-acc", "p-ref", 1000), None);
    fs::write(
        store("pending").with_file_name("credentials.json.pending"),
        b"{}",
    )
    .expect("stage");
    // A live stage's minted pair is lost once its base changes under it.
    profile_holding("staged", &pair("st-acc", "st-ref", 1000), None);
    stage("staged");
    let item = pair("succ-acc", "succ-ref", 2000);
    for name in ["unread", "pending", "staged"] {
        let before = fs::read(store(name)).expect("read");
        assert_eq!(
            carry(name, &item).expect("carry"),
            BareItemCarry::Refused,
            "{name}"
        );
        assert_eq!(fs::read(store(name)).expect("read"), before, "{name}");
    }
    let mint = serde_json::json!({ "claudeAiOauth": { "accessToken": "m", "expiresAt": 9000 } });
    assert_eq!(
        carry("pending", &mint).expect("carry"),
        BareItemCarry::Refused,
        "a login with no refresh token is no rotating pair"
    );
}

// ── the pre-flock settle (switch, sign-out, guarded relink) ────────────────

fn settle(
    item: &serde_json::Value,
    writer: BareItemWriter,
    probed: Result<&str, &str>,
) -> Result<BareItemSettle> {
    settle_bare_item_before_write(item, writer, |_| {
        probed
            .map(AccountId::from)
            .map_err(|cause| anyhow::anyhow!("{cause}"))
    })
}

fn settled(
    notice: Option<&str>,
    saved_into: Option<&str>,
    placed: Option<[u8; 32]>,
) -> BareItemSettle {
    BareItemSettle::Settled(BareItemSettled {
        notice: notice.map(|line| crate::claude::BareItemNotice::Saved(line.to_string())),
        saved_into: saved_into.map(ProfileName::from),
        placed,
    })
}

#[test]
fn a_switch_saves_a_siblings_unsaved_login_before_it_writes() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let item = pair("succ-acc", "succ-ref", 2000);
    let settled = settle(&item, BareItemWriter::Switch, Ok("uuid-b")).expect("settle");
    assert_eq!(read_json(&store("b")), item);
    assert_eq!(
        settled,
        self::settled(
            Some("saved the Keychain login Claude Code wrote into b"),
            Some("b"),
            None
        )
    );
}

#[test]
fn a_switch_over_a_saved_login_settles_without_a_probe() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    roster(&["a"], "a");
    let settled = settle_bare_item_before_write(
        &pair("a-acc", "a-ref", 1000),
        BareItemWriter::Switch,
        |_| panic!("a saved login needs no probe"),
    )
    .expect("settle");
    assert_eq!(settled, self::settled(None, None, None));
}

#[test]
fn a_switch_whose_lookup_fails_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    roster(&["a"], "a");
    let before = fs::read(store("a")).expect("read");
    let item = pair("succ-acc", "succ-ref", 2000);
    for (writer, verb, retry) in [
        (BareItemWriter::Switch, "switching", "run the switch again"),
        (BareItemWriter::SignOut, "signing out", "try again"),
    ] {
        let err = settle(&item, writer, Err("connection refused")).expect_err("refused");
        assert_eq!(
            format!("{err:#}"),
            format!(
                "the macOS Keychain holds a login no clauth account has saved yet, and clauth \
                 could not look up its owner (connection refused); not {verb}, so that login \
                 is not lost; {retry} once online"
            )
        );
    }
    assert_eq!(fs::read(store("a")).expect("read"), before);
}

/// A settle that cannot place the item's login asks instead of overwriting
/// it: the caller shows the question on a
/// terminal or in the TUI, and refuses where nobody can answer. Every case
/// writes nothing.
#[test]
fn a_switch_asks_when_it_cannot_place_the_items_login() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-shared"));
    profile_holding("c", &pair("c-acc", "c-ref", 1000), Some("uuid-shared"));
    roster(&["a", "b", "c"], "a");
    let item = pair("stranger-acc", "stranger-ref", 2000);
    let stores = || ["a", "b", "c"].map(|n| fs::read(store(n)).expect("read"));
    let before = stores();
    assert_eq!(
        settle(&item, BareItemWriter::Switch, Ok("uuid-nobody")).expect("settle"),
        BareItemSettle::NeedsChoice(BareItemUnplaced::UnknownAccount),
        "every login-holding profile is cached and none is the item's account"
    );
    assert_eq!(
        settle(&item, BareItemWriter::Switch, Ok("uuid-shared")).expect("settle"),
        BareItemSettle::NeedsChoice(BareItemUnplaced::SharedBy("b".into(), "c".into())),
        "two profiles share the item's account"
    );
    assert_eq!(stores(), before);
}

/// The owner's account id was never cached (a force snapshot removed it, or
/// its login probe failed): the item may be that profile's own successor, so
/// replacing it could kill the account.
#[test]
fn a_switch_asks_while_a_login_holding_profile_has_no_cached_id() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    keyless_profile("k");
    roster(&["a", "b", "k"], "a");
    let before = fs::read(store("b")).expect("read");
    assert_eq!(
        settle_bare_item_before_write(
            &pair("succ-acc", "succ-ref", 2000),
            BareItemWriter::SignOut,
            |token| match token {
                "b-acc" => Err(anyhow::anyhow!("connection refused")),
                _ => Ok(AccountId::from("uuid-b")),
            }
        )
        .expect("settle"),
        BareItemSettle::NeedsChoice(BareItemUnplaced::NotCached)
    );
    assert_eq!(fs::read(store("b")).expect("read"), before);
}

/// The uncached profile's own unexpired token names its account: once that
/// id is cached, the item's login places into it and the writer goes on.
#[test]
fn a_switch_looks_an_uncached_profiles_account_up_and_saves_into_it() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    roster(&["a", "b"], "a");
    let item = pair("succ-acc", "succ-ref", 2000);
    let settled = settle(&item, BareItemWriter::Switch, Ok("uuid-b")).expect("settle");
    assert_eq!(read_json(&store("b")), item);
    assert_eq!(
        settled,
        self::settled(
            Some("saved the Keychain login Claude Code wrote into b"),
            Some("b"),
            None
        )
    );
}

/// A keyless profile holds no login, so its missing id names no candidate
/// owner: an id no login-holding profile is cached with is a stranger's.
#[test]
fn a_keyless_profiles_missing_id_leaves_a_stranger_unknown() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    keyless_profile("k");
    roster(&["a", "k"], "a");
    assert_eq!(
        settle(
            &pair("stranger-acc", "stranger-ref", 2000),
            BareItemWriter::Switch,
            Ok("uuid-nobody")
        )
        .expect("settle"),
        BareItemSettle::NeedsChoice(BareItemUnplaced::UnknownAccount)
    );
}

/// `/profile` answers 401 for an expired access token for good, so the settle
/// asks without spending a probe.
#[test]
fn a_switch_over_an_expired_unsaved_login_asks_without_a_probe() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    roster(&["a"], "a");
    let before = fs::read(store("a")).expect("read");
    let asked = settle_bare_item_before_write(
        &expired_pair("old-acc", "old-ref"),
        BareItemWriter::Switch,
        |_| panic!("an expired access token is never probed"),
    )
    .expect("settle");
    assert_eq!(
        asked,
        BareItemSettle::NeedsChoice(BareItemUnplaced::Expired)
    );
    assert_eq!(fs::read(store("a")).expect("read"), before);
}

/// An expired login a store already holds, or whose refresh token the server
/// consumed, strands nothing: the settle passes it as before.
#[test]
fn an_expired_login_that_strands_nothing_settles_as_before() {
    let _home = HomeSandbox::new();
    profile_holding("a", &expired_pair("a-acc", "a-ref"), Some("uuid-a"));
    spend("a", "dead-ref");
    roster(&["a"], "a");
    for item in [
        expired_pair("a-acc", "a-ref"),
        expired_pair("dead-acc", "dead-ref"),
    ] {
        assert_eq!(
            settle_bare_item_before_write(&item, BareItemWriter::Switch, |_| panic!("no probe"))
                .expect("settle"),
            settled(None, None, None)
        );
    }
}

/// The question and the refusal, per reason, by equality.
#[test]
fn the_unplaced_question_and_refusal_name_their_reason() {
    for (unplaced, reason) in [
        (
            BareItemUnplaced::NotCached,
            "its account's id is not cached yet",
        ),
        (
            BareItemUnplaced::SharedBy("p1".into(), "p2".into()),
            "two profiles share its account (p1, p2)",
        ),
        (
            BareItemUnplaced::Expired,
            "its access token expired or was revoked",
        ),
        (
            BareItemUnplaced::UnknownAccount,
            "no clauth account is logged in to its account",
        ),
    ] {
        assert_eq!(unplaced.reason(), reason);
        assert_eq!(
            unplaced.question(),
            format!(
                "the macOS Keychain holds a login no clauth account has saved ({reason}); what \
                 should clauth do with it?"
            )
        );
        for (writer, verb) in [
            (BareItemWriter::Switch, "switching"),
            (BareItemWriter::SignOut, "signing out"),
        ] {
            assert_eq!(
                format!("{:#}", unplaced.refusal(writer)),
                format!(
                    "the macOS Keychain holds a login no clauth account has saved ({reason}); \
                     not {verb}, so that login is not lost; save it first with:  clauth \
                     capture <name>"
                )
            );
        }
    }
}

/// What `clauth capture` and the prompt's `save` take on macOS: the bare
/// item's login when no store holds it and the server has not consumed it,
/// else nothing (the capture then reads the credentials file as before).
#[test]
fn capture_takes_the_items_login_only_while_no_store_saved_it() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    spend("a", "dead-ref");
    roster(&["a"], "a");
    let unsaved = pair("succ-acc", "succ-ref", 2000);
    let login = unsaved_bare_item_login(&unsaved).expect("an unsaved login is captured");
    assert_eq!(login.access_token(), Some("succ-acc"));
    assert_eq!(login.refresh_token(), Some("succ-ref"));
    let expired = expired_pair("old-acc", "old-ref");
    assert_eq!(
        unsaved_bare_item_login(&expired).and_then(|l| l.refresh_token().map(str::to_string)),
        Some("old-ref".to_string()),
        "an expired login's refresh token still saves the account"
    );
    for (item, why) in [
        (pair("a-acc", "a-ref", 1000), "a store holds it"),
        (pair("dead-acc", "dead-ref", 2000), "the server consumed it"),
        (
            serde_json::json!({ "claudeAiOauth": { "accessToken": "mint-acc" } }),
            "no refresh token",
        ),
        (serde_json::json!({ "mcpOAuth": {} }), "no login"),
    ] {
        assert!(unsaved_bare_item_login(&item).is_none(), "{why}");
    }
}

#[test]
fn a_switch_refuses_while_the_owners_store_cannot_take_the_login() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    stage("b");
    let before = fs::read(store("b")).expect("read");
    let err = settle(
        &pair("succ-acc", "succ-ref", 2000),
        BareItemWriter::Switch,
        Ok("uuid-b"),
    )
    .expect_err("refused");
    assert_eq!(
        format!("{err:#}"),
        "the macOS Keychain holds b's login, but b's saved login is mid-rotation or \
         unreadable; not switching, so that login is not lost; run the switch again in a minute"
    );
    assert_eq!(fs::read(store("b")).expect("read"), before);
}

/// The owner already holds a later login: the item's older pair strands
/// nothing, so the writer may replace it, with no notice.
#[test]
fn a_switch_over_a_login_its_owner_outlived_hands_the_guard_its_key() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 9000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let before = fs::read(store("b")).expect("read");
    let settled = settle(
        &pair("older-acc", "older-ref", 2000),
        BareItemWriter::Switch,
        Ok("uuid-b"),
    )
    .expect("settle");
    assert_eq!(
        settled,
        self::settled(None, None, Some(sha256("older-acc")))
    );
    assert_eq!(fs::read(store("b")).expect("read"), before);
}

// ── the daemon leg ─────────────────────────────────────────────────────────

#[test]
fn the_leg_saves_a_siblings_successor_then_puts_the_active_login_back() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let item = pair("rescue-acc", "rescue-ref", 2000);
    let leg = run_leg(&item, "a", Some("uuid-b"));
    assert_eq!(leg.probes, vec!["rescue-acc".to_string()]);
    assert_eq!(read_json(&store("b")), item);
    assert_eq!(leg.restores, vec![None]);
    assert_eq!(
        leg.lines,
        line("saved the Keychain login Claude Code wrote into b and put a back")
    );
}

/// With a keyless active profile, or none, the leg still saves the item's
/// login into its owner; the restore then signs the item out.
#[test]
fn the_leg_saves_into_the_owner_whatever_the_active_profile_holds() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    keyless_profile("key");
    roster(&["a", "key"], "key");
    let item = pair("keyless-acc", "keyless-ref", 2000);
    let keyless = run_leg_with(&item, Some("key"), Ok("uuid-a"), true);
    assert_eq!(read_json(&store("a")), item);
    assert_eq!(keyless.restores, vec![None]);
    assert_eq!(
        keyless.lines,
        line(
            "saved the Keychain login Claude Code wrote into a and signed the Keychain out, \
             since key has no login to put back"
        )
    );

    let next = pair("next-acc", "next-ref", 3000);
    let none = run_leg_with(&next, None, Ok("uuid-a"), true);
    assert_eq!(read_json(&store("a")), next);
    assert_eq!(none.restores, vec![None]);
    assert_eq!(
        none.lines,
        line(
            "saved the Keychain login Claude Code wrote into a and signed the Keychain out, \
             since no clauth account is active"
        )
    );
}

#[test]
fn the_leg_puts_the_active_login_back_over_a_sibling_login_a_store_holds() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), None);
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    roster(&["a", "b"], "a");
    let leg = run_leg(&pair("b-acc", "b-ref", 1000), "a", None);
    assert!(leg.probes.is_empty(), "token equality needs no probe");
    assert_eq!(leg.restores, vec![None]);
    assert_eq!(
        leg.lines,
        line(
            "the macOS Keychain held b's login, which b already has saved or has replaced \
             with a newer one; put a back"
        )
    );
}

/// A sibling's mint (an access token alone, in `session-token.json`) is a
/// saved login too.
#[test]
fn the_leg_puts_the_active_login_back_over_a_siblings_mint() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), None);
    profile_holding("b", &pair("b-acc", "b-ref", 1000), None);
    roster(&["a", "b"], "a");
    let mint = serde_json::json!({ "claudeAiOauth": { "accessToken": "mint-b" } });
    fs::write(
        store("b").with_file_name("session-token.json"),
        serde_json::to_vec(&mint).expect("ser"),
    )
    .expect("write mint");
    let leg = run_leg(&mint, "a", None);
    assert!(leg.probes.is_empty(), "token equality needs no probe");
    assert_eq!(leg.restores, vec![None]);
    assert_eq!(
        leg.lines,
        line(
            "the macOS Keychain held b's login, which b already has saved or has replaced \
             with a newer one; put a back"
        )
    );
}

#[test]
fn the_leg_adopts_the_active_accounts_successor_and_restores_nothing() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let item = pair("adopt-acc", "adopt-ref", 2000);
    let leg = run_leg(&item, "a", Some("uuid-a"));
    assert_eq!(read_json(&store("a")), item);
    assert!(leg.restores.is_empty(), "{:?}", leg.restores);
    assert_eq!(
        leg.lines,
        line("the macOS Keychain holds a's own login, refreshed by Claude Code; saved it into a")
    );
}

/// The item holds an older login of the active account: its store keeps the
/// newer one, which goes back.
#[test]
fn the_leg_puts_the_active_login_back_over_an_older_one_of_its_own() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 9000), Some("uuid-a"));
    roster(&["a"], "a");
    let before = fs::read(store("a")).expect("read");
    let leg = run_leg(
        &pair("own-older-acc", "own-older-ref", 2000),
        "a",
        Some("uuid-a"),
    );
    assert_eq!(fs::read(store("a")).expect("read"), before);
    assert_eq!(leg.restores, vec![Some(sha256("own-older-acc"))]);
    assert_eq!(
        leg.lines,
        line("the macOS Keychain held an older login of a's; put its current one back")
    );
}

/// A sibling store that already holds a later login keeps it; the item's
/// older pair is then no account's only live one, so the active login goes
/// back with the item's key handed to the writer guard.
#[test]
fn the_leg_restores_over_an_item_its_owner_outlived() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 9000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let before = fs::read(store("b")).expect("read");
    let leg = run_leg(&pair("older-acc", "older-ref", 2000), "a", Some("uuid-b"));
    assert_eq!(fs::read(store("b")).expect("read"), before);
    assert_eq!(leg.restores, vec![Some(sha256("older-acc"))]);
    assert_eq!(
        leg.lines,
        line(
            "the macOS Keychain held b's login, which b already has saved or has replaced \
             with a newer one; put a back"
        )
    );
}

/// A restore that did not land (a switch moved the active profile meanwhile)
/// still spends the token's probe for the window.
#[test]
fn a_restore_that_did_not_land_still_spends_the_probe() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 9000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let item = pair("unlanded-acc", "unlanded-ref", 2000);
    let first = run_leg_with(&item, Some("a"), Ok("uuid-b"), false);
    assert_eq!(first.probes, vec!["unlanded-acc".to_string()]);
    let again = run_leg_with(&item, Some("a"), Ok("uuid-b"), false);
    assert!(again.probes.is_empty(), "one probe per token per window");
}

#[test]
fn the_leg_writes_nothing_without_one_owner_and_probes_a_token_once() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    let stores_before = (
        fs::read(store("a")).expect("read"),
        fs::read(store("b")).expect("read"),
    );
    let item = pair("orphan-acc", "orphan-ref", 2000);
    let leg = run_leg(&item, "a", Some("uuid-nobody"));
    assert_eq!(leg.probes, vec!["orphan-acc".to_string()]);
    assert!(leg.restores.is_empty());
    assert_eq!(leg.lines, vec![LEFT.to_string()]);
    let again = run_leg(&item, "a", Some("uuid-b"));
    assert!(again.probes.is_empty(), "one probe per token per window");
    assert!(again.restores.is_empty());
    assert!(again.lines.is_empty(), "{:?}", again.lines);
    assert_eq!(
        (
            fs::read(store("a")).expect("read"),
            fs::read(store("b")).expect("read")
        ),
        stores_before
    );
}

#[test]
fn the_leg_names_a_failed_lookup_and_waits_out_the_window() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    roster(&["a"], "a");
    let before = fs::read(store("a")).expect("read");
    let item = pair("lookup-acc", "lookup-ref", 2000);
    let leg = run_leg_with(&item, Some("a"), Err("connection refused"), true);
    assert_eq!(leg.probes, vec!["lookup-acc".to_string()]);
    assert!(leg.restores.is_empty());
    assert_eq!(
        leg.lines,
        line(
            "the macOS Keychain holds a login no clauth account has saved, and clauth could \
             not look up its owner (connection refused); left it in place, trying again in 15 \
             minutes"
        )
    );
    let again = run_leg_with(&item, Some("a"), Ok("uuid-a"), true);
    assert!(again.probes.is_empty(), "one probe per token per window");
    assert_eq!(fs::read(store("a")).expect("read"), before);
}

#[test]
fn the_leg_leaves_a_login_its_owners_store_cannot_take() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "b-ref", 1000), Some("uuid-b"));
    roster(&["a", "b"], "a");
    stage("b");
    let before = fs::read(store("b")).expect("read");
    let leg = run_leg(&pair("staged-acc", "staged-ref", 2000), "a", Some("uuid-b"));
    assert!(leg.restores.is_empty());
    assert_eq!(fs::read(store("b")).expect("read"), before);
    assert_eq!(
        leg.lines,
        line(
            "the macOS Keychain holds b's login, but b's saved login is mid-rotation or \
             unreadable; left it in place, trying again in 15 minutes"
        )
    );
}

#[test]
fn the_leg_places_nothing_two_profiles_could_both_claim() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    profile_holding("b", &pair("b-acc", "twice-ref", 1000), Some("uuid-shared"));
    profile_holding("c", &pair("c-acc", "twice-ref", 1000), Some("uuid-shared"));
    roster(&["a", "b", "c"], "a");

    // Two stores hold the token: it is saved, so the active login goes back
    // with nothing carried and no probe.
    let held_twice = run_leg(&pair("twice-acc", "twice-ref", 2000), "a", Some("uuid-b"));
    assert!(
        held_twice.probes.is_empty(),
        "a token two stores hold is not probed"
    );
    assert_eq!(held_twice.restores, vec![None]);
    assert!(held_twice.lines.is_empty(), "{:?}", held_twice.lines);

    let before = fs::read(store("b")).expect("read");
    let one_id = run_leg(
        &pair("shared-acc", "shared-ref", 2000),
        "a",
        Some("uuid-shared"),
    );
    assert_eq!(one_id.probes, vec!["shared-acc".to_string()]);
    assert!(one_id.restores.is_empty());
    assert_eq!(one_id.lines, vec![LEFT.to_string()]);
    assert_eq!(fs::read(store("b")).expect("read"), before);
}

/// An expired unsaved item cannot be looked up (`/profile` answers 401 for
/// good) and must not be overwritten: the leg skips the probe, writes
/// nothing, and says so once per window.
#[test]
fn the_leg_leaves_an_expired_unsaved_login_without_a_probe() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    roster(&["a"], "a");
    let item = expired_pair("lapsed-leg-acc", "lapsed-leg-ref");
    let first = run_leg(&item, "a", Some("uuid-a"));
    assert!(first.probes.is_empty(), "an expired token is never probed");
    assert!(first.restores.is_empty());
    assert_eq!(
        first.lines,
        line(
            "the macOS Keychain holds an expired login no clauth account has saved; left it in \
             place until Claude Code refreshes it"
        )
    );
    let again = run_leg(&item, "a", Some("uuid-a"));
    assert!(again.lines.is_empty(), "once per window: {:?}", again.lines);
    assert!(again.probes.is_empty() && again.restores.is_empty());
}

/// A spent item serves a dead login: the active login goes back over it.
#[test]
fn the_leg_puts_the_active_login_back_over_a_spent_item() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("a-acc", "a-ref", 1000), Some("uuid-a"));
    spend("a", "dead-ref");
    roster(&["a"], "a");
    let spent = run_leg(&pair("dead-acc", "dead-ref", 2000), "a", Some("uuid-a"));
    assert!(spent.probes.is_empty(), "a spent token needs no probe");
    assert_eq!(spent.restores, vec![None]);
    assert_eq!(
        spent.lines,
        line(
            "the macOS Keychain held a login that no longer works (its token was already \
             rotated); put a back"
        )
    );
}

/// The carry into an owner refuses an item whose chain another roster
/// profile's store already holds: that login is saved, and copying it would
/// put one single-use chain in two stores.
#[test]
fn a_carry_never_copies_a_chain_another_store_holds() {
    let _home = HomeSandbox::new();
    profile_holding("a", &pair("at-a", "rt-a", 1), None);
    profile_holding("b", &pair("at-x", "rt-x", 1), None);
    roster(&["a", "b"], "a");
    let err = carry("a", &pair("at-x-later", "rt-x", 5)).expect_err("b's chain refuses");
    assert_eq!(err.to_string(), "this login is already saved in 'b'");
    assert_eq!(read_json(&store("a")), pair("at-a", "rt-a", 1), "a's store");
    assert_eq!(read_json(&store("b")), pair("at-x", "rt-x", 1), "b's store");
}

/// The prompt, the tip and the refusal, whole.
#[test]
fn an_unread_item_asks_and_refuses_in_its_own_words() {
    let unread = BareItemUnplaced::Unread;

    assert_eq!(
        unread.question(),
        "could not read the macOS Keychain, and it may hold a login no clauth account has saved"
    );
    assert_eq!(
        unread.tip(),
        Some(
            "tip: run this on the Mac's own screen and allow the Keychain dialog, then clauth \
             can read it"
        )
    );
    assert!(!unread.offers_save(), "an unread login cannot be saved");
    assert_eq!(
        format!("{:#}", unread.refusal(BareItemWriter::Switch)),
        "could not read the macOS Keychain, and it may hold a login no clauth account has \
         saved; not switching, so that login is not lost; run the command again from a \
         terminal to choose"
    );

    for other in [
        BareItemUnplaced::NotCached,
        BareItemUnplaced::SharedBy("a".into(), "b".into()),
        BareItemUnplaced::UnknownAccount,
        BareItemUnplaced::Expired,
    ] {
        assert!(other.offers_save(), "{other:?}");
    }
}

/// A stage beside a torn store is never a login the restore puts back: its
/// lander reads the store before it judges the stage, so a torn store fails
/// that read and the lander refuses; an unparseable `.staged` (`b"{}"`) is no
/// stage to the reader, so the restore goes on to the torn store and signs the
/// item out. Either way the leg's tail is the sign-out line, never "put a
/// back". The legacy `.pending` sidecar is a LOAD's to adopt, never this
/// restore's, so it does not count either.
#[test]
fn a_stage_beside_a_torn_store_is_never_a_login_the_restore_puts_back() {
    let _home = HomeSandbox::new();
    let active = ProfileName::from("a");
    profile_holding("a", &pair("at-a", "rt-a", 1), None);

    assert!(
        bare_item_active_has_login(&active),
        "a readable store holds the login to put back"
    );
    assert_eq!(
        bare_item_restore_tail(Some(&active)),
        "put a back",
        "the leg names the readable store's put-back"
    );

    fs::write(store("a"), b"{torn").expect("tear the active store");
    assert!(
        !bare_item_active_has_login(&active),
        "a torn store with no stage signs the item out"
    );
    assert_eq!(
        bare_item_restore_tail(Some(&active)),
        "signed the Keychain out, since a has no login to put back",
        "the leg names the sign-out over a torn stage-less store"
    );

    live_stage("a", "rt-a", "at-a", "at-a-next", "rt-a-next");
    assert!(
        !bare_item_active_has_login(&active),
        "a stage the lander cannot land is no login the restore puts back"
    );
    assert_eq!(
        bare_item_restore_tail(Some(&active)),
        "signed the Keychain out, since a has no login to put back",
        "a parseable stage beside a torn store does not make the tail a put-back"
    );

    stage("a");
    assert!(
        !bare_item_active_has_login(&active),
        "an unparseable stage is absent to the restore's reader"
    );
    assert_eq!(
        bare_item_restore_tail(Some(&active)),
        "signed the Keychain out, since a has no login to put back",
        "the leg names the sign-out over a torn store whose only stage does not read"
    );

    fs::remove_file(
        profile_dir(&active)
            .expect("profile dir")
            .join("credentials.json.staged"),
    )
    .expect("remove the stage");
    fs::write(
        profile_dir(&active)
            .expect("profile dir")
            .join("credentials.json.pending"),
        b"{}",
    )
    .expect("stage the legacy sidecar");
    assert!(
        !bare_item_active_has_login(&active),
        "the legacy sidecar is a load's to adopt, not the restore's to land"
    );
    assert_eq!(
        bare_item_restore_tail(Some(&active)),
        "signed the Keychain out, since a has no login to put back",
        "the leg names the sign-out over a torn store whose only stage is legacy"
    );
}

/// The restore's own lander over the two states a `.staged` file can hold
/// beside a torn store, driven through the functions the restore calls:
///
/// - a parseable stage is never landed: `resolve_stage` reads the store first
///   and a torn store fails that parse, so `land_stage_for_install` refuses,
///   the stage stays on disk and the store keeps its bytes;
/// - an unparseable stage (`b"{}"`) is absent to `StagedPair::read`, the
///   lander succeeds with nothing to land, the torn store stays unlinkable,
///   and the restore's absent-source arm signs the item out.
#[test]
fn a_torn_store_never_lands_a_stage_and_takes_the_sign_out_arm() {
    let _home = HomeSandbox::new();
    let active = ProfileName::from("a");
    profile_holding("a", &pair("at-a", "rt-a", 1), None);
    fs::write(store("a"), b"{torn").expect("tear the active store");
    let torn = fs::read(store("a")).expect("read the torn store");

    live_stage("a", "rt-a", "at-a", "at-a-next", "rt-a-next");
    let guard = crate::runtime::RotationGuard::acquire(&active).expect("rotation guard");
    crate::oauth::land_stage_for_install(&active, &guard)
        .expect_err("a torn store's stage cannot be judged, so nothing lands");
    drop(guard);
    assert!(
        crate::oauth::StagedPair::read(&active).is_some(),
        "the stage is still on disk, unlanded"
    );
    assert_eq!(
        fs::read(store("a")).expect("read"),
        torn,
        "the store keeps its torn bytes"
    );

    fs::write(store("a").with_file_name("credentials.json.staged"), b"{}")
        .expect("stage an unparseable rotation");
    assert!(
        crate::oauth::StagedPair::read(&active).is_none(),
        "an unparseable stage is absent to the reader"
    );
    let guard = crate::runtime::RotationGuard::acquire(&active).expect("rotation guard");
    crate::oauth::land_stage_for_install(&active, &guard)
        .expect("an unparseable stage leaves nothing to land");
    drop(guard);
    let target = install_source_path(&active).expect("install source");
    assert!(
        !linkable_install_source(&target),
        "the torn store holds no login to install"
    );
    assert_eq!(
        keychain_mirror_verdict(linkable_install_source(&target), AbsentSource::SignOut),
        KeychainMirrorAction::SignOut,
        "the restore's absent-source arm signs the item out over a torn store"
    );
}

/// The prompt's save sites read a fresh config after their prompts, before any
/// write: the config a caller holds predates the prompts, and a save written
/// from it would revert a profile another clauth created or a switch the
/// daemon made meanwhile. Both sites are macOS-only arms no Linux test can
/// drive, so the wiring is pinned in the source.
#[test]
fn the_prompt_save_sites_read_a_fresh_config_after_their_prompts() {
    let save = fn_body(
        "fn save_bare_item_as_profile_fresh(",
        include_str!("../../src/actions.rs"),
    );
    assert!(
        save.contains("crate::profile::load_config()"),
        "the prompt's save reads a fresh config, not the caller's pre-prompt copy"
    );
    assert!(
        save.contains("save_bare_item_as_profile(&mut fresh"),
        "the save lands on the fresh config"
    );
    assert!(
        save.contains("*config = fresh"),
        "the caller's config becomes the config the save landed on"
    );

    let login = fn_body("fn cmd_login(", include_str!("../../src/main.rs"));
    let confirm_before_fresh = |body: &str| {
        let confirm = body
            .find("confirm_claimed_reauth")
            .expect("the reauth confirm runs before its callbacks");
        let fresh = body
            .find("let mut fresh = load_config()")
            .expect("the reauth settle reads a fresh config");
        confirm < fresh
    };
    assert!(
        confirm_before_fresh(&login),
        "the reauth settle reads its config after the confirm"
    );
    // Controls through the same matcher: a config read before the confirm is
    // flagged, the confirm-then-read order passes.
    assert!(
        !confirm_before_fresh("let mut fresh = load_config()?; confirm_claimed_reauth(..)"),
        "control: a config read before the confirm is flagged"
    );
    assert!(
        confirm_before_fresh("confirm_claimed_reauth(..); let mut fresh = load_config()"),
        "control: the confirm-then-read order passes"
    );
    // The settle's call and its first argument sit on separate lines, so the
    // scan compares whitespace-collapsed text; a synthetic pair pins the
    // matcher: a wrapped call joins, a different argument does not.
    let joined = |src: &str| src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        joined("settle_bare_item_for_cli(\n    &mut fresh,")
            .contains("settle_bare_item_for_cli( &mut fresh,")
    );
    assert!(
        !joined("settle_bare_item_for_cli(\n    &fresh,")
            .contains("settle_bare_item_for_cli( &mut fresh,")
    );
    assert!(
        joined(&login).contains("settle_bare_item_for_cli( &mut fresh,"),
        "the settle runs on the fresh config"
    );
    // One site each: the declaration and the settle call that takes it by
    // name, so two different sites (a second fresh local beside a moved
    // settle) cannot satisfy the checks above.
    let body = joined(&login);
    assert_eq!(
        body.matches("let mut fresh = load_config()?;").count(),
        1,
        "the reauth closes over one fresh config read"
    );
    assert_eq!(
        body.matches("_placed = settle_bare_item_for_cli( &mut fresh,")
            .count(),
        1,
        "the reauth's one settle takes that fresh config"
    );
    let site = body
        .find("let mut fresh = load_config()?;")
        .expect("the reauth settle reads a fresh config");
    let body_confirm = body
        .find("confirm_claimed_reauth")
        .expect("the reauth confirm runs before its callbacks");
    assert!(
        body_confirm < site,
        "the reauth settle reads its config after the confirm"
    );
}

/// The restore's first doc sentence: the torn-store sign-out outcome, fixed.
const RESTORE_FIRST_SENTENCE: &str = "`active`'s login back into the bare item, or sign the \
    item out when `active` stores no readable login (a torn store reads as none) or there is no \
    active profile, skipped when a switch landed since the leg read the active profile";

/// Whether `doc`'s first sentence is the torn-store sign-out, flattened across
/// the doc's line breaks. An equality, not a word search: a doc that keeps
/// "torn" while dropping the outcome clause does not pass.
fn doc_names_the_torn_store_sign_out(doc: &str) -> bool {
    let flat = doc
        .lines()
        .map(|line| line.trim().trim_start_matches("///").trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let first = flat
        .split_once(". ")
        .map_or(flat.as_str(), |(sentence, _)| sentence);
    first == RESTORE_FIRST_SENTENCE
}

/// The restore's doc names the torn-store sign-out: a torn active store reads
/// as "stores no login" and signs the item out, the outcome nobody expects
/// from a put-back leg. Pinned in the source: the doc is the only record.
#[test]
fn the_restore_bare_item_doc_names_the_torn_store_sign_out() {
    let src = include_str!("../../src/claude.rs");
    let (_, after_head) = src
        .split_once("/// macOS: put ")
        .expect("the restore's doc block");
    let (doc, _) = after_head
        .split_once("fn restore_bare_item(")
        .expect("the doc sits on the fn");
    assert!(
        doc.contains("torn"),
        "the restore's doc must name the torn-store sign-out: {doc}"
    );
    assert!(
        doc_names_the_torn_store_sign_out(doc),
        "the restore's first sentence must state the torn-store sign-out: {doc}"
    );
    // Controls for the scan: the fixed sentence passes across a line break,
    // and a doc that keeps "torn" while dropping the outcome does not.
    assert!(
        doc_names_the_torn_store_sign_out(
            "`active`'s login back into the bare item, or sign the item out when `active` \
             stores no readable login (a torn store reads as none) or there is no active \
             profile, skipped when a switch landed since the leg read the active profile. A \
             rotation staged"
        ),
        "control: the fixed first sentence is recognised"
    );
    assert!(
        !doc_names_the_torn_store_sign_out(
            "`active`'s login back into the bare item, or leave the item when `active` stores \
             no readable login (a torn store reads as none) or there is no active profile."
        ),
        "control: naming `torn` without the sign-out outcome does not pass"
    );
}

/// The anchor lookup claims the profile id BEFORE it writes the anchor, under
/// one flock hold: the claim is what a carry lands by, so an anchor written
/// first could name a profile the claim never held (a delete + recreate in
/// the window). Both calls take the same hold, so no test can observe the
/// order at runtime; the wiring is pinned in the source.
#[test]
fn the_anchor_lookup_writes_the_anchor_after_the_claim() {
    let body = fn_body(
        "fn cache_looked_up_anchor(",
        include_str!("../../src/claude.rs"),
    );
    let claim_before_anchor = |body: &str| {
        let claim = body
            .find("claim_unless_proxy_account(name)?")
            .expect("the lookup claims the profile id");
        let anchor = body
            .find("reconcile_identity_anchor_to_held(name, id, held)")
            .expect("the lookup writes the anchor");
        claim < anchor
    };
    assert!(
        claim_before_anchor(&body),
        "the claim lands before the anchor write, so a carry lands by the claimed id"
    );
    // Controls through the same matcher: a reversed pair is flagged, the real
    // order passes.
    assert!(
        !claim_before_anchor(
            "fn cache_looked_up_anchor() {\n    \
             reconcile_identity_anchor_to_held(name, id, held);\n    \
             claim_unless_proxy_account(name)?;\n}\n"
        ),
        "control: an anchor written before the claim is flagged"
    );
    assert!(
        claim_before_anchor(
            "fn cache_looked_up_anchor() {\n    \
             claim_unless_proxy_account(name)?;\n    \
             reconcile_identity_anchor_to_held(name, id, held);\n}\n"
        ),
        "control: the claimed-then-written order passes"
    );
}

/// A source scan's `fn` extractor: the text from the signature to the first
/// line-start closing brace. The `.expect`s pin the extractor alone — a
/// renamed fn reds here instead of scanning nothing — so each scan controls
/// what it matches on its own synthetic inputs.
fn fn_body(start: &str, src: &str) -> String {
    src.split_once(start)
        .expect("fn defined")
        .1
        .split_once("\n}\n")
        .expect("fn body closes")
        .0
        .to_string()
}
