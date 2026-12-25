//! Each way a `clauth start` session ends hands the MCP server logins made in
//! it back to its account: a normal exit, a killed launcher collected later,
//! and on macOS the start-up check of leftover Keychain items. Every test
//! drives those entry points over a sandboxed home; elsewhere than on macOS the
//! session's own copy is the `.credentials.json` Claude Code saved over its
//! link.
#![expect(
    clippy::expect_used,
    reason = "the fixture helpers fail their test where they stand"
)]

use super::*;
use crate::live_sessions::Launcher;
use crate::testutil::{HomeSandbox, write_claude_job_in};
use serde_json::{Value, json};
use std::fs;

const SRV: &str = "linear|0123456789abcdef";
const FAR: i64 = 4_102_444_800_000;
const TICKETS: &str = "sentry|fedcba9876543210";

fn login(name: &str, expires: i64) -> Value {
    let mut entry = json!({ "serverName": "linear", "expiresAt": expires });
    entry["accessToken"] = json!(format!("at-{name}"));
    entry["refreshToken"] = json!(format!("rt-{name}"));
    entry
}

fn undated(name: &str) -> Value {
    let mut entry = login(name, 0);
    entry.as_object_mut().expect("object").remove("expiresAt");
    entry
}

/// One `mcpOAuth` map: `entry` for [`SRV`], beside another server's login that
/// nothing in these tests touches.
fn logins(entry: Option<&Value>) -> Value {
    let mut map = json!({ TICKETS: login("T", 7_000) });
    if let Some(entry) = entry {
        map[SRV] = entry.clone();
    }
    map
}

/// `name`'s own Claude login beside the MCP server logins `mcp`.
fn credentials(name: &str, mcp: &Value) -> Value {
    let mut file = json!({ "claudeAiOauth": { "expiresAt": FAR }, "mcpOAuth": mcp });
    file["claudeAiOauth"]["accessToken"] = json!(format!("claude-at-{name}"));
    file["claudeAiOauth"]["refreshToken"] = json!(format!("claude-rt-{name}"));
    file
}

fn dir(name: &str) -> PathBuf {
    profile_dir(&ProfileName::from(name)).expect("profile dir")
}

fn store(name: &str) -> PathBuf {
    dir(name).join("credentials.json")
}

fn bytes(name: &str) -> String {
    fs::read_to_string(store(name)).expect("read the store")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("read")).expect("json")
}

/// What `name`'s store holds for [`SRV`]; `Null` for nothing.
fn stored(name: &str) -> Value {
    read_json(&store(name))["mcpOAuth"][SRV].clone()
}

fn parked_path(name: &str) -> PathBuf {
    store(name).with_file_name(crate::profile_cache::MCP_LOGINS_FILE)
}

/// What waits for `name` in its `mcp-logins.json` for [`SRV`].
fn waiting(name: &str) -> Value {
    match fs::read(parked_path(name)) {
        Ok(bytes) => {
            serde_json::from_slice::<Value>(&bytes).expect("json")["mcpOAuth"][SRV].clone()
        }
        Err(_) => Value::Null,
    }
}

/// Accounts, each with a Claude login of its own and the MCP logins given.
fn accounts(list: &[(&str, Value)]) -> HomeSandbox {
    let home = HomeSandbox::new();
    fs::create_dir_all(home.home().join(".claude")).expect("claude home");
    for (name, mcp) in list {
        crate::profile::save_profile(&Profile::new((*name).to_string(), None, None))
            .expect("save profile");
        fs::write(store(name), credentials(name, mcp).to_string()).expect("store");
    }
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: list.iter().map(|(n, _)| (*n).into()).collect(),
        ..crate::profile::AppState::default()
    })
    .expect("save state");
    home
}

/// A session of `name`, its watchdog stopped so only the test and the exit
/// path move its files.
fn start(name: &str) -> ProfileRuntime {
    let profile = crate::profile::load_profile(&ProfileName::from(name)).expect("load");
    let mut rt = ProfileRuntime::acquire(&profile, Isolation::Shared, &[], false, Launcher::Own)
        .expect("acquire");
    drop(rt.watchdog_signal.take());
    if let Some(handle) = rt.watchdog_handle.take() {
        handle.join().expect("join the watchdog");
    }
    rt
}

/// The session's Claude Code saves `mcp` over its credential link, as a rename
/// onto the link does.
fn save_own_file(rt: &ProfileRuntime, name: &str, mcp: &Value) {
    let file = rt.config_dir().join(".credentials.json");
    fs::remove_file(&file).expect("the link");
    fs::write(&file, credentials(name, mcp).to_string()).expect("own file");
}

/// `kill -9` on the launcher and its child: every marker's flock dies with them
/// and nothing else moves.
fn kill(rt: ProfileRuntime) {
    let ProfileRuntime {
        _pid_lock: marker, ..
    } = &rt;
    marker.unlock().expect("unlock the marker");
    rt.swap().release_swapped_markers();
    std::mem::forget(rt);
}

/// End `rt` as its launcher exits, or as `kill -9` and the next start's cleanup
/// do.
fn end(rt: ProfileRuntime, killed: bool) {
    if killed {
        kill(rt);
        gc_stale_runtimes();
    } else {
        drop(rt);
    }
}

fn drain_now(rt: &ProfileRuntime) {
    tick(&rt.claude_home, &rt.swap, false).expect("tick");
}

/// The issue's sequence, no daemon and no sync record: an account storing an
/// expired login, a session that signs in and ends, by its exit or killed and
/// collected by the next start's cleanup. The next session starts signed in,
/// the account sharing the old login has the new one, and the account with a
/// login of its own keeps its store byte for byte.
#[test]
fn a_sign_in_reaches_the_account_however_its_session_ends() {
    for killed in [false, true] {
        let old = json!({ SRV: login("L1", 1_000) });
        let _home = accounts(&[
            ("work", old.clone()),
            ("home", old),
            ("other", json!({ SRV: login("O1", 2_000) })),
        ]);
        let other = bytes("other");
        let rt = start("work");
        let tree = rt.config_dir().to_path_buf();
        save_own_file(&rt, "work", &json!({ SRV: login("L2", FAR) }));

        end(rt, killed);

        assert!(!tree.exists(), "killed {killed}: the tree is collected");
        assert_eq!(stored("work"), login("L2", FAR), "killed {killed}");
        assert_eq!(stored("home"), login("L2", FAR), "killed {killed}");
        assert_eq!(bytes("other"), other, "killed {killed}");
        assert!(!parked_path("work").exists(), "killed {killed}");
        let next = start("work");
        let read = read_json(&next.config_dir().join(".credentials.json"));
        assert_eq!(read["mcpOAuth"][SRV], login("L2", FAR), "killed {killed}");
    }
}

/// What a session of `work` did, what another session of it did meanwhile, and
/// what `work` holds once both are over.
struct Case {
    what: &'static str,
    /// What `work` and `home` store as the session starts.
    start: Option<Value>,
    /// What the session's own copy holds as it ends; `None` for a sign-out.
    own: Option<Value>,
    /// What other sessions of `work` left in turn meanwhile, each ended by its
    /// exit; an inner `None` is a sign-out.
    meanwhile: Vec<Option<Value>>,
    after_exit: Option<Value>,
    after_kill: Option<Value>,
    /// The other session's file reaches the store while it runs, which its
    /// Keychain item does not.
    #[cfg_attr(
        not(target_os = "macos"),
        expect(dead_code, reason = "read by the macOS item tests")
    )]
    files_only: bool,
}

/// The rule, row by row. Every date is chosen against it: where the new login
/// wins it expires sooner or has no date, where it loses it expires later.
fn cases() -> Vec<Case> {
    let l1 = || Some(login("L1", 9_000));
    let sooner = || Some(login("L2", 5_000));
    let later = || Some(login("L2", FAR));
    let case = |what, start, own, meanwhile, after_exit: Option<Value>, after_kill| Case {
        what,
        start,
        own,
        meanwhile,
        after_exit,
        after_kill,
        files_only: false,
    };
    let l3 = || Some(login("L3", 7_000));
    vec![
        case("taken over", l1(), l1(), vec![l3()], l3(), l3()),
        case("sooner", l1(), sooner(), vec![], sooner(), sooner()),
        case(
            "undated",
            l1(),
            Some(undated("L2")),
            vec![],
            Some(undated("L2")),
            Some(undated("L2")),
        ),
        case("a gap", None, sooner(), vec![], sooner(), sooner()),
        case("signed out", l1(), later(), vec![None], None, None),
        case("later, meanwhile", l1(), later(), vec![l3()], later(), l3()),
        case("sooner, meanwhile", l1(), sooner(), vec![l3()], l3(), l3()),
        case(
            "undated, meanwhile",
            l1(),
            Some(undated("L2")),
            vec![l3()],
            l3(),
            l3(),
        ),
        case("a sign-out", l1(), None, vec![], None, None),
        Case {
            files_only: true,
            ..case("a sign-out, meanwhile", l1(), None, vec![l3()], l3(), l3())
        },
        Case {
            files_only: true,
            ..case("in and out", None, later(), vec![l3(), None], None, None)
        },
    ]
}

/// Run `cases` with no daemon and no sync record, saving each session's own
/// copy through `save`: `home`, which shared the login, always ends up as
/// `work` does, `other` keeps a login of its own, and the next session of
/// `work` reads what `work` stores.
fn run_cases(
    copy_host: bool,
    cases: impl IntoIterator<Item = Case>,
    save: impl Fn(&ProfileRuntime, &Value),
    next_reads: impl Fn(&ProfileRuntime) -> Value,
) {
    for case in cases {
        for (killed, want) in [(false, &case.after_exit), (true, &case.after_kill)] {
            let at = format!("{}, killed {killed}", case.what);
            let start_logins = logins(case.start.as_ref());
            // A gap takes any account's login, so none has one there.
            let own_login = case.start.as_ref().map(|_| login("O1", FAR - 1));
            let _home = accounts(&[
                ("work", start_logins.clone()),
                ("home", start_logins),
                ("other", logins(own_login.as_ref())),
            ]);
            let _copies = copy_host.then(ForcedFakeLinkMode::new);
            let other = bytes("other");
            let mut rt = Some(start("work"));
            save(rt.as_ref().expect("running"), &logins(case.own.as_ref()));
            if killed {
                kill(rt.take().expect("running"));
            }
            for act in &case.meanwhile {
                let peer = start("work");
                save(&peer, &logins(act.as_ref()));
                drain_now(&peer);
                drop(peer);
            }
            match rt {
                Some(rt) => drop(rt),
                None => gc_stale_runtimes(),
            }

            let want = want.clone().unwrap_or_default();
            assert_eq!(stored("work"), want, "{at}");
            assert_eq!(stored("home"), want, "{at}: home follows");
            if own_login.is_some() {
                assert_eq!(bytes("other"), other, "{at}: other keeps its own");
            }
            assert!(!parked_path("work").exists(), "{at}: nothing waits");
            for name in ["work", "home"] {
                let tickets = &read_json(&store(name))["mcpOAuth"][TICKETS];
                assert_eq!(*tickets, login("T", 7_000), "{at}: {name}'s other server");
            }
            let next = start("work");
            assert_eq!(next_reads(&next)["mcpOAuth"][SRV], want, "{at}: next start");
        }
    }
}

fn own_file(rt: &ProfileRuntime) -> Value {
    read_json(&rt.config_dir().join(".credentials.json"))
}

fn save_file(rt: &ProfileRuntime, mcp: &Value) {
    save_own_file(rt, "work", mcp);
}

/// What changed since a session took its logins over decides what its account
/// ends up with, whatever the expiry dates say.
#[test]
fn what_changed_since_the_take_over_decides() {
    run_cases(false, cases(), save_file, own_file);
}

/// The same where the host cannot link and a session reads a copy, which is a
/// file of its own from the start.
#[test]
fn what_changed_decides_on_a_copy_host_too() {
    let alone = cases().into_iter().filter(|case| case.meanwhile.is_empty());
    run_cases(true, alone, save_file, own_file);
}

/// Two sessions running at once, one signed in anew and one signed out, neither
/// drained: the sign-out stands, whichever ends first.
fn a_sign_out_stands(save: impl Fn(&ProfileRuntime, &Value)) {
    for signed_out_ends_first in [false, true] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let (signed_in, signed_out) = (start("work"), start("work"));
        save(&signed_in, &logins(Some(&login("L2", FAR))));
        save(&signed_out, &logins(None));
        if signed_out_ends_first {
            drop(signed_out);
            drop(signed_in);
        } else {
            drop(signed_in);
            drop(signed_out);
        }
        let at = format!("signed out ends first: {signed_out_ends_first}");
        assert_eq!(stored("work"), Value::Null, "{at}");
        assert_eq!(stored("home"), Value::Null, "{at}");
        assert!(!parked_path("work").exists(), "{at}");
    }
}

#[test]
fn a_sign_out_stands_whichever_session_ends_first() {
    a_sign_out_stands(save_file);
}

/// While another session links the store, a session's exit still moves its
/// sign-out there, as its last sync always did; a killed session's waits. Both
/// reach every account sharing the login afterwards.
#[test]
fn a_sign_out_reaches_a_store_another_session_links() {
    for killed in [false, true] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let (first, second) = (start("work"), start("work"));
        save_file(&first, &logins(None));
        end(first, killed);
        let meanwhile = if killed {
            login("L1", 1_000)
        } else {
            Value::Null
        };
        assert_eq!(stored("work"), meanwhile, "killed {killed}");
        drop(second);
        assert_eq!(stored("work"), Value::Null, "killed {killed}");
        assert_eq!(stored("home"), Value::Null, "killed {killed}");
    }
}

/// The store took a login and the process died before anything recorded whose
/// place it took: the next cleanup still brings the other account up to it.
#[test]
fn a_kill_after_the_stores_write_loses_no_account() {
    let old = logins(Some(&login("L1", 9_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", 5_000))));
    fs::copy(rt.config_dir().join(".credentials.json"), store("work")).expect("the store's write");
    end(rt, true);
    assert_eq!(stored("work"), login("L2", 5_000));
    assert_eq!(stored("home"), login("L2", 5_000));
}

/// A pass hands a session's login on while it runs, and it renews again before
/// it ends: every account gets the newest link, though no date says so. A
/// killed session's account can have taken the older link by then.
fn the_newest_link_reaches_everyone(save: impl Fn(&ProfileRuntime, &Value)) {
    for killed in [false, true] {
        for expires in [9_000, 4_000] {
            let at = format!("killed {killed}, expires {expires}");
            let old = logins(Some(&login("L1", 1_000)));
            let _home = accounts(&[("work", old.clone()), ("home", old)]);
            let rt = start("work");
            for link in [login("L1", 1_000), login("L2", 9_000)] {
                save(&rt, &logins(Some(&link)));
                sync_mcp_logins_once();
                assert_eq!(stored("home"), link, "{at}");
            }
            save(&rt, &logins(Some(&login("L3", expires))));
            if killed {
                kill(rt);
                sync_mcp_logins_once();
                assert_eq!(stored("work"), login("L2", 9_000), "{at}");
                gc_stale_runtimes();
            } else {
                drop(rt);
            }
            assert_eq!(stored("work"), login("L3", expires), "{at}");
            assert_eq!(stored("home"), login("L3", expires), "{at}");
        }
    }
}

#[test]
fn every_account_gets_the_newest_link_of_a_chain() {
    the_newest_link_reaches_everyone(save_file);
}

/// A killed session's login stays out of a later sign-in however long the
/// daemon ran in between, and with the sync's record gone.
#[test]
fn a_dead_sessions_login_never_replaces_a_later_one() {
    for record_lost in [false, true] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let dead = start("work");
        sync_mcp_logins_once();
        save_file(&dead, &logins(Some(&login("L2", FAR))));
        sync_mcp_logins_once();
        kill(dead);
        let next = start("work");
        for mcp in [logins(None), logins(Some(&login("L3", 5_000)))] {
            save_file(&next, &mcp);
            drain_now(&next);
            sync_mcp_logins_once();
        }
        drop(next);
        sync_mcp_logins_once();
        if record_lost {
            fs::remove_file(crate::mcp_sync::state_path().expect("path")).expect("the record");
        }
        gc_stale_runtimes();
        sync_mcp_logins_once();
        assert_eq!(stored("work"), login("L3", 5_000), "lost {record_lost}");
        assert_eq!(stored("home"), login("L3", 5_000), "lost {record_lost}");
    }
}

/// A linked file shows the session each login its account's store takes from
/// another session: a sign-in replaces the one it showed last.
#[test]
fn a_sign_in_replaces_what_the_link_showed_last() {
    let _home = accounts(&[("work", logins(Some(&login("L1", 1_000))))]);
    let (first, second) = (start("work"), start("work"));
    save_file(&second, &logins(Some(&login("L2", FAR))));
    drain_now(&second);
    drop(second);
    drain_now(&first);
    save_file(&first, &logins(Some(&undated("L3"))));
    drop(first);
    assert_eq!(stored("work"), undated("L3"));
}

/// Claude Code empties an entry whose refresh the server refused: no user signed
/// out, and no account loses its login to it.
#[test]
fn a_refused_refresh_is_no_sign_out() {
    for killed in [false, true] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let rt = start("work");
        let mut refused = json!({ "serverName": "linear", "expiresAt": 0 });
        refused["accessToken"] = json!("");
        save_file(&rt, &logins(Some(&refused)));
        end(rt, killed);
        assert_eq!(stored("work"), login("L1", 1_000), "killed {killed}");
        assert_eq!(stored("home"), login("L1", 1_000), "killed {killed}");
    }
}

/// A tree an older clauth built says nothing of what its session took over: a
/// login in it fills a gap, and neither replaces one nor undoes a sign-out.
#[test]
fn a_tree_that_cannot_tell_only_fills_a_gap() {
    let left_behind = |before: &[Option<Value>]| {
        let _home = accounts(&[("work", logins(before[0].as_ref()))]);
        for now in &before[1..] {
            sync_mcp_logins_once();
            change_store("work", now.as_ref());
            sync_mcp_logins_once();
        }
        let rt = start("work");
        save_file(&rt, &logins(Some(&login("L2", FAR))));
        fs::remove_file(crate::mcp_hand_back::note_path(rt.config_dir())).expect("the note");
        end(rt, true);
        stored("work")
    };
    let l1 = login("L1", 1_000);
    assert_eq!(left_behind(&[Some(l1.clone())]), l1, "a login");
    assert_eq!(left_behind(&[None]), login("L2", FAR), "a gap");
    assert_eq!(left_behind(&[Some(l1), None]), Value::Null, "a sign-out");
}

/// `name` runs its sessions on a static token, which its own store file holds.
fn static_token(name: &str, mcp: &Value) -> PathBuf {
    let sidecar = store(name).with_file_name("session-token.json");
    let mut token = json!({ "claudeAiOauth": { "expiresAt": FAR }, "mcpOAuth": mcp });
    token["claudeAiOauth"]["accessToken"] = json!("static");
    fs::write(&sidecar, token.to_string()).expect("sidecar");
    sidecar
}

/// A session on a static token keeps its logins in a file of its own, which no
/// exit copies back: the login reaches both of the account's stores.
#[test]
fn a_session_on_a_static_token_hands_back_to_both_stores() {
    let old = json!({ SRV: login("L1", 1_000) });
    let _home = accounts(&[("work", old.clone())]);
    let sidecar = static_token("work", &old);
    let rt = start("work");
    let file = rt.config_dir().join(".credentials.json");
    assert_eq!(
        crate::canonical::identity(&file).ok(),
        crate::canonical::identity(&sidecar).ok()
    );
    save_own_file(&rt, "relogin", &json!({ SRV: login("L2", FAR) }));
    drop(rt);
    assert_eq!(stored("work"), login("L2", FAR));
    let token = read_json(&sidecar);
    assert_eq!(token["mcpOAuth"][SRV], login("L2", FAR));
    assert_eq!(token["claudeAiOauth"]["accessToken"], "static");
}

/// While another session of the account runs, its store does not move by a
/// byte, not even through the daemon's pass: the login waits, and lands when
/// that session ends.
#[test]
fn a_login_waits_while_another_session_links_the_store() {
    let _home = accounts(&[("work", json!({ SRV: login("L1", 1_000) }))]);
    let first = start("work");
    let second = start("work");
    let before = bytes("work");
    save_own_file(&first, "work", &json!({ SRV: login("L2", FAR) }));

    drop(first);
    sync_mcp_logins_once();
    assert_eq!(bytes("work"), before);
    assert_eq!(waiting("work"), login("L2", FAR));

    drop(second);
    assert_eq!(stored("work"), login("L2", FAR));
    assert!(!parked_path("work").exists(), "the waiting copy is gone");
}

/// An account with no login for the server takes the one its own session made,
/// not another account's that expires later.
#[test]
fn a_gap_takes_the_login_its_own_session_made() {
    let _home = accounts(&[
        ("work", json!({})),
        ("other", json!({ SRV: login("O1", FAR) })),
    ]);
    let rt = start("work");
    save_own_file(&rt, "work", &json!({ SRV: login("L2", 5_000) }));
    drop(rt);
    assert_eq!(stored("work"), login("L2", 5_000));
    assert_eq!(stored("other"), login("O1", FAR));
    assert!(!parked_path("work").exists());
}

/// A session moved to another account hands back to the account it read last,
/// never to the one its tree sits under: as it exits, killed, and after its row
/// went while a background job kept its tree.
#[test]
fn a_moved_session_hands_back_to_the_account_it_moved_to() {
    for ending in ["exit", "killed", "job"] {
        let home = accounts(&[
            ("work", json!({ SRV: login("L1", 1_000) })),
            ("job", json!({ SRV: login("J1", 1_000) })),
        ]);
        let work = bytes("work");
        let rt = start("work");
        assert_eq!(
            rt.swap().swap_to("job").expect("swap"),
            SwapOutcome::Swapped
        );
        save_own_file(&rt, "job", &json!({ SRV: login("L2", FAR) }));
        let tree = rt.config_dir().to_path_buf();
        match ending {
            "exit" => drop(rt),
            "killed" => {
                kill(rt);
                gc_stale_runtimes();
            }
            _ => {
                let job = write_claude_job_in(home.home(), "job1", &tree, "running", None);
                let sid = rt.session_id().to_string();
                drop(rt);
                assert!(tree.exists(), "a job's tree outlives its launcher");
                assert!(
                    crate::live_sessions::get(&sid).is_none(),
                    "its row does not"
                );
                // The final sync gave the store the login; the job signs in
                // again after it.
                fs::remove_file(tree.join(".credentials.json")).expect("link");
                fs::write(
                    tree.join(".credentials.json"),
                    credentials("job", &json!({ SRV: login("L3", FAR + 1) })).to_string(),
                )
                .expect("the job's own file");
                fs::remove_dir_all(job).expect("claude rm");
                gc_stale_runtimes();
            }
        }
        assert!(!tree.exists(), "{ending}: the tree is collected");
        let want = if ending == "job" {
            login("L3", FAR + 1)
        } else {
            login("L2", FAR)
        };
        assert_eq!(stored("job"), want, "{ending}");
        assert_eq!(bytes("work"), work, "{ending}: work keeps its own login");
    }
}

/// A login another account stores as its own is not handed to the account the
/// session ended on, though it expires later: the session was only given it.
#[test]
fn another_accounts_login_is_never_handed_over() {
    let _home = accounts(&[
        ("work", json!({ SRV: login("W1", 9_000) })),
        ("job", json!({ SRV: login("J1", 5_000) })),
    ]);
    let before = (bytes("work"), bytes("job"));
    let rt = start("job");
    save_own_file(&rt, "job", &json!({ SRV: login("W1", 9_000) }));
    kill(rt);
    gc_stale_runtimes();
    assert_eq!((bytes("work"), bytes("job")), before);
    assert!(!parked_path("job").exists());
}

/// A login signed out of does not come back from a session killed before the
/// sign-out and collected after it, even once the record forgot that login;
/// one made in a session after the sign-out is a new login and does land.
#[test]
fn a_signed_out_login_never_returns_from_a_dead_session() {
    let old = json!({ SRV: login("L1", 9_000) });
    let _home = accounts(&[("work", old.clone()), ("home", old.clone())]);
    let rt = start("work");
    save_own_file(&rt, "work", &old);
    kill(rt);
    sync_mcp_logins_once();
    fs::write(store("work"), credentials("work", &json!({})).to_string()).expect("sign out");
    sync_mcp_logins_once();
    sync_mcp_logins_once();
    let record = fs::read_to_string(crate::mcp_sync::state_path().expect("path")).expect("record");
    assert!(!record.contains("tombstoned"), "the sign-out is forgotten");

    gc_stale_runtimes();
    sync_mcp_logins_once();
    assert_eq!(stored("work"), Value::Null);
    assert_eq!(stored("home"), Value::Null);
    assert!(!parked_path("work").exists());

    let rt = start("work");
    save_own_file(&rt, "work", &json!({ SRV: login("L2", FAR) }));
    drop(rt);
    assert_eq!(stored("work"), login("L2", FAR));
}

/// The sign-out a pass saw while the session that signed in still runs: both
/// the login it started from and the one it holds stay away once it ends.
#[test]
fn a_waiting_login_goes_when_it_is_signed_out_of() {
    let _home = accounts(&[("work", json!({ SRV: login("L1", 1_000) }))]);
    let (first, second) = (start("work"), start("work"));
    save_own_file(&first, "work", &json!({ SRV: login("L2", FAR) }));
    drop(first);
    sync_mcp_logins_once();
    assert_eq!(waiting("work"), login("L2", FAR));

    save_own_file(&second, "work", &json!({}));
    drain_now(&second);
    sync_mcp_logins_once();
    drop(second);
    sync_mcp_logins_once();
    assert_eq!(stored("work"), Value::Null);
    assert!(!parked_path("work").exists());
}

/// `name`'s store changes with no `clauth start` session behind it, as a plain
/// `claude` leaves it.
fn change_store(name: &str, entry: Option<&Value>) {
    let mcp = logins(entry);
    fs::write(store(name), credentials(name, &mcp).to_string()).expect("store");
}

/// A waiting login goes once its store was signed out of or into by anything
/// else than a session, whichever login expires later.
#[test]
fn a_waiting_login_goes_when_its_store_moved_on() {
    for now in [None, Some(login("L3", 5_000))] {
        let _home = accounts(&[("work", logins(Some(&login("L1", 1_000))))]);
        let (first, second) = (start("work"), start("work"));
        save_file(&first, &logins(Some(&login("L2", FAR))));
        drop(first);
        assert_eq!(waiting("work"), login("L2", FAR));
        change_store("work", now.as_ref());
        sync_mcp_logins_once();
        drop(second);
        assert_eq!(stored("work"), now.unwrap_or_default());
        assert!(!parked_path("work").exists());
    }
}

/// The process died right after it parked a login: once its store is signed out
/// of, the first pass that meets the login copies it to no account.
#[test]
fn a_parked_login_no_pass_met_goes_with_the_old_one() {
    let old = logins(Some(&login("L1", 1_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    sync_mcp_logins_once();
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", FAR))));
    let tree = rt.config_dir().to_path_buf();
    kill(rt);
    let late = crate::mcp_hand_back::Seen::Late;
    with_state_lock(|held| hand_back_dead_tree(&tree, None, late, held)).expect("parked");
    fs::remove_dir_all(&tree).expect("the tree");
    assert_eq!(waiting("work"), login("L2", FAR));

    change_store("work", None);
    sync_mcp_logins_once();
    assert_eq!(stored("work"), Value::Null);
    assert_eq!(stored("home"), Value::Null);
    assert!(!parked_path("work").exists());
}

/// With no record of it, a store that lacks the login a killed session took over
/// was signed out of.
#[test]
fn a_sign_out_nothing_recorded_stands() {
    let _home = accounts(&[("work", logins(Some(&login("L1", 1_000))))]);
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", FAR))));
    kill(rt);
    change_store("work", None);
    gc_stale_runtimes();
    assert_eq!(stored("work"), Value::Null);
}

/// A login another session signed out of stays out when the session that still
/// holds it ends, though its account never stored it or stores a sooner one.
#[test]
fn a_login_signed_out_of_elsewhere_stays_out() {
    for (peer, again) in [("home", None), ("work", Some(login("L3", 5_000)))] {
        let _home = accounts(&[("work", logins(None)), ("home", logins(None))]);
        let holder = start("work");
        save_file(&holder, &logins(Some(&login("L2", FAR))));
        sync_mcp_logins_once();
        assert_eq!(stored("home"), login("L2", FAR));
        let peer = start(peer);
        for act in [Some(login("L2", FAR)), None, again.clone()] {
            save_file(&peer, &logins(act.as_ref()));
            drain_now(&peer);
            sync_mcp_logins_once();
        }
        drop(peer);
        drop(holder);
        let want = again.unwrap_or_default();
        assert_eq!(stored("work"), want);
        assert_eq!(stored("home"), want);
        assert!(!parked_path("work").exists(), "it does not wait either");
    }
}

/// A running session's sign-in the store took is the later act over the login an
/// ended one left waiting, whichever expires later.
#[test]
fn a_sign_in_the_store_took_replaces_a_waiting_one() {
    let old = logins(Some(&login("L1", 1_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    let (first, second) = (start("work"), start("work"));
    save_file(&first, &logins(Some(&login("L2", FAR))));
    drop(first);
    save_file(&second, &logins(Some(&login("L3", 5_000))));
    drain_now(&second);
    drop(second);
    assert_eq!(stored("work"), login("L3", 5_000));
    assert_eq!(stored("home"), login("L3", 5_000));
}

/// A running session signed in and out again, which no pass has recorded yet: a
/// session that started before it stays signed out, one that started after it
/// signs in anew.
#[test]
fn a_waiting_sign_out_spares_only_a_later_session() {
    for started_after in [false, true] {
        let _home = accounts(&[("work", logins(None))]);
        let early = (!started_after).then(|| start("work"));
        let peer = start("work");
        for act in [Some(login("L3", FAR)), None] {
            save_file(&peer, &logins(act.as_ref()));
            drain_now(&peer);
        }
        let signer = early.unwrap_or_else(|| start("work"));
        save_file(&signer, &logins(Some(&login("L2", 5_000))));
        drop(signer);
        drop(peer);
        let want = if started_after {
            login("L2", 5_000)
        } else {
            Value::Null
        };
        assert_eq!(stored("work"), want, "started after {started_after}");
    }
}

/// With the MCP login sync off a session's end moves what it always moved: the
/// exit's last sync takes the session's file whole, a killed session's file
/// goes with its tree, and nothing is parked or recorded.
#[test]
fn with_the_sync_off_nothing_is_handed_back() {
    let old = json!({ SRV: login("L1", 1_000) });
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    let mut state = crate::profile::load_app_state().expect("state");
    state.sync_mcp_logins = false;
    crate::profile::save_app_state(&state).expect("save state");
    let before = (bytes("work"), bytes("home"));

    let new = json!({ SRV: login("L2", FAR) });
    let rt = start("work");
    save_own_file(&rt, "work", &new);
    kill(rt);
    gc_stale_runtimes();
    assert_eq!((bytes("work"), bytes("home")), before);

    let rt = start("work");
    save_own_file(&rt, "work", &new);
    drop(rt);
    assert_eq!(bytes("work"), credentials("work", &new).to_string());
    assert_eq!(bytes("home"), before.1);
    assert!(!parked_path("work").exists());
    assert!(!crate::mcp_sync::state_path().expect("path").exists());
}

/// What clauth notes of a session goes with its tree, at the exit, in the
/// cleanup, and in the next cleanup where the tree went by hand.
#[test]
fn a_sessions_note_goes_with_its_tree() {
    for ending in ["exit", "killed", "by hand"] {
        let _home = accounts(&[("work", logins(None))]);
        let rt = start("work");
        let tree = rt.config_dir().to_path_buf();
        let note = crate::mcp_hand_back::note_path(&tree);
        assert!(note.exists());
        if ending == "by hand" {
            kill(rt);
            fs::remove_dir_all(&tree).expect("the tree");
            gc_stale_runtimes();
        } else {
            end(rt, ending == "killed");
        }
        assert!(!note.exists(), "{ending}");
    }
}

/// Logins that cannot be saved keep an ended session's tree, and the cleanup
/// after the fault is gone still knows their account, though its row went with
/// the end.
#[test]
fn a_tree_whose_logins_cannot_be_saved_stays() {
    for killed in [false, true] {
        let _home = accounts(&[
            ("work", json!({ SRV: login("L1", 1_000) })),
            ("job", json!({ SRV: login("J1", 1_000) })),
            ("peer", json!({ SRV: login("J1", 1_000) })),
        ]);
        let rt = start("work");
        rt.swap().swap_to("job").expect("swap");
        save_own_file(&rt, "job", &json!({ SRV: login("L2", FAR) }));
        let tree = rt.config_dir().to_path_buf();
        let sid = rt.session_id().to_string();
        fs::create_dir_all(parked_path("job")).expect("a dir no login can be written over");

        end(rt, killed);
        assert!(tree.join(".credentials.json").is_file(), "the only copy");
        assert!(crate::live_sessions::get(&sid).is_none());

        fs::remove_dir(parked_path("job")).expect("the fault clears");
        gc_stale_runtimes();
        assert!(!tree.exists());
        assert_eq!(stored("job"), login("L2", FAR), "killed {killed}");
        assert_eq!(stored("peer"), login("L2", FAR), "killed {killed}");
        assert_eq!(stored("work"), login("L1", 1_000), "killed {killed}");
    }
}

/// A pass that read its sources before the login was parked forgets it from
/// the record, which no source it read holds: the login still lands, on the
/// account and on the one sharing the old login.
#[test]
fn a_pass_that_missed_the_hand_back_loses_nothing() {
    let old = json!({ SRV: login("L1", 1_000) });
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    let (first, second) = (start("work"), start("work"));
    save_own_file(&first, "work", &json!({ SRV: login("L2", FAR) }));
    let stores = crate::claude::mcp_carrier_store_paths();
    let read_before = crate::claude::read_mcp_sources(&stores);
    drop(first);
    crate::claude::sync_mcp_pass(&stores, &read_before, true);

    drop(second);
    assert_eq!(stored("work"), login("L2", FAR));
    assert_eq!(stored("home"), login("L2", FAR));
    assert!(!parked_path("work").exists());
}

/// A waiting login outlives what else moves its file: the account logging in
/// again, its store going, and the store coming back. No other server's login
/// is lost to it.
#[test]
fn a_waiting_login_survives_the_accounts_own_changes() {
    let other_server = login("T", 7_000);
    let _home = accounts(&[(
        "work",
        json!({ SRV: login("L1", 1_000), "sentry|1": other_server }),
    )]);
    let (first, second) = (start("work"), start("work"));
    save_own_file(
        &first,
        "work",
        &json!({ SRV: login("L2", FAR), "sentry|1": other_server }),
    );
    drop(first);
    assert_eq!(waiting("work"), login("L2", FAR));

    let name = ProfileName::from("work");
    let creds = |n: &str| -> ClaudeCredentials {
        serde_json::from_value(credentials(n, &json!({}))).expect("credentials")
    };
    let write = |creds: Option<&ClaudeCredentials>| {
        with_state_lock(|held| crate::profile::write_profile_credentials(&name, creds, held))
            .expect("write credentials");
    };
    write(Some(&creds("again")));
    assert_eq!(waiting("work"), login("L2", FAR), "after a new login");
    assert_eq!(
        read_json(&store("work"))["mcpOAuth"]["sentry|1"],
        other_server
    );
    write(None);
    assert_eq!(waiting("work"), login("L2", FAR), "after the store went");
    write(Some(&creds("back")));

    drop(second);
    assert_eq!(stored("work"), login("L2", FAR));
    assert_eq!(
        read_json(&store("work"))["mcpOAuth"]["sentry|1"],
        other_server
    );
    assert!(!parked_path("work").exists());
}

/// A running session's file dropped for the store's own login, written later:
/// the relink, or on a copy host the copy, takes the only copy of the login made
/// in it, so it waits and lands once the session is over, or the one the session
/// made after it does, whichever expires later.
#[test]
fn a_login_in_a_file_the_drain_drops_is_not_lost() {
    for (copy_host, again) in [(false, false), (true, false), (false, true)] {
        let _home = accounts(&[("work", json!({ SRV: login("L1", 1_000) }))]);
        let _copies = copy_host.then(ForcedFakeLinkMode::new);
        let rt = start("work");
        save_own_file(&rt, "work", &json!({ SRV: login("L2", FAR) }));
        let file = rt.config_dir().join(".credentials.json");
        crate::testutil::set_mtime(&file, SystemTime::now() - Duration::from_secs(600));
        drain_now(&rt);
        assert_eq!(own_file(&rt)["mcpOAuth"][SRV], login("L1", 1_000));
        assert_eq!(stored("work"), login("L1", 1_000), "the store was kept");
        assert_eq!(waiting("work"), login("L2", FAR), "copy host {copy_host}");

        let mut last = login("L2", FAR);
        if again {
            last = login("L3", 5_000);
            save_own_file(&rt, "work", &json!({ SRV: last }));
        }
        drop(rt);
        let at = format!("copy host {copy_host}, again {again}");
        assert_eq!(stored("work"), last, "{at}");
    }
}

/// The session's Claude Code saves `mcp` beside whatever else its file, or the
/// store its link shows, holds.
fn save_beside_the_rest(rt: &ProfileRuntime, mcp: &Value) {
    let file = rt.config_dir().join(".credentials.json");
    let mut own = read_json(&file);
    own["mcpOAuth"] = mcp.clone();
    fs::remove_file(&file).expect("the link");
    fs::write(&file, own.to_string()).expect("own file");
}

/// An account running on a session token keeps its logins in more than one file:
/// a sign-out takes back the sign-in the watchdog saw before it, in each of them
/// and at the account sharing the old login.
#[test]
fn a_sign_out_undoes_a_sign_in_the_watchdog_saw() {
    for rolling in [false, true] {
        for seen in [false, true] {
            for killed in [false, true] {
                let at = format!("rolling {rolling}, seen {seen}, killed {killed}");
                let old = logins(Some(&login("L1", 1_000)));
                let _home = accounts(&[("work", old.clone()), ("home", old.clone())]);
                let sidecar = static_token("work", &old);
                let mut files = vec![store("work"), sidecar.clone()];
                if rolling {
                    let mint = sidecar.with_file_name("session-token.static.json");
                    fs::copy(&sidecar, &mint).expect("the mint's backup");
                    files.push(mint);
                    let mut bearer = read_json(&sidecar);
                    bearer["claudeAiOauth"] =
                        json!({ "expiresAt": FAR, "subscriptionType": "max" });
                    bearer["claudeAiOauth"]["accessToken"] = json!("claude-at-work");
                    fs::write(&sidecar, bearer.to_string()).expect("the rolling token");
                }
                let rt = start("work");
                save_beside_the_rest(&rt, &logins(Some(&login("L2", FAR))));
                drain_now(&rt);
                assert_eq!(own_file(&rt)["mcpOAuth"][SRV], login("L2", FAR), "{at}");
                save_beside_the_rest(&rt, &logins(None));
                if seen {
                    drain_now(&rt);
                    let shown = own_file(&rt);
                    assert_eq!(shown["mcpOAuth"], logins(None), "{at}: while it runs");
                }
                end(rt, killed);
                for file in files {
                    let mcp = &read_json(&file)["mcpOAuth"];
                    assert_eq!(*mcp, logins(None), "{at}: {}", file.display());
                }
                assert_eq!(stored("home"), Value::Null, "{at}: home follows");
                assert!(!parked_path("work").exists(), "{at}: nothing waits");
            }
        }
    }
}

/// Neither drain gives the store its session's file, because the store was
/// written after both: the later of the two acts stands, whatever the dates say.
#[test]
fn the_last_act_the_watchdogs_saw_stands() {
    let l2 = |expires| Some(login("L2", expires));
    let l3 = |expires| Some(login("L3", expires));
    for (first, last) in [
        (l2(5_000), l3(9_000)),
        (l2(9_000), l3(5_000)),
        (None, l3(5_000)),
        (l2(9_000), None),
    ] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let later = SystemTime::now() + Duration::from_secs(3_600);
        crate::testutil::set_mtime(&store("work"), later);
        let (one, two) = (start("work"), start("work"));
        for (rt, act) in [(&one, &first), (&two, &last)] {
            save_file(rt, &logins(act.as_ref()));
            drain_now(rt);
        }
        drop(one);
        drop(two);
        let want = last.unwrap_or_default();
        assert_eq!(stored("work"), want, "after {first:?}");
        assert_eq!(stored("home"), want, "after {first:?}");
    }
}

/// An account running on a session token, whose two sessions act about one server
/// within a second: the later act stands, though its session's watchdog sees it
/// first and the earlier one is dated later.
#[test]
fn the_last_act_stands_whichever_watchdog_runs_first() {
    let l2 = Some(login("L2", 9_000));
    let l3 = Some(login("L3", 5_000));
    for (first, last) in [(&l2, &l3), (&None, &l3), (&l2, &None)] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old.clone())]);
        let sidecar = static_token("work", &old);
        let (one, two) = (start("work"), start("work"));
        for (rt, act, ago) in [(&one, first, 2), (&two, last, 1)] {
            save_beside_the_rest(rt, &logins(act.as_ref()));
            let saved = SystemTime::now() - Duration::from_secs(ago);
            crate::testutil::set_mtime(&rt.config_dir().join(".credentials.json"), saved);
        }
        drain_now(&two);
        drain_now(&one);
        let want = last.clone().unwrap_or_default();
        assert_eq!(own_file(&one)["mcpOAuth"][SRV], want, "after {first:?}");
        drop(two);
        drop(one);
        assert_eq!(
            read_json(&sidecar)["mcpOAuth"][SRV],
            want,
            "after {first:?}"
        );
        assert_eq!(stored("work"), want, "after {first:?}");
        assert_eq!(stored("home"), want, "after {first:?}");
    }
}

/// A pass that read its sources before a session ended does not put the old
/// login back over the one the session left, though the old one expires later.
#[test]
fn a_pass_that_read_before_a_hand_back_puts_no_old_login_back() {
    let old = logins(Some(&login("L1", 9_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    let stores = crate::claude::mcp_carrier_store_paths();
    let read_before = crate::claude::read_mcp_sources(&stores);
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", 5_000))));
    drop(rt);
    assert_eq!(stored("work"), login("L2", 5_000));
    crate::claude::sync_mcp_pass(&stores, &read_before, true);
    assert_eq!(stored("work"), login("L2", 5_000));
    assert_eq!(stored("home"), login("L2", 5_000));
}

/// A pass drops only the outcome it judged: a login another session handed back
/// while it ran waits on, and lands.
#[test]
fn a_login_handed_back_while_a_pass_runs_waits_on() {
    let _home = accounts(&[("work", logins(Some(&login("L1", 1_000))))]);
    let (first, holder) = (start("work"), start("work"));
    save_file(&first, &logins(Some(&login("L2", 9_000))));
    drop(first);
    let stores = crate::claude::mcp_carrier_store_paths();
    let mut read = crate::claude::read_mcp_sources(&crate::claude::mcp_parked_login_paths());
    read.extend(crate::claude::read_mcp_sources(&stores));
    let state = crate::mcp_sync::SyncState::load();
    let judged = crate::mcp_hand_back::waiting_in(&stores, &read, &state);
    drop(holder);
    assert_eq!(stored("work"), login("L2", 9_000));
    let (last, holder) = (start("work"), start("work"));
    save_file(&last, &logins(Some(&login("L3", 5_000))));
    drop(last);
    assert_eq!(waiting("work"), login("L3", 5_000));
    crate::mcp_hand_back::drop_landed(&stores, &judged, &state);
    assert_eq!(waiting("work"), login("L3", 5_000));
    drop(holder);
    assert_eq!(stored("work"), login("L3", 5_000));
}

/// Two accounts sharing a login each sign in anew, in a session of their own:
/// each keeps the login made on it, however the sessions end, in either order,
/// whatever the dates say and whether a daemon runs its passes meanwhile.
#[test]
fn accounts_that_shared_a_login_each_keep_their_own_sign_in() {
    let news = [login("N", 5_000), login("N", FAR), undated("N")];
    for (order, killed, daemon, drained) in [
        (["work", "home"], false, false, false),
        (["home", "work"], false, true, false),
        (["work", "home"], true, false, false),
        (["home", "work"], true, true, false),
        (["work", "home"], false, true, true),
    ] {
        for expires in &news {
            let at = format!("{order:?}, {killed}, {daemon}, {drained}, {expires}");
            let pass = || {
                if daemon {
                    sync_mcp_logins_once();
                }
            };
            let old = logins(Some(&login("L1", 9_000)));
            let _home = accounts(&[("work", old.clone()), ("home", old)]);
            pass();
            let mut sessions = order.map(|name| (name, Some(start(name))));
            let made = |name: &str| match name {
                "work" => login("L2", 7_000),
                _ => expires.clone(),
            };
            for (name, rt) in &mut sessions {
                let rt = rt.as_ref().expect("running");
                save_own_file(rt, name, &logins(Some(&made(name))));
                if drained {
                    drain_now(rt);
                    pass();
                }
            }
            for (_, rt) in &mut sessions {
                let rt = rt.take().expect("running");
                if killed {
                    kill(rt)
                } else {
                    drop(rt)
                }
                pass();
            }
            gc_stale_runtimes();
            pass();
            for name in order {
                assert_eq!(stored(name), made(name), "{name}: {at}");
                assert!(!parked_path(name).exists(), "{name}: {at}");
            }
        }
    }
}

/// The same where a pass shares one account's sign-in, and then its renewal,
/// before the other's killed session is collected.
#[test]
fn a_login_shared_meanwhile_is_no_act_of_the_account_it_reached() {
    let old = logins(Some(&login("L1", 9_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old)]);
    sync_mcp_logins_once();
    let (work, home) = (start("work"), start("home"));
    save_own_file(&home, "home", &logins(Some(&login("L3", 5_000))));
    kill(home);
    save_file(&work, &logins(Some(&login("L2", 7_000))));
    drain_now(&work);
    sync_mcp_logins_once();
    assert_eq!(stored("home"), login("L2", 7_000), "no session links it");
    save_file(&work, &logins(Some(&login("L4", 8_000))));
    drop(work);
    sync_mcp_logins_once();
    assert_eq!(stored("home"), login("L4", 8_000), "the renewal follows");
    sync_mcp_logins_once();
    gc_stale_runtimes();
    assert_eq!(stored("home"), login("L3", 5_000));
    assert_eq!(stored("work"), login("L4", 8_000));
}

/// A sign-in the store has not taken is gone from what the session's link shows:
/// a file Claude Code saves from that later, without it, signs nobody out.
#[test]
fn a_file_saved_from_a_store_that_lacks_a_waiting_login_is_no_sign_out() {
    let _home = accounts(&[("work", logins(None))]);
    let later = SystemTime::now() + Duration::from_secs(3_600);
    crate::testutil::set_mtime(&store("work"), later);
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", FAR))));
    drain_now(&rt);
    save_file(&rt, &json!({ TICKETS: login("T2", FAR) }));
    drop(rt);
    assert_eq!(stored("work"), login("L2", FAR));
}

/// With no daemon, what a session did reaches a sharing account whose own
/// session ran then and was killed later: its next session starts from it.
#[test]
fn a_sharing_account_follows_once_its_session_was_killed() {
    for act in [Some(login("L2", FAR)), None] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&[("work", old.clone()), ("home", old)]);
        let (rt, holder) = (start("work"), start("home"));
        save_file(&rt, &logins(act.as_ref()));
        drop(rt);
        let want = act.unwrap_or_default();
        assert_eq!(stored("work"), want);
        assert_eq!(stored("home"), login("L1", 1_000), "its session links it");
        end(holder, true);
        let next = start("home");
        assert_eq!(own_file(&next)["mcpOAuth"][SRV], want);
    }
}

fn try_rename(old: &str, new: &str) -> Result<()> {
    let mut config = crate::profile::load_config().expect("config");
    let (old, new) = (ProfileName::from(old), ProfileName::from(new));
    let rotation = RotationGuard::acquire(&old).expect("rotation guard");
    crate::actions::rename_profile(&mut config, &old, &new, &rotation)
}

fn rename(old: &str, new: &str) {
    try_rename(old, new).expect("rename");
}

/// Rename `old` to `new`. With `stops` the first run stops once the directory
/// has moved and nothing names `new` yet, a second one right before the roster
/// is saved, and the next start's cleanup and the daemon's sync run after each.
fn rename_in_steps(home: &HomeSandbox, old: &str, new: &str, stops: bool) {
    if stops {
        let between = || {
            gc_stale_runtimes();
            sync_mcp_logins_once();
        };
        let base_env = home.home().join(".clauth/base-env.json");
        let names_old = json!({ "v": 2, "active": old, "keys": {} });
        fs::write(&base_env, names_old.to_string()).expect("base-env.json");
        let moved = crate::claude::FailBaseEnvSave::new(home);
        try_rename(old, new).expect_err("base-env.json cannot be saved");
        drop(moved);
        between();
        let unsaved = crate::profile::FailAppStateSave::new(home);
        try_rename(old, new).expect_err("the roster cannot be saved");
        drop(unsaved);
        between();
    }
    rename(old, new);
}

/// An account renamed between a session's death and its cleanup still gets the
/// login made in it, also where the tree sits under another account.
#[test]
fn a_dead_sessions_login_follows_its_renamed_account() {
    for renamed in ["work", "job"] {
        let _home = accounts(&[
            ("work", logins(Some(&login("L1", 9_000)))),
            ("job", logins(Some(&login("J1", 9_000)))),
        ]);
        let rt = start("work");
        if renamed == "job" {
            rt.swap().swap_to("job").expect("swap");
        }
        save_own_file(&rt, renamed, &logins(Some(&login("L2", 5_000))));
        kill(rt);
        rename(renamed, "new");
        gc_stale_runtimes();
        assert_eq!(stored("new"), login("L2", 5_000), "{renamed}");
    }
}

/// The account stored nothing as the killed session started, and another session
/// of it signed in and out since: a rename before the cleanup, stopped halfway
/// or not, brings no login back, there or at the account that shared it.
#[test]
fn a_rename_keeps_a_sign_out_made_before_it() {
    for stops in [false, true] {
        let home = accounts(&[("work", logins(None)), ("home", logins(None))]);
        let rt = start("work");
        save_file(&rt, &logins(Some(&login("L2", FAR))));
        kill(rt);
        for act in [Some(login("L1", 9_000)), None] {
            let peer = start("work");
            save_file(&peer, &logins(act.as_ref()));
            drop(peer);
            assert_eq!(stored("home"), act.unwrap_or_default());
        }
        rename_in_steps(&home, "work", "new", stops);
        gc_stale_runtimes();
        sync_mcp_logins_once();
        for name in ["new", "home"] {
            assert_eq!(stored(name), Value::Null, "{name}, stops {stops}");
        }
        assert!(!parked_path("new").exists(), "stops {stops}");
    }
}

/// A pass took one link of a session's chain before the session renewed it and
/// was killed: the newest link reaches every account though one was renamed
/// before the cleanup, the session's own or the one its tree sits under.
#[test]
fn a_rename_keeps_what_a_pass_took_from_a_session() {
    for (first, last) in [("work", "work"), ("job", "work"), ("work", "job")] {
        for stops in [false, true] {
            let at = format!("from {first} to {last}, stops {stops}");
            let old = logins(Some(&login("L1", 1_000)));
            let home = accounts(&[("work", old.clone()), ("home", old.clone()), ("job", old)]);
            let rt = start(first);
            if first != last {
                rt.swap().swap_to(last).expect("swap");
            }
            for link in [login("L1", 1_000), login("L2", 9_000)] {
                save_own_file(&rt, last, &logins(Some(&link)));
                sync_mcp_logins_once();
                assert_eq!(stored("home"), link, "{at}");
            }
            save_own_file(&rt, last, &logins(Some(&login("L3", 5_000))));
            kill(rt);
            rename_in_steps(&home, "work", "new", stops);
            gc_stale_runtimes();
            for name in ["new", "home", "job"] {
                assert_eq!(stored(name), login("L3", 5_000), "{name}, {at}");
            }
        }
    }
}

/// A name the renamed account takes over was another account's before: what the
/// record knew of that one says nothing about this one, though its rows sort
/// after this one's.
#[test]
fn a_rename_onto_a_deleted_accounts_name_takes_none_of_its_sign_outs() {
    let _home = accounts(&[("work", logins(None)), ("zed", logins(None))]);
    let rt = start("work");
    save_file(&rt, &logins(Some(&login("L2", FAR))));
    kill(rt);
    // It links the store of `work`, which so takes no login of `zed`.
    let holder = start("work");
    for act in [Some(login("L1", 9_000)), None] {
        let peer = start("zed");
        save_own_file(&peer, "zed", &logins(act.as_ref()));
        drop(peer);
        assert_eq!(stored("work"), Value::Null);
    }
    drop(holder);
    let gone = ProfileName::from("zed");
    let mut config = crate::profile::load_config().expect("config");
    let rotation = RotationGuard::acquire(&gone).expect("rotation guard");
    let unasked = crate::actions::UnsavedLoginAnswer::Unasked;
    crate::actions::delete_profile(&mut config, &gone, false, &rotation, unasked).expect("delete");
    drop(rotation);
    rename("work", "zed");
    gc_stale_runtimes();
    assert_eq!(stored("zed"), login("L2", FAR));
}

/// A rename that stopped after the directory moved keeps the ended session's
/// tree, says so, and makes no directory of the old name, so running it again
/// succeeds and the account gets the login, stored one before or not.
#[test]
fn a_half_renamed_accounts_session_waits_for_the_rename() {
    for start_login in [Some(login("L1", 9_000)), None] {
        let home = accounts(&[
            ("work", logins(start_login.as_ref())),
            ("job", logins(None)),
        ]);
        let rt = start("work");
        save_file(&rt, &logins(Some(&login("L2", 5_000))));
        kill(rt);
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        rename_in_steps(&home, "work", "new", true);
        drop(capture);
        // The note names the old account at the first stop, the new one after.
        let said = lines.snapshot();
        assert_eq!(said.len(), 2, "a line a cleanup: {said:?}");
        assert!(said[0].contains("'work'") && said[1].contains("'new'"));
        gc_stale_runtimes();
        assert_eq!(stored("new"), login("L2", 5_000));
        assert!(!dir("work").exists());
    }
}

/// Every way to put a session on an account refuses one a rename left halfway
/// and makes no directory of the old name, so running the rename again succeeds.
/// Another account starts meanwhile.
#[test]
fn a_half_renamed_account_takes_no_session() {
    let home = accounts(&[("work", logins(None)), ("job", logins(None))]);
    let unsaved = crate::profile::FailAppStateSave::new(&home);
    try_rename("work", "new").expect_err("the roster cannot be saved");
    drop(unsaved);
    for (sid, first, last) in [
        ("777001-0", "work", None),
        ("777002-0", "job", Some("work")),
        ("777003-0", "work", Some("job")),
    ] {
        let mut row = crate::testutil::live_row(sid, first);
        row.follows_chain = true;
        row.current_member = last.map(str::to_owned);
        crate::live_sessions::register(&row).expect("register the row");
    }
    let work = ProfileName::from("work");
    let start_on = |name: &ProfileName| {
        let profile = Profile::new(name.to_string(), None, None);
        ProfileRuntime::acquire(&profile, Isolation::Shared, &[], false, Launcher::Own)
    };
    for (way, refused) in [
        ("start", start_on(&work).err()),
        (
            "background",
            ProfileRuntime::acquire_background(&work, BackgroundHold::Daemon, &[], None).err(),
        ),
        ("chain probe", unsupported_swap_transport(&work).err()),
        ("background probe", background_copy_host(&work).err()),
        (
            "adopted",
            ProfileRuntime::acquire_adopted("777001-0", &[]).err(),
        ),
        (
            "adopted after a move",
            ProfileRuntime::acquire_adopted("777002-0", &[]).err(),
        ),
        (
            "adopted after a move away",
            ProfileRuntime::acquire_adopted("777003-0", &[]).err(),
        ),
    ] {
        let refused = refused.expect(way);
        assert!(
            refused.is::<crate::actions::HalfRenamed>(),
            "{way}: {refused:#}"
        );
        assert!(!dir("work").exists(), "{way}");
    }
    drop(start("job"));
    rename("work", "new");
    drop(start("new"));
}

/// The same where the rename stops once the start or the move is under way.
#[test]
fn a_rename_that_stops_meanwhile_keeps_the_session_out() {
    for way in ["start", "move"] {
        let _home = accounts(&[("work", logins(None)), ("job", logins(None))]);
        let (from, to) = (dir("work"), dir("new"));
        let stops = move || fs::rename(&from, &to).expect("the directory moves");
        if way == "start" {
            let refused = ProfileRuntime::acquire_synced(
                &ProfileName::from("work"),
                Isolation::Shared,
                &[],
                false,
                Launcher::Own,
                stops,
                |_, _| {},
                || {},
            );
            assert!(refused.is_err(), "{way}");
        } else {
            let rt = start("job");
            save_own_file(&rt, "job", &logins(Some(&login("L2", FAR))));
            // The move saves the session's own file into its store first.
            crate::profile::set_landed_hook(
                &rt.swap().canonical(),
                std::sync::Arc::new(move |_: &Path| stops()),
            );
            rt.swap().swap_to("work").expect("no fault");
            assert_eq!(rt.swap().member(), "job");
        }
        assert!(dir("new").exists() && !dir("work").exists(), "{way}");
        rename("work", "new");
    }
}

/// What only looks like a rename that stopped halfway keeps no tree and makes no
/// directory: an account deleted, one whose delete left its directory behind,
/// and one whose directory is gone beside a codex account's.
#[test]
fn a_session_of_an_account_that_is_gone_is_collected() {
    for gone in ["deleted", "directory left", "directory lost"] {
        let _home = accounts(&[("work", logins(None)), ("job", logins(None))]);
        let rt = start("job");
        rt.swap().swap_to("work").expect("swap");
        save_file(&rt, &logins(Some(&login("L2", FAR))));
        let tree = rt.config_dir().to_path_buf();
        kill(rt);
        if gone != "directory left" {
            fs::remove_dir_all(dir("work")).expect("the directory");
        }
        if gone == "directory lost" {
            crate::testutil::write_codex_roster(&["cx"]);
            fs::create_dir_all(dir("cx")).expect("the codex account");
        } else {
            let mut state = crate::profile::load_app_state().expect("state");
            state.profiles.retain(|name| name.as_str() != "work");
            crate::profile::save_app_state(&state).expect("save state");
        }
        gc_stale_runtimes();
        assert!(!tree.exists(), "{gone}");
        assert_eq!(dir("work").exists(), gone == "directory left", "{gone}");
    }
}

/// An account that stores no Claude login keeps its MCP logins in
/// `mcp-logins.json`: its sessions start from them, and leave there what they
/// signed in to and out of.
#[test]
fn an_account_without_a_store_starts_from_its_parked_logins() {
    for killed in [false, true] {
        for new in [undated("L2"), login("L2", 5_000)] {
            let old = logins(Some(&login("L1", 9_000)));
            let _home = accounts(&[("work", old.clone()), ("home", old.clone())]);
            fs::remove_file(store("work")).expect("no store");
            fs::write(parked_path("work"), json!({ "mcpOAuth": old }).to_string()).expect("parked");
            for act in [Some(new), Some(login("L3", 3_000)), None] {
                let rt = start("work");
                save_beside_the_rest(&rt, &logins(act.as_ref()));
                end(rt, killed);
                let next = start("work");
                assert_eq!(
                    own_file(&next),
                    json!({ "mcpOAuth": logins(act.as_ref()) }),
                    "killed {killed}"
                );
                assert_eq!(stored("home"), act.unwrap_or_default(), "killed {killed}");
            }
        }
    }
}

/// A login signed out of at the account sharing it is not given to the next
/// session of an account that only has it parked.
#[test]
fn a_parked_login_signed_out_of_elsewhere_starts_no_session() {
    let old = logins(Some(&login("L1", 9_000)));
    let _home = accounts(&[("work", old.clone()), ("home", old.clone())]);
    fs::remove_file(store("work")).expect("no store");
    fs::write(parked_path("work"), json!({ "mcpOAuth": old }).to_string()).expect("parked");
    let sharer = start("home");
    save_own_file(&sharer, "home", &logins(None));
    drop(sharer);
    let rt = start("work");
    assert_eq!(own_file(&rt), json!({ "mcpOAuth": logins(None) }));
}

/// An account loses its store while a session of it runs, and the session's
/// file brings one back with a sign-in: putting the parked logins back beside
/// that store's leaves the sign-in, and the other server's login, in place.
#[test]
fn a_parked_block_put_back_takes_no_login_from_the_store() {
    for tick_between in [false, true] {
        let _home = accounts(&[("work", logins(Some(&login("L1", 9_000))))]);
        let rt = start("work");
        let name = ProfileName::from("work");
        let write = |creds: Option<&ClaudeCredentials>| {
            with_state_lock(|held| crate::profile::write_profile_credentials(&name, creds, held))
                .expect("write credentials");
        };
        write(None);
        if tick_between {
            drain_now(&rt);
        }
        save_file(&rt, &logins(Some(&undated("L2"))));
        drain_now(&rt);
        assert_eq!(stored("work"), undated("L2"), "the store is back");
        let refreshed = serde_json::from_value(credentials("again", &json!({}))).expect("creds");
        write(Some(&refreshed));
        drop(rt);
        assert_eq!(
            read_json(&store("work"))["mcpOAuth"],
            logins(Some(&undated("L2"))),
            "tick between {tick_between}"
        );
    }
}

/// A login waits for its account's last session while the account sharing it
/// moves on to a newer link of its chain: the older one replaces it nowhere.
#[test]
fn a_waiting_login_a_sharing_account_renewed_stays_behind() {
    for order in [["home", "work"], ["work", "home"]] {
        let old = logins(Some(&login("L1", 1_000)));
        let _home = accounts(&order.map(|name| (name, old.clone())));
        let (first, second) = (start("work"), start("work"));
        save_file(&first, &logins(Some(&login("L2", FAR))));
        drop(first);
        assert_eq!(waiting("work"), login("L2", FAR));
        let sharer = start("home");
        assert_eq!(own_file(&sharer)["mcpOAuth"][SRV], login("L2", FAR));
        save_own_file(&sharer, "home", &logins(Some(&login("L3", 5_000))));
        drop(sharer);
        sync_mcp_logins_once();
        drop(second);
        assert_eq!(stored("work"), login("L3", 5_000), "{order:?}");
        assert_eq!(stored("home"), login("L3", 5_000), "{order:?}");
    }
}

/// The same endings where the session's own copy is its per-session Keychain
/// item, over the in-memory Keychain.
#[cfg(target_os = "macos")]
mod items {
    use super::*;
    use crate::keychain::fake::FakeKeychain;
    use crate::keychain::{census_namespaced_items, keychain_service_for_config_dir};
    use std::sync::Arc;

    fn service(rt: &ProfileRuntime) -> String {
        keychain_service_for_config_dir(rt.config_dir()).expect("service")
    }

    /// The session's Claude Code saves `mcp` into its item.
    fn save_item(keychain: &FakeKeychain, rt: &ProfileRuntime, name: &str, mcp: &Value) {
        keychain.save_session_item(&service(rt), &credentials(name, mcp));
    }

    fn item_login(keychain: &FakeKeychain, rt: &ProfileRuntime) -> Value {
        let raw = keychain.session_item(&service(rt)).expect("an item");
        serde_json::from_str::<Value>(&raw).expect("json")["mcpOAuth"][SRV].clone()
    }

    /// The item twin of the file test above, and the item a normal exit leaves
    /// is collected by the census.
    #[test]
    fn a_sign_in_saved_in_the_item_reaches_the_account() {
        for killed in [false, true] {
            let old = json!({ SRV: login("L1", 1_000) });
            let _home = accounts(&[
                ("work", old.clone()),
                ("home", old),
                ("other", json!({ SRV: login("O1", 2_000) })),
            ]);
            let keychain = FakeKeychain::arm(None);
            let lines = crate::logline::LogLines::new();
            let capture = lines.capture_here();
            let other = bytes("other");
            let rt = start("work");
            assert_eq!(item_login(&keychain, &rt), login("L1", 1_000));
            let service = service(&rt);
            save_item(&keychain, &rt, "work", &json!({ SRV: login("L2", FAR) }));

            end(rt, killed);
            if !killed {
                census_namespaced_items();
            }

            assert_eq!(stored("work"), login("L2", FAR), "killed {killed}");
            assert_eq!(stored("home"), login("L2", FAR), "killed {killed}");
            assert_eq!(bytes("other"), other, "killed {killed}");
            assert!(!parked_path("work").exists(), "killed {killed}");
            assert_eq!(keychain.session_item(&service), None, "killed {killed}");
            let next = start("work");
            assert_eq!(item_login(&keychain, &next), login("L2", FAR));
            drop(capture);
            let log = lines.snapshot().join("\n");
            for token in ["at-L", "rt-L", "at-O", "rt-O", "at-work", "rt-work"] {
                assert!(!log.contains(token), "a token in the log: {log}");
            }
        }
    }

    /// A session on a static token starts with no item; the one Claude Code
    /// makes for the sign-in is owned by no row, and its login still goes back.
    #[test]
    fn an_item_claude_code_made_itself_is_handed_back() {
        for killed in [false, true] {
            let old = json!({ SRV: login("L1", 1_000) });
            let _home = accounts(&[("work", old.clone())]);
            let sidecar = static_token("work", &old);
            let keychain = FakeKeychain::arm(None);
            let rt = start("work");
            let service = service(&rt);
            assert_eq!(keychain.session_item(&service), None);
            save_item(&keychain, &rt, "x", &json!({ SRV: login("L2", FAR) }));
            if killed {
                kill(rt);
                gc_stale_runtimes();
                assert_eq!(keychain.session_item(&service), None, "collected");
            } else {
                drop(rt);
            }
            assert_eq!(read_json(&sidecar)["mcpOAuth"][SRV], login("L2", FAR));
            assert_eq!(stored("work"), login("L2", FAR), "killed {killed}");
        }
    }

    /// The table over the item, where another session's login or sign-out
    /// reaches its account only as that session ends.
    #[test]
    fn what_changed_since_the_take_over_decides() {
        let keychain = FakeKeychain::arm(None);
        let own = cases().into_iter().filter(|case| !case.files_only);
        let save = |rt: &ProfileRuntime, mcp: &Value| save_item(&keychain, rt, "work", mcp);
        run_cases(false, own, save, |rt| {
            crate::keychain::read_config_dir_item(rt.config_dir())
                .expect("read")
                .expect("an item")
        });
    }

    #[test]
    fn a_sign_out_stands_whichever_session_ends_first() {
        let keychain = FakeKeychain::arm(None);
        a_sign_out_stands(|rt, mcp| save_item(&keychain, rt, "work", mcp));
    }

    #[test]
    fn every_account_gets_the_newest_link_of_a_chain() {
        let keychain = FakeKeychain::arm(None);
        the_newest_link_reaches_everyone(|rt, mcp| save_item(&keychain, rt, "work", mcp));
    }

    /// An item the exit could not read, made by Claude Code itself so no row
    /// owned it, outlives a start-up check that cannot read it either; the one
    /// that can hands it back, to the account the session had moved to.
    #[test]
    fn an_item_unread_at_the_exit_is_handed_back_by_the_census() {
        let _home = accounts(&[
            ("work", json!({ SRV: login("L1", 1_000) })),
            ("job", json!({ SRV: login("J1", 1_000) })),
        ]);
        let keychain = FakeKeychain::arm(None);
        let rt = start("work");
        rt.swap().swap_to("job").expect("swap");
        save_item(&keychain, &rt, "job", &json!({ SRV: login("L2", FAR) }));
        let service = service(&rt);
        namespaced_keychain_ledger::retire(&service).expect("no row");
        keychain.lock_reads();
        drop(rt);
        census_namespaced_items();
        assert!(keychain.session_item(&service).is_some(), "still there");
        keychain.unlock_reads();

        census_namespaced_items();
        assert_eq!(stored("job"), login("L2", FAR));
        assert_eq!(stored("work"), login("L1", 1_000));
        assert_eq!(keychain.session_item(&service), None);
    }

    /// An item its session's exit handed back is only deleted later: once the
    /// user signed out of that login and in again, it does not come back out of
    /// the item over the new one, though it expires later.
    #[test]
    fn a_handed_back_item_is_not_handed_back_twice() {
        let _home = accounts(&[("work", json!({ SRV: login("L1", 1_000) }))]);
        let keychain = FakeKeychain::arm(None);
        let rt = start("work");
        save_item(&keychain, &rt, "work", &json!({ SRV: login("L2", FAR) }));
        let service = service(&rt);
        drop(rt);
        assert_eq!(stored("work"), login("L2", FAR));
        fs::write(store("work"), credentials("work", &json!({})).to_string()).expect("sign out");
        sync_mcp_logins_once();
        let new = json!({ SRV: login("L3", 5_000) });
        fs::write(store("work"), credentials("work", &new).to_string()).expect("sign in");
        sync_mcp_logins_once();

        census_namespaced_items();
        assert_eq!(keychain.session_item(&service), None, "collected");
        assert_eq!(stored("work"), login("L3", 5_000));
        assert!(!parked_path("work").exists());
    }

    /// The item an ended session signed out in is only deleted later, by a check
    /// that runs once the next session is up: what that session signs in to
    /// stays.
    #[test]
    fn an_ended_sessions_sign_out_spares_the_next_ones_sign_in() {
        let _home = accounts(&[("work", logins(Some(&login("L1", 1_000))))]);
        let keychain = FakeKeychain::arm(None);
        let first = start("work");
        save_item(&keychain, &first, "work", &logins(None));
        drop(first);
        assert_eq!(stored("work"), Value::Null);
        let next = start("work");
        census_namespaced_items();
        save_item(&keychain, &next, "work", &logins(Some(&login("L2", 5_000))));
        drop(next);
        assert_eq!(stored("work"), login("L2", 5_000));
    }

    /// Logins that cannot be saved keep the item, at the exit, in the cleanup
    /// and in the start-up check alike, until they can.
    #[test]
    fn an_item_whose_logins_cannot_be_saved_stays() {
        for ending in ["exit", "killed"] {
            let _home = accounts(&[("work", json!({ SRV: login("L1", 1_000) }))]);
            let keychain = FakeKeychain::arm(None);
            let rt = start("work");
            save_item(&keychain, &rt, "work", &json!({ SRV: login("L2", FAR) }));
            let service = service(&rt);
            fs::create_dir_all(parked_path("work")).expect("a dir no login can be written over");
            if ending == "exit" {
                // As one Claude Code made itself: only the tree leads to it.
                namespaced_keychain_ledger::retire(&service).expect("no row");
                drop(rt);
            } else {
                kill(rt);
            }

            gc_stale_runtimes();
            census_namespaced_items();
            assert!(keychain.session_item(&service).is_some(), "{ending}");
            assert_eq!(stored("work"), login("L1", 1_000), "{ending}");

            fs::remove_dir(parked_path("work")).expect("the fault clears");
            gc_stale_runtimes();
            census_namespaced_items();
            assert_eq!(stored("work"), login("L2", FAR), "{ending}");
            assert_eq!(keychain.session_item(&service), None, "{ending}");
        }
    }

    /// A check that waited so long that its in-flight record went stale saves the
    /// login it read, and leaves the item a new session of the same tree wrote
    /// meanwhile.
    #[test]
    fn a_check_that_waited_spares_the_item_a_new_session_wrote() {
        let _home = accounts(&[("work", logins(Some(&login("L1", 9_000))))]);
        let keychain = Arc::new(FakeKeychain::arm(None));
        let rt = start("work");
        let service = service(&rt);
        save_item(&keychain, &rt, "work", &logins(Some(&login("L2", 5_000))));
        keychain.lock_reads();
        drop(rt);
        keychain.unlock_reads();

        let new = credentials("work", &logins(Some(&login("L3", 7_000))));
        let record = namespaced_keychain_ledger::in_flight_path().expect("path");
        // The save of the login the check read stands in for the wait before it.
        crate::profile::set_landed_hook(&parked_path("work"), {
            let (keychain, service, new) = (Arc::clone(&keychain), service.clone(), new.clone());
            Arc::new(move |_: &Path| {
                let stale = json!({ "deletes": [{ "service": service, "stamp_secs": 1 }] });
                fs::write(&record, stale.to_string()).expect("the wait");
                namespaced_keychain_ledger::record_with(
                    &service,
                    &ProfileName::from("work"),
                    &SessionId::for_test("818-1"),
                    namespaced_keychain_ledger::save,
                )
                .expect("a stale record refuses no session");
                keychain.save_session_item(&service, &new);
            })
        });
        census_namespaced_items();

        assert_eq!(stored("work"), login("L2", 5_000));
        let kept = keychain.session_item(&service).expect("the new item");
        assert_eq!(serde_json::from_str::<Value>(&kept).expect("json"), new);
    }

    /// A sign-in on the account a session moved to, with the daemon's pass
    /// running before and after the move: the account it left keeps its login.
    #[test]
    fn a_sign_in_after_a_move_is_not_the_old_accounts() {
        let _home = accounts(&[
            ("work", json!({ SRV: login("L1", 1_000) })),
            ("job", json!({ SRV: login("J1", 1_000) })),
        ]);
        let keychain = FakeKeychain::arm(None);
        let rt = start("work");
        sync_mcp_logins_once();
        rt.swap().swap_to("job").expect("swap");
        assert_eq!(item_login(&keychain, &rt), login("J1", 1_000));
        save_item(&keychain, &rt, "job", &json!({ SRV: login("L2", FAR) }));
        sync_mcp_logins_once();
        assert_eq!(stored("work"), login("L1", 1_000), "while it runs");
        assert_eq!(stored("job"), login("J1", 1_000), "while it runs");

        drop(rt);
        assert_eq!(stored("job"), login("L2", FAR));
        assert_eq!(stored("work"), login("L1", 1_000));
    }

    /// A sign-in the session made before it moved belongs to the account it left
    /// then: the move writes the next account's logins over the item.
    #[test]
    fn a_sign_in_before_a_move_stays_with_the_account_it_was_made_on() {
        let _home = accounts(&[
            ("work", json!({ SRV: login("L1", 9_000) })),
            ("job", json!({ SRV: login("J1", 1_000) })),
        ]);
        let keychain = FakeKeychain::arm(None);
        let rt = start("work");
        save_item(&keychain, &rt, "work", &json!({ SRV: login("L2", 5_000) }));
        rt.swap().swap_to("job").expect("swap");
        drop(rt);
        assert_eq!(stored("work"), login("L2", 5_000));
        assert_eq!(stored("job"), login("J1", 1_000));
    }

    /// A session moved to an account with no login of the server still holds the
    /// one it took over, or signed in to since: signing out of it there signs out
    /// the account it came from and the one sharing it.
    #[test]
    fn a_sign_out_after_a_move_reaches_the_account_the_login_came_from() {
        for signed_in in [false, true] {
            for killed in [false, true] {
                let old = logins(Some(&login("L1", 9_000)));
                let _home =
                    accounts(&[("job", logins(None)), ("work", old.clone()), ("home", old)]);
                let keychain = FakeKeychain::arm(None);
                let rt = start("work");
                let mut carried = login("L1", 9_000);
                if signed_in {
                    carried = login("L2", 5_000);
                    save_item(&keychain, &rt, "work", &logins(Some(&carried)));
                }
                rt.swap().swap_to("job").expect("swap");
                assert_eq!(item_login(&keychain, &rt), carried);
                assert_eq!(stored("job"), Value::Null);
                save_item(&keychain, &rt, "job", &logins(None));
                end(rt, killed);
                for name in ["work", "home", "job"] {
                    let at = format!("{name}, signed in {signed_in}, killed {killed}");
                    assert_eq!(stored(name), Value::Null, "{at}");
                }
            }
        }
    }

    /// The item of a session killed before its account was renamed goes back to
    /// that account, also where the Keychain was locked until after the rename.
    #[test]
    fn a_dead_sessions_item_follows_its_renamed_account() {
        for locked in [false, true] {
            let _home = accounts(&[("work", logins(Some(&login("L1", 9_000))))]);
            let keychain = FakeKeychain::arm(None);
            let rt = start("work");
            let service = service(&rt);
            save_item(&keychain, &rt, "work", &logins(Some(&login("L2", 5_000))));
            kill(rt);
            if locked {
                keychain.lock_reads();
            }
            rename("work", "new");
            keychain.unlock_reads();
            gc_stale_runtimes();
            census_namespaced_items();
            assert_eq!(stored("new"), login("L2", 5_000), "locked {locked}");
            assert_eq!(keychain.session_item(&service), None, "locked {locked}");
        }
    }

    /// An item the rename's own collection could not read, whose account a rename
    /// left halfway, stays through each start-up check, which says why, until the
    /// rename ran again.
    #[test]
    fn a_half_renamed_accounts_item_waits_for_the_rename() {
        let home = accounts(&[("work", logins(Some(&login("L1", 9_000))))]);
        let keychain = FakeKeychain::arm(None);
        let rt = start("work");
        let service = service(&rt);
        save_item(&keychain, &rt, "work", &logins(Some(&login("L2", 5_000))));
        kill(rt);
        keychain.lock_reads();
        let unsaved = crate::profile::FailAppStateSave::new(&home);
        try_rename("work", "new").expect_err("the roster cannot be saved");
        drop(unsaved);
        keychain.unlock_reads();
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        census_namespaced_items();
        drop(capture);
        let said = lines.snapshot();
        assert!(said.iter().any(|line| line.contains("'new'")), "{said:?}");
        assert!(keychain.session_item(&service).is_some(), "still there");
        rename("work", "new");
        census_namespaced_items();
        assert_eq!(stored("new"), login("L2", 5_000));
        assert_eq!(keychain.session_item(&service), None);
    }
}
