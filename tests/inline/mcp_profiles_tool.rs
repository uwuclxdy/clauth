#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Guard coverage for the MCP `profiles` tool's response shape.
//!
//! It is the largest single thing clauth puts in front of a model — 3,854 real
//! tokens across one operator's 27 profiles before this trim, against 955 for
//! the whole init block — and its own description tells the model to call it at
//! session start. So the two things keeping it small are worth pinning: the
//! `names` filter, and the fields that appear only when they carry news.
//!
//! The `scope: "session"` arm is the folded-in former `which` tool: it resolves
//! through the same `which::resolve_active` tiers the session itself resolves
//! by, renders its one row through the roster's own `profile_line`, and carries
//! `source`.

use super::*;

use crate::profile::{
    AppState, ClaudeCredentials, OAuthToken, Profile, save_app_state, save_profile,
};
use crate::profile_cache::{USAGE_CACHE_FILE, write_profile_cache};
use crate::testutil::{ConfigDirSandbox, HomeSandbox, oauth_profile, write_linked_credentials};
use crate::usage::{PlanInfo, PlanTier, UsageInfo};

/// Two profiles: one plain OAuth account, one third-party with an endpoint.
fn seed_two_profiles() {
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    save_profile(&Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    ))
    .expect("save vendor");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "vendor".into()],
        ..Default::default()
    })
    .expect("save state");
}

/// Drive the async tool on a current-thread runtime.
fn call_profiles(names: Option<Vec<&str>>, scope: Option<&str>) -> CallToolResult {
    let server = ClauthServer::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    rt.block_on(async {
        server
            .profiles(Parameters(ProfilesArgs {
                names: names.map(|v| v.into_iter().map(str::to_string).collect()),
                scope: scope.map(str::to_string),
            }))
            .await
    })
    .expect("profiles returns a tool result, never a transport error")
}

fn first_text(result: &CallToolResult) -> String {
    result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .expect("first content block is text")
}

/// The reply's prose lines, one per roster row.
fn lines(result: &CallToolResult) -> Vec<String> {
    first_text(result).lines().map(str::to_string).collect()
}

/// A row names the available resets its account's last read found, singular
/// at one, and says nothing at zero or with no reading.
#[test]
fn a_row_names_the_banked_limit_resets_it_read() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    let row = || lines(&call_profiles(Some(vec!["solo"]), None));

    assert_eq!(
        row(),
        vec!["- solo (global active) [anthropic]: usage unknown; tier unknown"],
        "no reading names nothing",
    );
    crate::testutil::write_claude_limit_resets("solo", 2, &[], None, 1);
    assert_eq!(
        row(),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; \
             2 limit resets available"
        ],
    );
    crate::testutil::write_claude_limit_resets("solo", 1, &[], None, 1);
    assert_eq!(
        row(),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; \
             1 limit reset available"
        ],
    );
    crate::testutil::write_claude_limit_resets("solo", 0, &[], None, 1);
    assert_eq!(
        row(),
        vec!["- solo (global active) [anthropic]: usage unknown; tier unknown"],
        "a reading of zero names nothing",
    );
    crate::testutil::write_claude_limit_resets("vendor", 1, &[], None, 1);
    assert_eq!(
        lines(&call_profiles(Some(vec!["vendor"]), None)),
        vec![
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; 1 limit reset available; \
             no api key"
        ],
        "the file decides, on an api-key account too",
    );
}

#[test]
fn names_filter_selects_one_profile_case_insensitively() {
    let _home = HomeSandbox::new();
    seed_two_profiles();

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown",
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key",
        ],
        "fixture control: both profiles are visible unfiltered",
    );
    // Wrong case on purpose: the filter resolves through `canonical_name`, the
    // same guard `switch_profile` applies, so a model need not know the stored
    // casing.
    assert_eq!(
        lines(&call_profiles(Some(vec!["VENDOR"]), None)),
        vec!["- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key"],
    );
    // An empty list is the same ask as no list at all, never "nothing".
    assert_eq!(
        lines(&call_profiles(Some(Vec::new()), None)).len(),
        2,
        "an empty `names` list still answers with every profile",
    );
}

/// A third-party key the provider refused (the durable per-credential verdict)
/// marks its row `key rejected` in the account-state run, so a picker skips it
/// before a spawn. The verdict is keyed on the key's fingerprint: an account
/// whose verdict names another fingerprint (a re-captured key) carries no mark.
#[test]
fn a_rejected_api_key_marks_its_row_key_rejected() {
    let _home = HomeSandbox::new();
    let url = Some("https://api.deepseek.com/anthropic".to_string());
    let dead = Profile::new("dead".to_string(), url.clone(), Some("sk-dead".to_string()));
    let fresh = Profile::new("fresh".to_string(), url, Some("sk-fresh".to_string()));
    save_profile(&dead).expect("save dead");
    save_profile(&fresh).expect("save fresh");
    save_app_state(&AppState {
        active_profile: Some("dead".into()),
        profiles: vec!["dead".into(), "fresh".into()],
        ..Default::default()
    })
    .expect("save state");
    let dead_fp = crate::usage::profile_credential_fingerprint(&dead).expect("dead fp");
    let fresh_fp = crate::usage::profile_credential_fingerprint(&fresh).expect("fresh fp");
    crate::profile_cache::write_auth_expired(&dead.name, dead_fp);
    // A stale verdict on the key `fresh` held before its re-capture.
    crate::profile_cache::write_auth_expired(&fresh.name, fresh_fp ^ 1);

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- dead (global active) [DeepSeek, api.deepseek.com]: usage unknown; key rejected",
            "- fresh [DeepSeek, api.deepseek.com]: usage unknown",
        ],
    );
}

/// A setup token the usage probe found refused marks its row `token rejected`,
/// never `key rejected`: the account holds no api key, so the key word names a
/// fix that cannot apply.
#[test]
fn a_refused_setup_token_marks_its_row_token_rejected() {
    let _home = HomeSandbox::new();
    let mut tok = Profile::new("tok".to_string(), None, None);
    crate::testutil::refuse_setup_token(&mut tok);
    save_app_state(&AppState {
        active_profile: Some("tok".into()),
        profiles: vec!["tok".into()],
        ..Default::default()
    })
    .expect("save state");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec!["- tok (global active) [anthropic]: usage unknown; tier unknown; token rejected"],
    );
}

/// `token_rejected` renders in the same contiguous marker run as `key_rejected`.
#[test]
fn a_token_rejected_marker_renders_in_the_state_group() {
    let line = render::profiles_prose(&serde_json::json!({
        "profiles": [{
            "name": "tok",
            "active": false,
            "provider": "DeepSeek",
            "tier": null,
            "host": "api.deepseek.com",
            "windows": {"kind": "third_party"},
            "live_sessions": 1,
            "disabled": true,
            "auth_broken": true,
            "token_rejected": true,
            "canceled": true,
        }]
    }));
    assert_eq!(
        line,
        "- tok [DeepSeek, api.deepseek.com]: usage unknown; 1 live session; disabled; login expired; token rejected; subscription canceled",
    );
}

/// The `profiles` pass reads the job store ONCE, for the live-session tally's
/// background-job term, and shares that one snapshot across the row map; a
/// per-row marker or job walk would be the per-row read this pass must never
/// do.
#[test]
fn the_profiles_pass_reads_the_job_store_once() {
    let _home = HomeSandbox::new();
    seed_two_profiles();

    crate::claude_jobs::reset_job_trees_reads();
    call_profiles(None, None);
    assert_eq!(
        crate::claude_jobs::job_trees_reads(),
        1,
        "one job-store snapshot per pass, shared by every row"
    );
}

/// The session scope holds the same one-snapshot rule: one tally collect per
/// pass, shared by the row, the unknown flag and the live-usage fold — a
/// second collect (or one re-added around `profile_row`) would double the
/// store reads.
#[test]
fn the_session_pass_reads_the_job_store_once() {
    let home = HomeSandbox::new();
    seed_canceled_account();
    let runtime = home.home().join(".clauth/profiles/kerry/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let _dir = ConfigDirSandbox::new(&home, &runtime);

    crate::claude_jobs::reset_job_trees_reads();
    call_profiles(None, Some("session"));
    assert_eq!(
        crate::claude_jobs::job_trees_reads(),
        1,
        "one job-store snapshot per session pass, resolved row included"
    );
}

/// The unresolved shape too: the collect sits before the resolve branch, so a
/// session that resolves nowhere still reads the store exactly once — and no
/// more than once.
#[test]
fn an_unresolved_session_pass_reads_the_job_store_once() {
    let home = HomeSandbox::new();
    let foreign = home.home().join("foreign-config");
    std::fs::create_dir_all(&foreign).expect("foreign dir");
    let _dir = ConfigDirSandbox::new(&home, &foreign);

    crate::claude_jobs::reset_job_trees_reads();
    call_profiles(None, Some("session"));
    assert_eq!(
        crate::claude_jobs::job_trees_reads(),
        1,
        "one job-store snapshot per session pass, unresolved session included"
    );
}

/// The live-session clause is a COUNT off the shared tally the TUI reads
/// ([`crate::live_sessions::LiveTally::collect`]), never a flag: one session
/// renders singular with no delegate clause, on its account alone — pinned by
/// whole-line equality, so a miscount or a stray clause cannot hide behind a
/// substring.
#[test]
fn one_own_session_renders_singular_on_its_account_alone() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "solo"))
        .expect("register own");
    let _m0 = crate::runtime::hold_session_row_marker(
        &crate::profile::ProfileName::from("solo"),
        false,
        "4242-0",
    )
    .expect("hold the own session's marker");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; 1 live session"
                .to_string(),
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
        ],
        "one session renders singular, zero delegates omit the clause, and an \
         account hosting nothing renders none",
    );
}

/// The count is the shared tally's, bare fold included: a bare `claude` starts
/// without `clauth start`, holds no registry row, and burns the account the
/// shared credential link resolves to — so that account's row carries it.
#[test]
fn a_bare_session_counts_on_the_account_the_credential_link_resolves_to() {
    let _home = HomeSandbox::new();
    save_profile(&oauth_profile("solo", "rt-solo")).expect("save solo");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into()],
        ..Default::default()
    })
    .expect("save state");
    write_linked_credentials("rt-solo");
    let _bare = crate::runtime::register_bare_session().expect("hold a bare marker");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; 1 live session"
                .to_string()
        ],
        "the bare session burns the account the link resolves to",
    );
}

/// The same bare-session row, with the credentials file padded by an `mcpOAuth`
/// block past a job record's size: the login still resolves, so the account's
/// row still carries the session.
#[test]
fn a_bare_session_counts_off_a_credentials_file_padded_by_mcp_oauth() {
    let _home = HomeSandbox::new();
    save_profile(&oauth_profile("solo", "rt-solo")).expect("save solo");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into()],
        ..Default::default()
    })
    .expect("save state");
    write_linked_credentials("rt-solo");
    crate::testutil::pad_linked_credentials_past_record_cap();
    let _bare = crate::runtime::register_bare_session().expect("hold a bare marker");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; 1 live session"
                .to_string()
        ],
        "a padded credentials file still attributes the bare session to its account",
    );
}

/// A dead session's registry row — its marker released, awaiting GC — is no
/// live session: the count reads the tally's held-marker filter, never the raw
/// registry.
#[test]
fn a_dead_sessions_row_adds_no_live_session_clause() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "solo"))
        .expect("register a row nothing holds live");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown".to_string(),
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
        ],
        "a row whose marker is not held adds no clause",
    );
}

/// A tally that could not read every dir it counts from has no fleet total, so
/// the per-row counts it does carry may be short. The reply says so instead of
/// printing them as a complete count: an agent picking a target must not read
/// an undercount as the account's real headroom for sessions.
#[test]
fn an_unreadable_store_marks_the_reply_partly_unknown() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "solo"))
        .expect("register own");
    let _m0 = crate::runtime::hold_session_row_marker(
        &crate::profile::ProfileName::from("solo"),
        false,
        "4242-0",
    )
    .expect("hold the own session's marker");
    let claude = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&claude).expect("mkdir .claude");
    std::fs::write(claude.join("jobs"), b"not a directory").expect("block the job store");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; 1 live session"
                .to_string(),
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
            "live sessions: partly unknown (a session store could not be read)".to_string(),
        ],
        "an unreadable store leaves the count incomplete, and the reply says so",
    );
}

/// Two sessions with a delegate among them render plural with the split the
/// chip's own/delegates form carries; three with two delegates keep counting.
#[test]
fn plural_sessions_split_their_delegates_out() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    let name = crate::profile::ProfileName::from("solo");
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "solo"))
        .expect("register own");
    crate::live_sessions::register(&crate::live_sessions::LiveSession {
        is_delegate: true,
        ..crate::testutil::live_row("4242-1", "solo")
    })
    .expect("register delegate");
    let _m0 = crate::runtime::hold_session_row_marker(&name, false, "4242-0")
        .expect("hold the own session's marker");
    let _m1 = crate::runtime::hold_session_row_marker(&name, false, "4242-1")
        .expect("hold the delegate's marker");

    let solo = |lines: Vec<String>| {
        lines
            .into_iter()
            .find(|l| l.starts_with("- solo"))
            .expect("solo row")
    };
    assert_eq!(
        solo(lines(&call_profiles(None, None))),
        "- solo (global active) [anthropic]: usage unknown; tier unknown; \
         2 live sessions (1 delegate)",
        "plural with the delegate split the chip carries",
    );

    crate::live_sessions::register(&crate::live_sessions::LiveSession {
        is_delegate: true,
        ..crate::testutil::live_row("4242-2", "solo")
    })
    .expect("register second delegate");
    let _m2 = crate::runtime::hold_session_row_marker(&name, false, "4242-2")
        .expect("hold the second delegate's marker");
    assert_eq!(
        solo(lines(&call_profiles(None, None))),
        "- solo (global active) [anthropic]: usage unknown; tier unknown; \
         3 live sessions (2 delegates)",
        "two delegates name plural",
    );
}

/// A session that swapped counts ONCE, on the account it currently runs as —
/// the chip's own attribution rule (`current_member`, else the start profile) —
/// never once per member its visit history or markers still name.
#[test]
fn a_swapped_session_counts_once_on_its_current_account() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    let mut moved = crate::testutil::live_row("4242-0", "solo");
    moved.current_member = Some("vendor".to_string());
    moved.visited_members = vec!["solo".to_string(), "vendor".to_string()];
    crate::live_sessions::register(&moved).expect("register moved");
    // The marker lives under the CURRENT member, where `marker_is_held` probes.
    let _marker = crate::runtime::hold_session_row_marker(
        &crate::profile::ProfileName::from("vendor"),
        false,
        "4242-0",
    )
    .expect("hold the moved session's marker");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown".to_string(),
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; 1 live session; no api key"
                .to_string(),
        ],
        "the account swapped off counts nothing; the account it runs on now \
         counts it once, in the clause slot ahead of the account-state marker \
         run",
    );
}

/// A no-windows account WITHOUT a balance — a counter, a generic endpoint's
/// scalar figure that is no wallet — keeps the `no 5h/7d limits` denial:
/// clauth knows the provider publishes no
/// windows, and a counter is exactly the figure a reader needs telling not to
/// wait out. The split rides the payload's `has_wallet`, decided by the same
/// `is_balance_row` + `parse_balance` pair every wallet surface uses — never a
/// match on the rendered figure.
#[test]
fn a_counter_without_a_wallet_keeps_the_no_limits_denial() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "cnt".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save generic counter profile");
    save_app_state(&AppState {
        active_profile: Some("cnt".into()),
        profiles: vec!["cnt".into()],
        ..Default::default()
    })
    .expect("save state");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("cnt"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(
        &cache,
        r#"{"is_available":true,"rows":[{"label":"credits","value":"42 units","kind":"body"}],"bars":[],"best_effort":true}"#,
    )
    .expect("provider cache");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- cnt (global active) [generic, 127.0.0.1:4000, local endpoint]: \
              no 5h/7d limits; credits: 42 units"
                .to_string()
        ],
        "no wallet in the stats, so the denial rides the counter",
    );
}

/// The denial never rides an api balance: a
/// DeepSeek wallet row renders the figure alone, the denial `windows_prose`
/// drops at unit level is dropped on the row the production cache reader
/// built.
#[test]
fn a_wallet_row_denies_nothing() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "ds".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save ds");
    save_app_state(&AppState {
        active_profile: Some("ds".into()),
        profiles: vec!["ds".into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache("ds", crate::testutil::DEEPSEEK_CACHE_BYTES);

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- ds (global active) [DeepSeek, api.deepseek.com]: api balance: 31.45 CNY".to_string()
        ],
        "the wallet figure renders with no denial before it",
    );
}

/// The headline and the denial pick ONE wallet set: a spent (`total: 0.00
/// USD`) wallet listed after a counter still wins the headline, so the
/// `has_wallet` that drops the denial never leaves a bare counter standing as
/// a window a reader could wait out.
#[test]
fn a_spent_wallet_after_a_counter_keeps_the_wallet_figure() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "cnt".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save generic counter profile");
    save_app_state(&AppState {
        active_profile: Some("cnt".into()),
        profiles: vec!["cnt".into()],
        ..Default::default()
    })
    .expect("save state");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("cnt"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(
        &cache,
        r#"{"is_available":true,"rows":[{"label":"used","value":"5.00 USD","kind":"body"},{"label":"total","value":"0.00 USD","kind":"body"}],"bars":[],"best_effort":true}"#,
    )
    .expect("provider cache");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- cnt (global active) [generic, 127.0.0.1:4000, local endpoint]: \
             total: 0.00 USD"
                .to_string()
        ],
        "the wallet is the figure, so the dropped denial fronts a wallet",
    );
}

/// A name matching nothing fails loudly. Dropping it silently would answer with
/// a roster that reads exactly like "that profile no longer exists", and the
/// model would act on the wrong one of those two readings.
#[test]
fn an_unresolvable_name_is_refused_and_named() {
    let _home = HomeSandbox::new();
    seed_two_profiles();

    let result = call_profiles(Some(vec!["solo", "ghost"]), None);
    assert_eq!(result.is_error, Some(true));
    let text = first_text(&result);
    assert!(
        text.starts_with("error: "),
        "a refusal reads as one: {text}"
    );
    assert!(text.contains("ghost"), "the reason names the bad input");
    assert!(!text.contains("solo"), "and only the bad input: {text}");
    assert!(text.contains("names"), "and the fix: {text}");
}

/// A scope that is neither `all` nor `session` is refused by name: a typo must
/// not silently answer the wrong question, which for two scopes is half of
/// them.
#[test]
fn an_unrecognised_scope_is_refused_by_name() {
    let _home = HomeSandbox::new();
    let result = call_profiles(None, Some("sessions"));
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: unrecognized scope \"sessions\": accepted \"all\" and \"session\""
    );
}

/// A caller-spelled scope is echoed flat in that refusal: an embedded newline
/// cannot forge a second line.
#[test]
fn an_unrecognised_scope_value_is_echoed_flat() {
    let _home = HomeSandbox::new();
    let result = call_profiles(None, Some("sessions\nforged"));
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: unrecognized scope \"sessions forged\": accepted \"all\" and \"session\""
    );
}

/// The trim itself. `live_sessions` and `throughput` are absent unless they
/// say something, and the endpoint prints as a host. Emitted unconditionally
/// these were 39% of a 27-profile response, nearly all of them carrying
/// nothing and rows with no warning at all.
#[test]
fn quiet_fields_are_absent_and_the_endpoint_prints_as_a_host() {
    let _home = HomeSandbox::new();
    seed_two_profiles();

    let text = first_text(&call_profiles(None, None));
    let mut rows = text.lines();

    let solo = rows.next().expect("solo line");
    assert!(
        solo.starts_with("- solo (global active) [anthropic]"),
        "{solo}"
    );
    assert!(
        !solo.contains("live session"),
        "no live session, so no live-session clause appears",
    );
    assert!(
        !solo.contains("throughput"),
        "no degraded model, so the field must not appear",
    );
    assert!(
        !solo.contains("https://"),
        "the endpoint must print as a host, never in full",
    );

    let vendor = rows.next().expect("vendor line");
    // Host only: every profile of one provider repeats the same path, and the
    // cost model only ever asks whether the host is loopback or LAN.
    assert!(
        vendor.contains("[DeepSeek, api.deepseek.com]"),
        "the bracket carries the host: {vendor}",
    );

    // The fields a picker always needs stay spelled, `unknown` included, so
    // their absence never has to be guessed at.
    assert!(
        solo.contains("usage unknown") && solo.contains("tier unknown"),
        "a null window and a null tier read as unknown, never drop out: {solo}",
    );
    assert!(
        solo.contains("(global active)"),
        "the active marker is present"
    );
}

/// Three profiles spanning the auth states: an OAuth account, a keyed
/// third-party, and a keyless third-party. The keyless one is the state the
/// roster's `keyless` flag must separate from "balance not fetched yet".
fn seed_auth_states() {
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    save_profile(&Profile::new(
        "keyed".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-keyed-123".to_string()),
    ))
    .expect("save keyed");
    save_profile(&Profile::new(
        "keyless".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    ))
    .expect("save keyless");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "keyed".into(), "keyless".into()],
        ..Default::default()
    })
    .expect("save state");
}

/// `keyless` is the only-when-news signal a picker needs before a `delegate`:
/// true on a profile whose inference needs a key it does not carry
/// (`Profile::is_keyless`), absent (never `false`) on a keyed third-party and
/// on an OAuth profile.
#[test]
fn keyless_flag_names_only_the_keyless_third_party_profile() {
    let _home = HomeSandbox::new();
    seed_auth_states();

    let text = first_text(&call_profiles(None, None));
    assert!(
        !text.lines().next().unwrap().contains("no api key"),
        "an OAuth profile never carries the keyless clause",
    );
    assert!(
        !text.contains("keyed [DeepSeek, api.deepseek.com]: usage unknown; no"),
        "a keyed third-party profile must not carry the keyless clause",
    );
    assert!(
        text.contains("- keyless [DeepSeek, api.deepseek.com]: usage unknown; no api key"),
        "the keyless profile names its missing api key in words: {text}",
    );
}

/// The prose names the keyless profile in words and leaves the keyed and OAuth
/// lines exactly as they rendered before the field existed.
#[test]
fn prose_names_the_keyless_profile_and_leaves_the_others_unchanged() {
    let _home = HomeSandbox::new();
    seed_auth_states();

    let lines = lines(&call_profiles(None, None));

    assert_eq!(
        lines,
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown".to_string(),
            "- keyed [DeepSeek, api.deepseek.com]: usage unknown".to_string(),
            "- keyless [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
        ],
        "three lines: the OAuth and keyed lines render as before, the keyless          one names its missing api key in words",
    );
}

/// Four accounts, one per state the picker has to see before it spends: a
/// plain OAuth control, an operator-disabled one, a quarantined one
/// (`AppState::auth_broken`), and one whose subscription was canceled.
fn seed_flag_states() {
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    let mut off = Profile::new("off".to_string(), None, None);
    off.disabled = true;
    save_profile(&off).expect("save off");
    save_profile(&Profile::new("dead".to_string(), None, None)).expect("save dead");
    save_profile(&Profile::new("gone".to_string(), None, None)).expect("save gone");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "off".into(), "dead".into(), "gone".into()],
        auth_broken: vec!["dead".into()],
        ..Default::default()
    })
    .expect("save state");
    // The org drops to `claude_free` when a subscription is canceled, so the
    // cached `/profile` plan is where cancellation is readable at all.
    write_profile_cache(
        &crate::profile::ProfileName::from("gone"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            plan: Some(PlanInfo {
                tier: PlanTier::Free,
                plan_display_name: None,
                subscription_status: Some("canceled".to_string()),
                codex_plan: None,
                email: None,
            }),
            ..Default::default()
        },
    );
}

/// The three account-state markers render adjacent, so a reader meets one
/// group, and `canceled` follows them as the informational marker it is —
/// clauth has no cancel gate. Two of the three refuse a delegate outright;
/// `login expired` refuses only where the expired login is what the account
/// authenticates with (`preflight_target`). Each is absent
/// (never `false`) on an account it does not describe, the rule `keyless`
/// already ships, and a row in none of the states is byte-unchanged.
#[test]
fn roster_flags_name_each_state_and_leave_a_clean_row_unchanged() {
    let _home = HomeSandbox::new();
    seed_flag_states();

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown".to_string(),
            "- off [anthropic]: usage unknown; tier unknown; disabled".to_string(),
            "- dead [anthropic]: usage unknown; tier unknown; login expired".to_string(),
            "- gone [anthropic, Free]: usage unknown; subscription canceled".to_string(),
        ],
        "one marker per row, and the unaffected row renders exactly as before",
    );
}

/// An organization's refusal rides the roster row as `org refused`, off the
/// account's cached plan, named apart from a canceled plan. The control: the
/// canceled account beside it keeps `subscription canceled`.
#[test]
fn the_roster_names_an_organizations_refusal_apart_from_a_canceled_plan() {
    let _home = HomeSandbox::new();
    seed_flag_states();
    save_profile(&Profile::new("held".to_string(), None, None)).expect("save held");
    let mut state = crate::profile::load_app_state().expect("load state");
    state.profiles.push("held".into());
    save_app_state(&state).expect("save state");
    write_profile_cache(
        &crate::profile::ProfileName::from("held"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            plan: Some(PlanInfo {
                tier: PlanTier::Free,
                plan_display_name: None,
                subscription_status: Some(crate::usage::ORG_REFUSED_STATUS.to_string()),
                codex_plan: None,
                email: None,
            }),
            ..Default::default()
        },
    );
    let prose = lines(&call_profiles(None, None));
    assert!(
        prose.contains(&"- held [anthropic, Free]: usage unknown; org refused".to_string()),
        "{prose:?}"
    );
    assert!(
        prose.contains(
            &"- gone [anthropic, Free]: usage unknown; subscription canceled".to_string()
        ),
        "control: {prose:?}"
    );
}

/// An OAuth account retyped to an api key of its own keeps the
/// `usage_cache.json` its OAuth life wrote, and no leg rewrites it: a canceled
/// plan left there is a fossil, so its roster row reads as it did before the
/// file existed.
#[test]
fn the_roster_drops_a_retyped_accounts_fossil_canceled_marker() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "moved".to_string(),
        Some("https://llm.example.test".to_string()),
        Some("sk-moved".to_string()),
    ))
    .expect("save moved");
    save_app_state(&AppState {
        active_profile: Some("moved".into()),
        profiles: vec!["moved".into()],
        ..Default::default()
    })
    .expect("save state");
    let before = lines(&call_profiles(None, None));

    write_profile_cache(
        &crate::profile::ProfileName::from("moved"),
        USAGE_CACHE_FILE,
        &UsageInfo {
            plan: Some(PlanInfo {
                tier: PlanTier::Free,
                plan_display_name: None,
                subscription_status: Some("canceled".to_string()),
                codex_plan: None,
                email: None,
            }),
            ..Default::default()
        },
    );

    assert_eq!(
        lines(&call_profiles(None, None)),
        before,
        "a canceled plan no leg feeds any more must not mark the retyped row"
    );
}

/// The marker group is contiguous: a profile in all four states spells them
/// in one run, ahead of the informational `canceled`, rather than scattering
/// them through the line.
#[test]
fn the_four_state_markers_render_as_one_group() {
    let line = render::profiles_prose(&serde_json::json!({
        "profiles": [{
            "name": "wreck",
            "active": false,
            "provider": "DeepSeek",
            "tier": null,
            "host": "api.deepseek.com",
            "windows": {"kind": "third_party"},
            "live_sessions": 1,
            "disabled": true,
            "auth_broken": true,
            "keyless": true,
            "key_rejected": true,
            "canceled": true,
        }]
    }));
    assert_eq!(
        line,
        "- wreck [DeepSeek, api.deepseek.com]: usage unknown; 1 live session; disabled; login expired; no api key; key rejected; subscription canceled",
    );
}

/// `credit cap spent` follows `subscription canceled`: it refuses a delegate
/// only by model, so it sits outside the four-marker refusal group.
#[test]
fn the_credit_cap_marker_follows_the_canceled_marker() {
    let line = render::profiles_prose(&serde_json::json!({
        "profiles": [{
            "name": "wreck",
            "active": false,
            "provider": "anthropic",
            "tier": null,
            "windows": {"kind": "oauth"},
            "disabled": true,
            "canceled": true,
            "credit_capped": true,
        }]
    }));
    assert_eq!(
        line,
        "- wreck [anthropic]: usage unknown; tier unknown; disabled; subscription canceled; credit cap spent",
    );
}

/// The roster names a spent usage-credit cap off the account's cached
/// reading, and only where the cap reads spent: a billing-off account
/// carrying a stale limit at 100% is no cap. The flag shows whenever the cap
/// reads spent, gate on or off — the gate governs only the roster RANK.
#[test]
fn the_roster_names_a_spent_credit_cap() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new("capped".to_string(), None, None)).expect("save capped");
    save_profile(&Profile::new("stale".to_string(), None, None)).expect("save stale");
    let mut gated_off = Profile::new("gated_off".to_string(), None, None);
    gated_off.check_credit_cap = false;
    save_profile(&gated_off).expect("save gated off");
    save_app_state(&AppState {
        profiles: vec!["capped".into(), "gated_off".into(), "stale".into()],
        ..Default::default()
    })
    .expect("save state");
    let spend = |enabled: bool| UsageInfo {
        spend: Some(crate::usage::SpendInfo {
            enabled,
            used: Some(50.0),
            limit: Some(50.0),
            percent: Some(100.0),
            currency: Some("USD".to_owned()),
        }),
        ..Default::default()
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("capped"),
        USAGE_CACHE_FILE,
        &spend(true),
    );
    write_profile_cache(
        &crate::profile::ProfileName::from("gated_off"),
        USAGE_CACHE_FILE,
        &spend(true),
    );
    write_profile_cache(
        &crate::profile::ProfileName::from("stale"),
        USAGE_CACHE_FILE,
        &spend(false),
    );

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- capped [anthropic]: usage unknown; tier unknown; credit cap spent".to_string(),
            "- gated_off [anthropic]: usage unknown; tier unknown; credit cap spent".to_string(),
            "- stale [anthropic]: usage unknown; tier unknown".to_string(),
        ],
    );
}

// ── scope: "session" (the folded-in former `which` tool) ─────────────────────

/// Seed one account in the canceled-after-login shape: its stored token still
/// claims `pro` (written once at login, never refreshed) while its cached
/// `/profile` plan has moved to `Free`.
fn seed_canceled_account() {
    let mut profile = Profile::new("kerry".to_string(), None, None);
    profile.credentials = Some(ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at-kerry".to_string(),
            refresh_token: Some("rt-kerry".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: Some("pro".to_string()),
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    save_profile(&profile).expect("save profile");
    save_app_state(&AppState {
        active_profile: Some("kerry".into()),
        profiles: vec!["kerry".into()],
        ..Default::default()
    })
    .expect("save state");

    let usage = UsageInfo {
        plan: Some(PlanInfo {
            tier: PlanTier::Free,
            plan_display_name: None,
            subscription_status: Some("canceled".to_string()),
            codex_plan: None,
            email: None,
        }),
        ..Default::default()
    };
    write_profile_cache(
        &crate::profile::ProfileName::from("kerry"),
        USAGE_CACHE_FILE,
        &usage,
    );
}

/// The session row resolves through the same tiers `which` used and reports
/// `source`, on a row rendered by the roster's own `profile_line` — which is
/// what makes the tier read the cached plan, not the login claim
/// (`profile_json::tier_label`, the same helper `clauth which --json` and
/// `status.json` call). A canceled account reports the org's post-cancellation
/// tier, never the one its stored token still claims.
#[test]
fn session_scope_resolves_the_tier_through_the_which_tiers() {
    let home = HomeSandbox::new();
    seed_canceled_account();
    // Resolve by runtime dir rather than by loaded credentials: the `session_dir`
    // tier attributes the session from the path alone, so the fixture does not
    // depend on whatever `~/.claude` holds. The `<pid>-<seq>` shape is load
    // bearing — `is_session_id` rejects anything else and the session would fall
    // through unresolved.
    let runtime = home.home().join(".clauth/profiles/kerry/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let _dir = ConfigDirSandbox::new(&home, &runtime);

    let result = call_profiles(None, Some("session"));
    let text = first_text(&result);
    let row = text.lines().next().expect("the session row");
    assert!(
        row.starts_with("- kerry (global active) [anthropic, Free]"),
        "one row, resolved to the seeded account with the CACHED tier: {row}",
    );
    assert!(
        row.contains("source `session_dir`"),
        "the row names how it resolved: {row}",
    );
    // The live-usage fold names the CONFIGURED active profile. Here that is the
    // same account the row resolved to, so its clause would restate the row's
    // own headroom word for word and is dropped — the row's `(global active)` marker
    // already says the two are one account.
    assert!(
        !text.contains("active profile `kerry`"),
        "one account must not spell its headroom twice on one line: {text}",
    );
    assert!(
        row.contains("(global active)"),
        "and what the dropped clause said is still on the row: {row}",
    );
}

/// A GENERIC api-key endpoint — no typed integration, so `provider` is `None`
/// and `provider_label` renders it `generic` — is still an api-key account:
/// the same scheduler leg caches its usage, it has no Anthropic pool, and it has
/// no Anthropic plan tier. A roster keyed on the display label or on
/// `is_third_party` tells the picker both of those are unknown while holding the
/// figures on disk.
#[test]
fn a_generic_api_key_row_reports_its_own_figures_and_claims_no_anthropic_plan() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "litellm".to_string(),
        Some("http://127.0.0.1:4000".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save generic api-key profile");
    save_app_state(&AppState {
        active_profile: Some("litellm".into()),
        profiles: vec!["litellm".into()],
        ..Default::default()
    })
    .expect("save state");
    let cache = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("litellm"),
        THIRD_PARTY_CACHE_FILE,
    )
    .unwrap();
    std::fs::write(&cache, crate::testutil::THIRD_PARTY_CACHE_BYTES).expect("provider cache");

    let row = lines(&call_profiles(None, None)).remove(0);
    assert_eq!(
        row,
        "- litellm (global active) [generic, 127.0.0.1:4000, local endpoint]: \
         total: 31.45 CNY",
        "the account's own cached figures, no claim about a plan it cannot have, and the \
         locality marker its loopback base url earns — pinned here on a row the production \
         path built from a saved profile, rather than on a hand-written one. The figure \
         rides no denial: a parseable balance row is a wallet (`is_balance_row` + \
         `parse_balance`, the pair every wallet surface uses), and the denial never \
         rides an api balance",
    );
}

/// A real z.ai quota response, captured 2026-08-25 from the operator's `glm`
/// profile's `third_party_cache.json`. Parsed and re-written through the
/// production paths only — the fixture is real bytes so the reader's
/// assumptions are pinned by the wire shape, never hand-built.
///
/// The bars carry `resets_at` stamps, and they gate this path (#74 T2): the
/// third-party rendering chain (`windows_payload` -> `third_party_headline`
/// -> the third-party arm of `windows_prose`) drops a bar whose reset has
/// passed, so the asserted substrings are a pure function of the stats ONLY
/// because the fixture is re-anchored before the write
/// (`reanchored_bars_cache_bytes` stamps each bar at now + its own window
/// length). A future edit to the re-anchor that let real time lapse a
/// captured bar would drop the `label pct%` pair here — the contains asserts
/// fail on exactly that. The precomputed `stale` flag is the only other
/// time-derived input, and it merely appends the suffix the contains form
/// already tolerates. The countdown clause lives in `windows_prose`'s OAUTH
/// arm only and is unreachable from a third-party row. The asserts stay
/// contains-based on the plan label and each `label pct%` pair as
/// belt-and-braces against any suffix the row gains later (a freshness
/// clause, a tier), never against a countdown.
const CAPTURED_GLM_CACHE: &str = r#"{"is_available":true,"rows":[{"label":"30d","value":"","kind":"heading"},{"label":"search-prime","value":"1","kind":"body"},{"label":"web-reader","value":"0","kind":"body"},{"label":"zread","value":"0","kind":"body"},{"label":"7d tokens","value":"","kind":"heading"},{"label":"GLM-5.3","value":"291.5M","kind":"body"},{"label":"GLM-5.2","value":"0","kind":"body"},{"label":"GLM-4.7","value":"174.4k","kind":"body"},{"label":"total","value":"291.3M  (2.8k calls)","kind":"faint"}],"bars":[{"label":"5h","pct":0.0},{"label":"7d","pct":97.0,"resets_at":"2026-08-28T19:31:30+00:00"},{"label":"30d","pct":1.0,"resets_at":"2026-09-19T19:31:30+00:00","used":1.0,"total":1000.0}],"plan":"pro","best_effort":false}"#;

/// The bars arm of `windows_payload` on the ROSTER's real cache reader: a z.ai
/// profile whose `third_party_cache.json` carries bars renders the headline
/// those bars build — the shape the owner's example (`pro: 5h …, 7d …, 30d …`)
/// is read in — and the `no 5h/7d limits` denial stays dropped. `windows_prose`
/// is shared, so the unit level and the `monitor` quota path already pin the
/// arm; this pins that the row a model receives goes `save_profile` ->
/// `profile_row` -> the cache reader -> `third_party_headline` with no denial
/// spliced in front of the figure.
#[test]
fn a_bars_carrying_z_ai_row_renders_the_headline_alone() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "glm".to_string(),
        Some("https://api.z.ai".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save glm");
    save_app_state(&AppState {
        active_profile: Some("glm".into()),
        profiles: vec!["glm".into()],
        ..Default::default()
    })
    .expect("save state");

    let parsed: crate::providers::ThirdPartyStats = serde_json::from_slice(
        &crate::testutil::reanchored_bars_cache_bytes(CAPTURED_GLM_CACHE),
    )
    .expect("the captured z.ai cache parses");
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("glm"),
        crate::profile_cache::THIRD_PARTY_CACHE_FILE,
        &parsed,
    );

    let row = lines(&call_profiles(None, None)).remove(0);
    assert!(
        row.starts_with("- glm (global active) [Z.ai, api.z.ai]: "),
        "the row is the z.ai roster row: {row}",
    );
    assert!(
        row.contains("pro: 5h 0%, 7d 97%, 30d 1%"),
        "the headline renders the plan label and each bar pair from the real \
         cache reader: {row}",
    );
    assert!(
        !row.contains("no 5h/7d limits"),
        "a bars-publishing provider HAS the limits, so the denial must not \
         ride its figure: {row}",
    );
}

/// The two-wallet ruling (owner 2026-08-28) on the roster's RENDERED figure: a
/// profile whose cache carries the empty USD wallet first must report the
/// funded wallet's figure on the row a model reads — the empty wallet's `0.00
/// USD` is what once read a live account as dead. Driven from the captured
/// cache bytes through the production cache writer and the real `profiles`
/// reply.
#[test]
fn a_two_wallet_profile_renders_its_funded_wallet_figure() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "tw".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save tw");
    save_app_state(&AppState {
        active_profile: Some("tw".into()),
        profiles: vec!["tw".into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache(
        "tw",
        crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE,
    );

    let row = lines(&call_profiles(None, None)).remove(0);
    assert!(
        row.contains("api balance: 498.18 CNY"),
        "the funded wallet is the rendered figure: {row}",
    );
    assert!(
        !row.contains("0.00 USD"),
        "the empty wallet must not render: {row}",
    );
}

/// The wallet-burn rate on the row a model reads: the same two-wallet cache as
/// the funded-figure ruling, plus the balance series its own fetch leg would
/// have recorded, renders the rate beside the funded figure through the shared
/// windows prose — the one carrier every headroom surface reads.
#[test]
fn a_wallet_series_renders_its_burn_rate_on_the_roster_row() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "tw".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save tw");
    save_app_state(&AppState {
        active_profile: Some("tw".into()),
        profiles: vec!["tw".into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache(
        "tw",
        crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE,
    );
    // A day of linear drain to the captured figure: 606.18 → 498.18 CNY over
    // ~12h, the funded wallet's own series.
    let name = crate::profile::ProfileName::from("tw");
    let now = crate::usage::now_ms();
    for (hours_ago, amount) in [(12u64, 606.18f64), (6, 552.18), (1, 498.18)] {
        crate::profile::append_wallet_readings_at(
            &name,
            &crate::providers::ThirdPartyStats {
                is_available: true,
                rows: vec![crate::providers::StatRow {
                    label: "api balance".to_string(),
                    value: format!("{amount:.2} CNY"),
                    kind: crate::providers::StatRowKind::Body,
                    raw: None,
                }],
                bars: vec![],
                plan: None,
                endpoint: None,
                best_effort: false,
            },
            now - hours_ago * 3_600_000,
        );
    }

    let row = lines(&call_profiles(None, None)).remove(0);
    assert!(
        row.contains("api balance: 498.18 CNY · ~"),
        "the rate rides the funded figure: {row}",
    );
    assert!(
        row.contains("CNY/day"),
        "the rate is named in the wallet's own currency: {row}",
    );
    assert!(
        !row.contains("USD/day"),
        "the unfunded USD wallet's series stays off the row: {row}",
    );
}

/// The runway reaches the roster row through the payload: `windows_payload`
/// carries the funded wallet's numeric balance beside its burn, so the prose
/// divides two numbers and never parses its own rendered figure. The burn is
/// recency-weighted, so the row's exact runway is the prose test's job; this
/// one pins that the clause reaches the row at all.
#[test]
fn a_wallet_series_renders_its_runway_on_the_roster_row() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "tw".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save tw");
    save_app_state(&AppState {
        active_profile: Some("tw".into()),
        profiles: vec!["tw".into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache(
        "tw",
        crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE,
    );
    let name = crate::profile::ProfileName::from("tw");
    let now = crate::usage::now_ms();
    for (hours_ago, amount) in [(12u64, 606.18f64), (6, 552.18), (1, 498.18)] {
        crate::profile::append_wallet_readings_at(
            &name,
            &crate::providers::ThirdPartyStats {
                is_available: true,
                rows: vec![crate::providers::StatRow {
                    label: "api balance".to_string(),
                    value: format!("{amount:.2} CNY"),
                    kind: crate::providers::StatRowKind::Body,
                    raw: None,
                }],
                bars: vec![],
                plan: None,
                endpoint: None,
                best_effort: false,
            },
            now - hours_ago * 3_600_000,
        );
    }

    let row = lines(&call_profiles(None, None)).remove(0);
    let runway = row
        .split_once("CNY/day (~")
        .and_then(|(_, rest)| rest.split_once(" left)"))
        .map(|(n, _)| n.to_string());
    assert!(
        runway
            .as_deref()
            .is_some_and(|n| n.ends_with(" day") || n.ends_with(" days") || n.ends_with(" h")),
        "the funded wallet's runway rides its burn: {row}",
    );
    // The series burns ~393 CNY/day, so 498.18 CNY lasts 1.27 days; the
    // count stays 1 for any burn between ~333 and ~498 CNY/day, so the
    // recency weighting's drift between the fixture's stamps and the call
    // cannot move it, while a wrong unit does.
    assert!(
        row.ends_with(" CNY/day (~1 day left)"),
        "the funded wallet's runway in whole days: {row}",
    );
}

/// The numeric balance the prose divides rides the payload, and it is the
/// FUNDED wallet's amount in the burn's currency — the two-wallet cache lists
/// an empty USD row first, so a balance taken off the first row would name a
/// different wallet than the burn.
#[test]
fn the_runway_payload_carries_the_funded_wallets_balance() {
    let stats: crate::providers::ThirdPartyStats =
        serde_json::from_str(crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE)
            .expect("captured cache parses");
    let now = crate::usage::now_ms();
    let history = [
        (now - 2 * 3_600_000, 600.18),
        (now - 3_600_000, 550.18),
        (now - 30 * 60_000, 520.18),
    ]
    .into_iter()
    .map(|(ts, amount)| crate::usage::WalletSample {
        ts,
        label: "api balance".to_string(),
        amount,
        currency: "CNY".to_string(),
    })
    .collect::<Vec<_>>();
    let rate = crate::usage::funded_wallet_rate(&history, &stats.rows)
        .expect("the funded CNY wallet carries a rate");
    assert_eq!(rate.currency, "CNY");
    let payload = windows_payload(&ProfileWindows::ThirdParty {
        stats: Some(stats),
        age_secs: None,
        chain_age_secs: None,
        provider: None,
        wallet_rate: Some(rate),
    });
    assert_eq!(payload["wallet_balance"].as_f64(), Some(498.18));
    assert_eq!(payload["wallet_burn_currency"], "CNY");
}

/// The receipt's `target` clause reads the payload `windows_payload` builds:
/// `live_usage_json` folds `wallet_balance` and the burn in through
/// `dated_windows_payload`, so a delegate reply names the target wallet's
/// runway without a second render path. 498.18 CNY at 160.7/day lasts 3.10
/// days -> three whole days.
#[test]
fn the_runway_reaches_the_delegate_receipt_through_live_usage_json() {
    let stats: crate::providers::ThirdPartyStats =
        serde_json::from_str(crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE)
            .expect("captured cache parses");
    let rate = crate::usage::WalletRate {
        label: "api balance".to_string(),
        currency: "CNY".to_string(),
        amount: 498.18,
        per_day: 160.7,
    };
    let lu = live_usage_json(
        Some("vendor"),
        Some(&ProfileWindows::ThirdParty {
            stats: Some(stats),
            age_secs: None,
            chain_age_secs: None,
            provider: None,
            wallet_rate: Some(rate),
        }),
    );
    let prose = render::live_usage_prose(&lu, "target");
    assert!(
        prose.ends_with("(~3 days left)"),
        "the receipt's target clause names the target wallet's runway: {prose}",
    );
}

/// The live-usage clause shows the 5h and 7d figures alone, so it dates them
/// by their own read: a status line reading 10 minutes ago, not the poll 40
/// minutes ago that last read the per-model cap and extra usage, which the
/// full headroom payload still dates. The payload and the prose take one
/// spelled instant, so neither age moves with the wall clock.
#[test]
fn the_live_usage_clause_dates_its_5h_and_7d_by_their_own_read() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["tap"]);
    let now = crate::usage::now_ms();
    let reset = "2100-01-01T00:00:00+00:00";
    let usage: UsageInfo = serde_json::from_value(serde_json::json!({
        "five_hour": {"utilization": 20.0, "resets_at": reset},
        "seven_day": {"utilization": 41.0, "resets_at": reset},
        "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": reset}],
        "extra_usage": {"is_enabled": true, "utilization": 6.0},
        "fetched_at": now - 40 * 60_000,
        "five_hour_read_at": now - 10 * 60_000,
        "seven_day_read_at": now - 10 * 60_000,
    }))
    .unwrap();
    let name = ProfileName::from("tap");
    write_profile_cache(&name, USAGE_CACHE_FILE, &usage);
    let windows = crate::profile_json::profile_windows_for_at(&name, now);

    let lu = live_usage_json(Some("tap"), Some(&windows));
    assert_eq!(lu["fetched_secs_ago"].as_u64(), Some(600));
    assert_eq!(
        render::live_usage_prose(&lu, "target"),
        "target `tap`: 5h 20% used, 7d 41% used (cached 10m ago)"
    );
    let poll = quota_payload_at(&name, now);
    assert_eq!(poll["fetched_secs_ago"].as_u64(), Some(2400));
}

/// A polled body whose 5h and 7d a status line reading dated after the poll
/// publishes per-row `read_at`, and the quota prose groups the figures by each
/// window's own read. The payload and the prose take one spelled instant, so
/// no age either asserts moves with the wall clock.
#[test]
fn the_quota_prose_groups_a_mixed_age_body_by_each_figures_own_read() {
    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["mix"]);
    let now = crate::usage::now_ms();
    let now_secs = i64::try_from(now / 1000).unwrap();
    let usage: UsageInfo = serde_json::from_value(serde_json::json!({
        "five_hour": {"utilization": 20.0, "resets_at": null},
        "seven_day": {"utilization": 41.0, "resets_at": null},
        "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": null}],
        "fetched_at": now - 40 * 60_000,
        "five_hour_read_at": now - 10 * 60_000,
        "seven_day_read_at": now - 10 * 60_000,
    }))
    .unwrap();
    write_profile_cache(&ProfileName::from("mix"), USAGE_CACHE_FILE, &usage);
    let quota = quota_payload_at(&ProfileName::from("mix"), now);
    assert!(
        quota["windows"][0]["read_at"].as_str().is_some(),
        "fixture control: the published row carries its read: {quota}"
    );
    let prose = render::running_status_prose_at(
        &serde_json::json!({
            "job_id": "d-1",
            "status": "running",
            "quota": quota,
        }),
        now_secs,
    );
    assert!(
        prose.ends_with(
            "; quota: 5h 20% used, 7d 41% used (cached 10m ago); \
             7d Opus 12% used (cached 40m ago)"
        ),
        "{prose}"
    );

    // A pair read 10m ago with a fetch-only figure at the 40m poll is ONE row
    // group; the group's own read dates it, never the body's stalest figure.
    let one: UsageInfo = serde_json::from_value(serde_json::json!({
        "five_hour": {"utilization": 20.0, "resets_at": null},
        "seven_day": {"utilization": 41.0, "resets_at": null},
        "extra_usage": {"is_enabled": true, "monthly_limit": 50.0, "used_credits": 3.0},
        "fetched_at": now - 40 * 60_000,
        "five_hour_read_at": now - 10 * 60_000,
        "seven_day_read_at": now - 10 * 60_000,
    }))
    .unwrap();
    crate::testutil::register_names(&["mixone"]);
    write_profile_cache(&ProfileName::from("mixone"), USAGE_CACHE_FILE, &one);
    let quota = quota_payload_at(&ProfileName::from("mixone"), now);
    let prose = render::running_status_prose_at(
        &serde_json::json!({
            "job_id": "d-2",
            "status": "running",
            "quota": quota,
        }),
        now_secs,
    );
    assert!(
        prose.ends_with("; quota: 5h 20% used, 7d 41% used (cached 10m ago)"),
        "{prose}"
    );
}

/// The quota prose groups by each published row's own read even when the
/// payload carries no whole-body age — an older clauth's cache body (no
/// `fetched_at`) that a status line reading dated afterwards. The payload and
/// the prose take one spelled instant, so no age either asserts moves with the
/// wall clock. The roster's row prints no age, so it stays the bare line byte
/// for byte: the CALLER, never the payload, decides whether figures are dated.
#[test]
fn the_quota_prose_dates_an_older_bodys_rows_by_their_own_read() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new("old".to_string(), None, None)).expect("save old");
    save_app_state(&AppState {
        active_profile: Some("old".into()),
        profiles: vec!["old".into()],
        ..Default::default()
    })
    .expect("save state");
    let now = crate::usage::now_ms();
    let now_secs = i64::try_from(now / 1000).unwrap();
    let read = now - 10 * 60_000;
    let older = |five: Option<u64>, seven: Option<u64>| -> UsageInfo {
        serde_json::from_value(serde_json::json!({
            "five_hour": {"utilization": 20.0, "resets_at": null},
            "seven_day": {"utilization": 41.0, "resets_at": null},
            "weekly_scoped": [{"label": "7d Opus", "utilization": 12.0, "resets_at": null}],
            "five_hour_read_at": five,
            "seven_day_read_at": seven,
        }))
        .expect("an older cache body parses")
    };
    let prose = |quota: serde_json::Value| {
        render::running_status_prose_at(
            &serde_json::json!({
                "job_id": "d-old",
                "status": "running",
                "quota": quota,
            }),
            now_secs,
        )
    };

    // Only the 5h figure was dated: it carries its own read, the rows nothing
    // dates print bare, and the verdict rides the pair read the account is
    // judged by.
    write_profile_cache(
        &ProfileName::from("old"),
        USAGE_CACHE_FILE,
        &older(Some(read), None),
    );
    let quota = quota_payload_at(&ProfileName::from("old"), now);
    assert!(
        quota["fetched_secs_ago"].is_null(),
        "fixture: an older body dates no whole-body age: {quota}"
    );
    let text = prose(quota);
    assert!(
        text.ends_with(
            "; quota: 5h 20% used (cached 10m ago, stale); 7d 41% used, \
             7d Opus 12% used"
        ),
        "the 5h row keeps the age its status line reading gave it: {text}",
    );

    // A reading that dated both windows groups them under one clause.
    write_profile_cache(
        &ProfileName::from("old"),
        USAGE_CACHE_FILE,
        &older(Some(read), Some(read)),
    );
    let quota = quota_payload_at(&ProfileName::from("old"), now);
    assert!(
        quota["fetched_secs_ago"].is_null(),
        "fixture: an older body dates no whole-body age: {quota}"
    );
    let text = prose(quota);
    assert!(
        text.ends_with("; quota: 5h 20% used, 7d 41% used (cached 10m ago); 7d Opus 12% used"),
        "the pair the reading dated groups together: {text}",
    );

    // The roster's row prints no age today, so it keeps the bare line.
    assert_eq!(
        lines(&call_profiles(Some(vec!["old"]), None)),
        vec![
            "- old (global active) [anthropic]: 5h 20% used, 7d 41% used, \
             7d Opus 12% used; tier unknown"
        ],
        "the roster's bare line stays byte for byte",
    );
}

/// One-wallet control for the ruling: a profile whose cache carries a single
/// funded wallet renders exactly as it did before the rule — same figure,
/// same row shape.
#[test]
fn a_single_wallet_profile_renders_unchanged() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "one".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save one");
    save_app_state(&AppState {
        active_profile: Some("one".into()),
        profiles: vec!["one".into()],
        ..Default::default()
    })
    .expect("save state");
    crate::testutil::write_captured_third_party_cache(
        "one",
        crate::testutil::CAPTURED_ONE_WALLET_DS_CACHE,
    );

    let row = lines(&call_profiles(None, None)).remove(0);
    assert!(
        row.contains("api balance: 3640.55 CNY"),
        "the single wallet is the rendered figure, as before: {row}",
    );
    assert!(
        row.starts_with("- one (global active) [DeepSeek, api.deepseek.com]: "),
        "the row's identity half is untouched by the ruling: {row}",
    );
}

/// The same refusal on the PRODUCTION path: a `base_url` carrying credentials
/// reaches the roster through `save_profile` -> `profile_row` -> `profile_line`,
/// and the rendered row must name the real host with no userinfo riding on it.
/// The unit table pins `base_url_host` itself; this pins that the row a model
/// actually receives is built from its output.
#[test]
fn a_userinfo_base_url_puts_no_credentials_on_the_profiles_row() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new(
        "proxy".to_string(),
        Some("http://admin:hunter2@evil.tld/v1".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save userinfo-bearing profile");
    save_app_state(&AppState {
        active_profile: Some("proxy".into()),
        profiles: vec!["proxy".into()],
        ..Default::default()
    })
    .expect("save state");

    let row = lines(&call_profiles(None, None)).remove(0);
    assert!(
        row.contains("[generic, evil.tld]"),
        "the row names the host the request resolves to: {row}",
    );
    assert!(
        !row.contains("hunter2") && !row.contains("admin") && !row.contains('@'),
        "no userinfo on a model-facing row: {row}",
    );
}

/// The roster's `host` reads both endpoint halves. An account whose endpoint
/// exists only as an operator-authored `[env] ANTHROPIC_BASE_URL` has no
/// managed `base_url`, and a row reading the managed field alone renders it
/// as a plain Anthropic account with no host at all, which is the one place
/// the cost model asks whether the host is loopback or LAN.
#[test]
fn an_env_authored_endpoint_renders_its_host_in_the_roster_row() {
    let _home = HomeSandbox::new();
    let mut envhost = Profile::new("envhost".to_string(), None, None);
    envhost.env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://localhost:4000/v1".to_string(),
    );
    save_profile(&envhost).expect("save env-endpoint profile");
    save_app_state(&AppState {
        active_profile: Some("envhost".into()),
        profiles: vec!["envhost".into()],
        ..Default::default()
    })
    .expect("save state");

    let rows = lines(&call_profiles(None, None));
    assert_eq!(
        rows,
        vec![
            "- envhost (global active) [anthropic, localhost:4000, local endpoint]: \
             usage unknown; tier unknown"
                .to_string()
        ],
        "the env-authored host renders in the row, locality marker included",
    );
}

/// Finding 11: the retired `which` prose mapped a null tier to `unknown`
/// unconditionally, while `profile_line` guards the same null on the headroom
/// payload's kind (`third_party`) — a third-party account has no plan tier to
/// lose, whatever its provider label says. The session row inherits that guard
/// by being rendered through `profile_line`, and this is what holds the
/// inheritance: a row built any other way says `tier unknown` about an account
/// that structurally has none.
#[test]
fn a_third_party_session_row_claims_no_unknown_it_structurally_has_none_of() {
    let home = HomeSandbox::new();
    save_profile(&Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-fixture".to_string()),
    ))
    .expect("save third-party profile");
    save_app_state(&AppState {
        active_profile: Some("vendor".into()),
        profiles: vec!["vendor".into()],
        ..Default::default()
    })
    .expect("save state");
    let runtime = home.home().join(".clauth/profiles/vendor/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let _dir = ConfigDirSandbox::new(&home, &runtime);

    let text = first_text(&call_profiles(None, Some("session")));
    let row = text.lines().next().expect("the session row");
    assert!(
        row.starts_with("- vendor (global active) [DeepSeek, api.deepseek.com]"),
        "the session resolves to the third-party account: {row}",
    );
    assert!(
        !row.contains("tier unknown"),
        "a third-party account has no plan tier, so none is missing: {row}",
    );
    assert!(
        row.contains("usage unknown") && !row.contains("no 5h/7d limits"),
        "and nothing cached about its provider's limits, which is an unknown rather \
         than a none: {row}",
    );
}

/// The session-scope reply carries the switch-effect note and, for the one
/// tier that earns it, the runtime-paths note — through the same renderers the
/// init block uses, so a client that drops the block still sees them
/// (placement rule 3: one renderer, two carriers).
#[test]
fn session_scope_reply_carries_the_session_notes() {
    let home = HomeSandbox::new();
    seed_canceled_account();
    let runtime = home.home().join(".clauth/profiles/kerry/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    // The runtime-paths note renders only when the probe finds a shared entry;
    // an empty tree reads `NothingShared` and earns none, so the fixture poses
    // one copy-mode entry.
    std::fs::write(runtime.join("CLAUDE.md"), "").expect("CLAUDE.md copy");
    let _dir = ConfigDirSandbox::new(&home, &runtime);

    let text = first_text(&call_profiles(None, Some("session")));
    assert!(
        text.contains("switch_profile & this session:"),
        "the switch-effect note rides the reply: {text}",
    );
    assert!(
        text.contains("pinned to `kerry`"),
        "the note names this session's own profile: {text}",
    );
    assert!(
        text.contains("runtime paths:"),
        "an isolated-runtime session earns the runtime-paths note: {text}",
    );
}

/// `resolve_active` returning nothing is an unresolved session — a genuine
/// unknown, not "no profiles configured" — and the reply says so instead of
/// rendering an empty roster.
#[test]
fn an_unresolved_session_reads_unknown_not_empty() {
    let home = HomeSandbox::new();
    // A config dir that is nobody's runtime and holds no matching credentials:
    // every tier misses.
    let foreign = home.home().join("foreign-config");
    std::fs::create_dir_all(&foreign).expect("foreign dir");
    let _dir = ConfigDirSandbox::new(&home, &foreign);

    let text = first_text(&call_profiles(None, Some("session")));
    let row = text.lines().next().expect("the session line");
    assert!(
        row.starts_with("session profile unknown, source unknown"),
        "an unresolved session is an unknown, never `no profiles`: {row}",
    );
}

/// The session scope's row is a slice of the same tally the roster renders, so
/// a read that failed there fails here too: the resolved row is followed by the
/// unknown line, word for word, whatever scope the reply carries.
#[test]
fn a_session_scopes_unreadable_store_marks_its_reply_partly_unknown() {
    let home = HomeSandbox::new();
    seed_canceled_account();
    let runtime = home.home().join(".clauth/profiles/kerry/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let _dir = ConfigDirSandbox::new(&home, &runtime);
    let claude = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&claude).expect("mkdir .claude");
    std::fs::write(claude.join("jobs"), b"not a directory").expect("block the job store");

    assert_eq!(
        lines(&call_profiles(None, Some("session"))),
        vec![
            "- kerry (global active) [anthropic, Free]: usage unknown; \
             subscription canceled; source `session_dir`"
                .to_string(),
            "live sessions: partly unknown (a session store could not be read)".to_string(),
            String::new(),
            "switch_profile & this session: repoints the global `~/.claude` credentials, \
             but THIS session runs in an isolated `clauth start` runtime pinned to `kerry` \
             and is unaffected. Only a later session on the global credentials adopts the \
             change."
                .to_string(),
        ],
        "the session row and the unknown line, by whole-line equality",
    );
}

/// The unknown line is unconditional: an empty roster with a failed read
/// carries it too — no row presents a count there, but nothing in the reply
/// would say the tally read only part of its input either.
#[test]
fn an_empty_roster_with_an_unreadable_store_still_carries_the_unknown_line() {
    let _home = HomeSandbox::new();
    save_app_state(&AppState {
        active_profile: None,
        profiles: Vec::new(),
        ..Default::default()
    })
    .expect("an empty roster");
    let claude = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&claude).expect("mkdir .claude");
    std::fs::write(claude.join("jobs"), b"not a directory").expect("block the job store");

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "no profiles".to_string(),
            "live sessions: partly unknown (a session store could not be read)".to_string(),
        ],
        "no profiles and a failed read: the reply carries both, by whole-line equality",
    );
}

/// The session scope collects the tally before it resolves, so a session whose
/// account resolves nowhere still learns a read failed — an unresolved session
/// is not a read that succeeded.
#[test]
fn an_unresolved_sessions_unreadable_store_still_carries_the_unknown_line() {
    let home = HomeSandbox::new();
    let foreign = home.home().join("foreign-config");
    std::fs::create_dir_all(&foreign).expect("foreign dir");
    let _dir = ConfigDirSandbox::new(&home, &foreign);
    let claude = crate::profile::claude_dir().expect("claude dir");
    std::fs::create_dir_all(&claude).expect("mkdir .claude");
    std::fs::write(claude.join("jobs"), b"not a directory").expect("block the job store");

    assert_eq!(
        lines(&call_profiles(None, Some("session"))),
        vec![
            "session profile unknown, source unknown; active profile none".to_string(),
            "live sessions: partly unknown (a session store could not be read)".to_string(),
            String::new(),
            "switch_profile & this session: repoints the global `~/.claude` credentials, \
             but THIS session uses a custom `CLAUDE_CONFIG_DIR` and reads its own \
             credentials, so it is unaffected. Only a later session on the global \
             credentials adopts the change."
                .to_string(),
        ],
        "the unresolved row and the unknown line, by whole-line equality",
    );
}

/// `names` filters the roster; the session scope IS already a one-row answer,
/// so the pair is a cross-mode mistake. Refused by name with the fix — the
/// same boundary rule as `monitor`'s job/state seam — instead of silently
/// ignoring a name the all-scope arm would have refused.
#[test]
fn session_scope_refuses_names_by_name() {
    let _home = HomeSandbox::new();
    let result = call_profiles(Some(vec!["ghost"]), Some("session"));
    assert_eq!(result.is_error, Some(true), "the combination is refused");
    assert_eq!(
        first_text(&result),
        "error: `names` cannot combine with `scope: \"session\"`: the session scope answers the \
         one account this session runs on; drop `names`",
    );
    // An empty list stays the established "same as omitted" spelling, not a
    // refusal: that is the convention `names` itself documents.
    let empty = call_profiles(Some(Vec::new()), Some("session"));
    assert_ne!(
        empty.is_error,
        Some(true),
        "an empty `names` list is omitted"
    );
}

/// A `names` filter naming a codex account is refused as what it is: a real
/// account on the harness these tools do not manage, never "not found". A
/// mixed list keeps the unknown name's own fix and adds the codex clause for
/// the codex one, so neither subset loses its lesson; the caller's casing
/// resolves the way the claude side did, and the clause names the roster's
/// spelling.
#[test]
fn a_codex_name_in_the_filter_is_refused_as_a_codex_account() {
    let _home = HomeSandbox::new();
    seed_two_profiles();
    crate::testutil::write_codex_roster(&["cx"]);

    let result = call_profiles(Some(vec!["cx", "zz"]), None);
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: profile not found: zz; omit `names` for every account; cx names a CODEX \
         account, which these tools do not manage — they are Claude Code only. Switch it \
         with `clauth switch <name>`"
    );

    let result = call_profiles(Some(vec!["cx"]), None);
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: profile not found: cx; cx names a CODEX account, which these tools do not \
         manage — they are Claude Code only. Switch it with `clauth switch <name>`"
    );

    let result = call_profiles(Some(vec!["CX", "zz"]), None);
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: profile not found: zz; omit `names` for every account; cx names a CODEX \
         account, which these tools do not manage — they are Claude Code only. Switch it \
         with `clauth switch <name>`"
    );

    let result = call_profiles(Some(vec!["CX"]), None);
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "error: profile not found: CX; cx names a CODEX account, which these tools do not \
         manage — they are Claude Code only. Switch it with `clauth switch <name>`"
    );
}

// ── model binds (shown only when the call names the account) ─────────────────

/// One plain OAuth account and one third-party account carrying `opus` and
/// `sonnet` binds — the DeepSeek aliasing the roster's generic model note
/// itself uses as its example.
fn seed_bound_profile() {
    let mut vendor = Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    vendor.models.opus = Some("deepseek-v4-pro".to_string());
    vendor.models.sonnet = Some("deepseek-v4-flash".to_string());
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    save_profile(&vendor).expect("save vendor");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "vendor".into()],
        ..Default::default()
    })
    .expect("save state");
}

/// An account's model binds print only when the call names it in `names`: the
/// unfiltered roster — the reply its own description tells a model to call
/// before every delegate — stays byte-identical, so 27 rows never carry binds
/// none of them asked about. The unfiltered expectation is the pre-change
/// code's own output: the same two lines
/// `names_filter_selects_one_profile_case_insensitively` already pins for the
/// same fixture without binds.
#[test]
fn model_binds_print_only_when_the_filter_names_the_account() {
    let _home = HomeSandbox::new();
    seed_bound_profile();

    // The byte-identity pin: the same roster that renders with binds when the
    // filter names the account must not gain a clause when it does not.
    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown",
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key",
        ],
        "the unfiltered roster carries no bind clause, byte-identical to today",
    );

    assert_eq!(
        lines(&call_profiles(Some(vec!["vendor"]), None)),
        vec![
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; models: opus -> \
             deepseek-v4-pro, sonnet -> deepseek-v4-flash; no api key"
        ],
        "the named account's own binds print on its row",
    );
}

/// The session scope names its account by construction, so its one row prints
/// the binds the way a `names` call does — it is the same `profile_line`. Its
/// live-session clause proves the scope's own liveness snapshot reaches the
/// row: an empty map would drop it.
#[test]
fn session_scope_prints_the_resolved_accounts_binds() {
    let home = HomeSandbox::new();
    let mut vendor = Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    vendor.models.opus = Some("deepseek-v4-pro".to_string());
    save_profile(&vendor).expect("save vendor");
    save_app_state(&AppState {
        active_profile: Some("vendor".into()),
        profiles: vec!["vendor".into()],
        ..Default::default()
    })
    .expect("save state");
    let runtime = home.home().join(".clauth/profiles/vendor/runtime-4242-1");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let _dir = ConfigDirSandbox::new(&home, &runtime);
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "vendor"))
        .expect("register own");
    let _m0 = crate::runtime::hold_session_row_marker(
        &crate::profile::ProfileName::from("vendor"),
        false,
        "4242-0",
    )
    .expect("hold the own session's marker");

    let row = first_text(&call_profiles(None, Some("session")))
        .lines()
        .next()
        .expect("the session row")
        .to_string();
    assert!(
        row.contains("models: opus -> deepseek-v4-pro"),
        "the session row names its account's binds: {row}"
    );
    assert!(
        row.contains("; 1 live session; models: opus -> deepseek-v4-pro"),
        "the session row carries the one live session's count beside its account's binds: {row}"
    );
}

/// A bind the stored config leaves absent prints nothing, and a bind holding
/// an empty string is not a mapping: only tiers the operator actually bound
/// appear, never an empty `tier -> ` placeholder between the real ones.
#[test]
fn only_set_binds_print_and_a_named_unbound_account_stays_identical() {
    let _home = HomeSandbox::new();
    let mut vendor = Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    vendor.models.default = Some("deepseek-v4-chat".to_string());
    vendor.models.haiku = Some(String::new());
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    save_profile(&vendor).expect("save vendor");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "vendor".into()],
        ..Default::default()
    })
    .expect("save state");

    assert_eq!(
        lines(&call_profiles(Some(vec!["vendor"]), None)),
        vec![
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; models: default -> \
             deepseek-v4-chat; no api key"
        ],
        "only the set binds print, with no empty placeholder among them",
    );

    // An account with no binds at all prints no clause even when named.
    assert_eq!(
        lines(&call_profiles(Some(vec!["solo"]), None)),
        vec!["- solo (global active) [anthropic]: usage unknown; tier unknown"],
        "a named account with no binds stays byte-identical",
    );
}

/// The reply's row counts the job-store term, not held markers alone: a
/// launcher that exited releases its marker while Claude Code still runs the
/// job, so that job is the only evidence of the second session. A stopped job
/// adds none, and a job whose tree has no live supervisor adds none either.
#[test]
fn a_launcher_exited_bg_job_and_a_held_row_render_two_live_sessions() {
    let home = HomeSandbox::new();
    seed_two_profiles();
    let solo = crate::profile::ProfileName::from("solo");
    crate::live_sessions::register(&crate::testutil::live_row("4242-0", "solo"))
        .expect("register the held row");
    let _m0 = crate::runtime::hold_session_row_marker(&solo, false, "4242-0")
        .expect("hold the row's marker");
    let tree = crate::runtime::background_runtime_tree(&solo).expect("background tree");
    std::fs::create_dir_all(&tree).expect("build the fixed background tree");
    crate::testutil::write_live_supervisor(&tree);
    crate::live_sessions::register(&crate::live_sessions::LiveSession {
        background: true,
        ..crate::testutil::live_row("4243-0", "solo")
    })
    .expect("register the launcher row");
    crate::testutil::write_claude_job(home.home(), "jobrun", &tree);
    crate::testutil::write_claude_job_in(
        home.home(),
        "jobstop",
        &tree,
        "stopped",
        Some("2026-10-30T00:00:00Z"),
    );
    let vendor = crate::profile::ProfileName::from("vendor");
    let vendor_tree = crate::runtime::background_runtime_tree(&vendor).expect("vendor tree");
    std::fs::create_dir_all(&vendor_tree).expect("build the vendor tree");
    crate::testutil::write_claude_job(home.home(), "jobdead", &vendor_tree);

    assert_eq!(
        lines(&call_profiles(None, None)),
        vec![
            "- solo (global active) [anthropic]: usage unknown; tier unknown; 2 live sessions"
                .to_string(),
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
        ],
        "the held row and the launcher-exited job count; a stopped job and a \
         supervisorless tree's job do not",
    );
}

/// The advisor row is a bind like any other: a named account that sets it
/// shows `advisor -> <id>` after its tier binds.
#[test]
fn a_named_accounts_advisor_row_prints_among_its_binds() {
    let _home = HomeSandbox::new();
    let mut vendor = Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    vendor.models.opus = Some("deepseek-v4-pro".to_string());
    vendor.models.advisor = Some("opus".to_string());
    save_profile(&Profile::new("solo".to_string(), None, None)).expect("save solo");
    save_profile(&vendor).expect("save vendor");
    save_app_state(&AppState {
        active_profile: Some("solo".into()),
        profiles: vec!["solo".into(), "vendor".into()],
        ..Default::default()
    })
    .expect("save state");

    assert_eq!(
        lines(&call_profiles(Some(vec!["vendor"]), None)),
        vec![
            "- vendor [DeepSeek, api.deepseek.com]: usage unknown; models: opus -> \
             deepseek-v4-pro, advisor -> opus; no api key"
        ],
    );
}

/// A row names when its plan ends or renews, and only when the user gave
/// a date: the marked `plan_ends` day (still `ends` once past), a
/// `plan_renews` later than a past end, else the next `plan_renews` day. A
/// plan whose cached reading says canceled or refused names no renewal. The
/// JSON row carries the same `plan_end` object `status.json` publishes.
#[test]
fn the_roster_names_when_a_plan_ends_or_renews() {
    let _home = HomeSandbox::new();
    let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d);
    let dated = |name: &str, ends, renews| {
        let mut p = Profile::new(name.to_string(), None, None);
        p.plan_ends = ends;
        p.plan_renews = renews;
        save_profile(&p).expect("save a dated profile");
    };
    dated("ending", day(2099, 11, 20), day(2099, 4, 10));
    dated("ended", day(2020, 3, 2), None);
    dated("resubscribed", day(2020, 3, 2), day(2099, 12, 15));
    dated("renewing", None, day(2099, 12, 15));
    dated("gone", None, day(2099, 12, 15));
    dated("held", None, day(2099, 12, 15));
    save_profile(&Profile::new("plain".to_string(), None, None)).expect("save plain");
    let names = [
        "ending",
        "ended",
        "resubscribed",
        "renewing",
        "gone",
        "held",
        "plain",
    ];
    save_app_state(&AppState {
        active_profile: Some("plain".into()),
        profiles: names.iter().map(|n| (*n).into()).collect(),
        ..Default::default()
    })
    .expect("save state");
    for (name, status) in [
        ("gone", "canceled"),
        ("held", crate::usage::ORG_REFUSED_STATUS),
    ] {
        write_profile_cache(
            &crate::profile::ProfileName::from(name),
            USAGE_CACHE_FILE,
            &UsageInfo {
                plan: Some(PlanInfo {
                    tier: PlanTier::Free,
                    plan_display_name: None,
                    subscription_status: Some(status.to_string()),
                    codex_plan: None,
                    email: None,
                }),
                ..Default::default()
            },
        );
    }

    let config = crate::profile::load_config().expect("config");
    let live = crate::live_sessions::LiveTally::collect(&config);
    let plan_end = |name: &str| {
        let p = config
            .find(&crate::profile::ProfileName::from(name))
            .expect("seeded");
        profile_row(p, &config, crate::usage::now_epoch_secs(), &live)
            .get("plan_end")
            .cloned()
    };
    assert_eq!(
        (
            lines(&call_profiles(None, None)),
            names.map(plan_end).to_vec(),
        ),
        (
            vec![
                "- ending [anthropic]: usage unknown; tier unknown; plan ends 2099-11-20"
                    .to_string(),
                "- ended [anthropic]: usage unknown; tier unknown; plan ends 2020-03-02"
                    .to_string(),
                "- resubscribed [anthropic]: usage unknown; tier unknown; plan renews 2099-12-15"
                    .to_string(),
                "- renewing [anthropic]: usage unknown; tier unknown; plan renews 2099-12-15"
                    .to_string(),
                "- gone [anthropic, Free]: usage unknown; subscription canceled".to_string(),
                "- held [anthropic, Free]: usage unknown; org refused".to_string(),
                "- plain (global active) [anthropic]: usage unknown; tier unknown".to_string(),
            ],
            vec![
                Some(serde_json::json!({ "kind": "ends", "date": "2099-11-20" })),
                Some(serde_json::json!({ "kind": "ends", "date": "2020-03-02" })),
                Some(serde_json::json!({ "kind": "renews", "date": "2099-12-15" })),
                Some(serde_json::json!({ "kind": "renews", "date": "2099-12-15" })),
                None,
                None,
                None,
            ],
        ),
        "(the reply's rows, each row's JSON `plan_end`)"
    );
}

/// A keyless third-party control (`vendor`), then two proxy accounts on their
/// proxy's loopback bind as `clauth login <name> --proxy <service>` creates
/// them: `pb` with its key cleared, `pk` keyed.
fn seed_proxy_auth_states() {
    save_profile(&Profile::new(
        "vendor".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    ))
    .expect("save vendor");
    save_app_state(&AppState {
        profiles: vec!["vendor".into()],
        ..Default::default()
    })
    .expect("save state");
    let mut config = crate::profile::load_config().expect("config");
    for (name, account, key) in [("pb", "acct-3", ""), ("pk", "acct-4", "clp_stub-key-0")] {
        crate::actions::create_proxy_profile(
            &mut config,
            name.to_string(),
            crate::profile::ProxyAccount {
                service: crate::proxy::Service::parse("stub").expect("service"),
                account: account.to_string(),
            },
            "http://127.0.0.1:9141".to_string(),
            key.to_string(),
            None,
        )
        .expect("create the proxy account");
    }
}

/// The roster flags exactly the accounts the delegate refuses as keyless: a
/// keyless proxy account on its bind carries `keyless` and renders `no api
/// key`, the keyed proxy account beside it carries neither, and the keyless
/// third-party control keeps its flag.
#[test]
fn the_roster_flags_a_keyless_proxy_account_on_its_bind_keyless() {
    let _home = HomeSandbox::new();
    seed_proxy_auth_states();

    let config = crate::profile::load_config().expect("config");
    let live = crate::live_sessions::LiveTally::collect(&config);
    let keyless = |name: &str| {
        let p = config
            .find(&crate::profile::ProfileName::from(name))
            .expect("seeded");
        profile_row(p, &config, crate::usage::now_epoch_secs(), &live)
            .get("keyless")
            .cloned()
    };
    assert_eq!(
        (
            lines(&call_profiles(None, None)),
            [keyless("vendor"), keyless("pb"), keyless("pk")],
        ),
        (
            vec![
                "- vendor [DeepSeek, api.deepseek.com]: usage unknown; no api key".to_string(),
                "- pb [generic, 127.0.0.1:9141, local endpoint]: usage unknown; no api key"
                    .to_string(),
                "- pk [generic, 127.0.0.1:9141, local endpoint]: usage unknown".to_string(),
            ],
            [
                Some(serde_json::json!(true)),
                Some(serde_json::json!(true)),
                None
            ],
        ),
        "(the reply's rows, the JSON `keyless` value of vendor, pb, pk)"
    );
}
