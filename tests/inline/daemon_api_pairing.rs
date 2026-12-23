//! Pairing codes: their shape, the locked redemption behind `POST
//! /api/v1/pair`, and the `pair` wait. All disk state sits in a
//! [`HomeSandbox`].

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

use std::net::SocketAddr;

use crate::daemon::api::http::{Request, Response};
use crate::daemon::api::routes::{ApiContext, handle};
use crate::testutil::HomeSandbox;

fn name(raw: &str) -> DeviceName {
    DeviceName::parse(raw).expect("a valid device name")
}

fn peer() -> SocketAddr {
    SocketAddr::from(([192, 0, 2, 7], 50_000))
}

fn ctx() -> std::sync::Arc<ApiContext> {
    let config = std::sync::Arc::new(crate::lockorder::RankedMutex::new(
        crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        },
    ));
    ApiContext::for_tests(
        config,
        clauth_dir().expect("dir").join("status.json"),
        None,
        crate::daemon::api::panes::absent_probe(),
    )
}

fn post_pair(ctx: &ApiContext, body: &str) -> Response {
    handle(
        ctx,
        &Request {
            method: "POST".to_string(),
            path: "/api/v1/pair".to_string(),
            query: String::new(),
            bearer: None,
            authorization_seen: false,
            if_none_match: None,
            body: body.as_bytes().to_vec(),
            unread: None,
            keep_alive: true,
            ws: Default::default(),
            cross_origin: Default::default(),
            content_type: crate::daemon::api::http::SoloHeader::One("application/json".to_string()),
        },
        peer(),
    )
    .response
}

/// The body a device posts, carrying the code the way a person reads it off
/// the screen.
fn pair_body(code: &Code) -> String {
    serde_json::json!({ "code": code.to_string() }).to_string()
}

fn body_json(resp: &Response) -> serde_json::Value {
    serde_json::from_slice(&resp.body).expect("a json body")
}

fn live_pairing() -> Option<PairingFile> {
    read_pairing(&pairing_path().expect("path")).expect("read")
}

/// A well-formed code that is not `code`.
fn wrong_code(code: &Code) -> Code {
    Code(
        if code.0 == "00000000" {
            "11111111"
        } else {
            "00000000"
        }
        .to_string(),
    )
}

fn paired(redeemed: &Redeemed) -> bool {
    matches!(redeemed, Redeemed::Paired { .. })
}

// ── the code ────────────────────────────────────────────────────────────────

#[test]
fn the_alphabet_is_crockford_base32() {
    assert_eq!(ALPHABET, b"0123456789ABCDEFGHJKMNPQRSTVWXYZ");
    let unique: std::collections::BTreeSet<&u8> = ALPHABET.iter().collect();
    assert_eq!(unique.len(), 32);
    for excluded in *b"ILOU" {
        assert!(!ALPHABET.contains(&excluded), "{}", char::from(excluded));
    }
}

/// All 40 bits reach the code, five to a character: the low bits pick the last
/// character, the high bits the first, and nothing past bit 40 leaks in.
#[test]
fn a_code_spells_forty_bits_five_to_a_character() {
    for (bits, spelled) in [
        (0, "00000000"),
        (1, "00000001"),
        (31, "0000000Z"),
        (32, "00000010"),
        (31 << 35, "Z0000000"),
        ((1 << 40) - 1, "ZZZZZZZZ"),
        (1 << 40, "00000000"),
    ] {
        assert_eq!(Code::from_bits(bits).0, spelled, "{bits:#x}");
    }
}

/// Every position varies across codes the CSPRNG drew. A generator that fed
/// fewer than 40 bits would pin its top characters, and 256 draws leave a
/// uniform one no realistic chance of repeating a character at any position.
#[test]
fn generated_codes_use_the_alphabet_and_vary_at_every_position() {
    let codes: Vec<Code> = (0..256)
        .map(|_| Code::generate().expect("generate"))
        .collect();
    for code in &codes {
        assert_eq!(code.0.len(), 8);
        assert!(code.0.bytes().all(|b| ALPHABET.contains(&b)), "{}", code.0);
    }
    for position in 0..8 {
        let seen: std::collections::BTreeSet<u8> = codes
            .iter()
            .map(|code| code.0.as_bytes()[position])
            .collect();
        assert!(
            seen.len() > 1,
            "position {position} never varied across 256 codes"
        );
    }
}

#[test]
fn a_code_shows_as_two_fours_and_reads_back() {
    let code = Code("ABCD2345".to_string());
    assert_eq!(code.to_string(), "ABCD-2345");
    assert!(Code::normalize(&code.to_string()) == Some(code));
}

#[test]
fn normalization_folds_case_separators_and_look_alikes() {
    for (typed, canonical) in [
        ("abcd-efgh", "ABCDEFGH"),
        (" ab cd\tef-gh\n", "ABCDEFGH"),
        ("--ABCD--EFGH--", "ABCDEFGH"),
        ("0OoI1iLl", "00011111"),
        ("zzzz-zzzz", "ZZZZZZZZ"),
    ] {
        let normalized = Code::normalize(typed).map(|code| code.0);
        assert_eq!(normalized.as_deref(), Some(canonical), "{typed:?}");
    }
    // Every alphabet character reads as itself in either case: a look-alike
    // fold on any of them would leave every code holding it unredeemable.
    for chunk in ALPHABET.chunks(CODE_LEN) {
        let canonical = std::str::from_utf8(chunk).expect("the alphabet is ascii");
        for typed in [canonical.to_string(), canonical.to_ascii_lowercase()] {
            let normalized = Code::normalize(&typed).map(|code| code.0);
            assert_eq!(normalized.as_deref(), Some(canonical), "{typed:?}");
        }
    }
}

#[test]
fn normalization_refuses_what_cannot_be_a_code() {
    for typed in [
        "",
        "----",
        "ABCDEFG",
        "ABCDEFGHJ",
        "ABCDEFGU",
        "ABCDEFG!",
        "ABCDEFGÅ",
        "ABCDEFG\u{ff21}",
    ] {
        assert!(
            Code::normalize(typed).is_none(),
            "{typed:?} must not be a code"
        );
    }
}

#[test]
fn a_code_and_a_redemption_never_format_their_secret() {
    let code = Code("ABCD2345".to_string());
    assert_eq!(format!("{code:?}"), "Code(<redacted>)");
    let redeemed = Redeemed::Paired {
        name: "phone".to_string(),
        tier: Tier::View,
        token: "secret-token-bytes".to_string(),
    };
    assert!(!format!("{redeemed:?}").contains("secret-token-bytes"));
}

// ── the pairing file ────────────────────────────────────────────────────────

/// Unix-only for the modes: Windows has none, and `atomic_write_600` writes
/// plainly there.
#[cfg(unix)]
#[test]
fn the_pairing_file_is_owner_only_and_holds_no_code() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let body = std::fs::read_to_string(pairing_path().expect("path")).expect("read");
    assert!(
        !body.contains(&pending.code().0) && !body.contains(&pending.code().to_string()),
        "the code itself never reaches the disk"
    );
    let live = live_pairing().expect("live");
    assert_eq!(
        (live.name.as_str(), &live.tier, live.attempts_left),
        ("phone", &Tier::View, CODE_ATTEMPTS)
    );
    let loose = crate::testutil::owner_only_violations(&clauth_dir().expect("dir"));
    assert!(loose.is_empty(), "loose: {loose:#?}");
}

#[test]
fn pairing_refuses_a_name_a_device_holds() {
    let _home = HomeSandbox::new();
    devices::add(&name("phone"), Tier::View, false).expect("add");
    let Err(err) = begin(&name("PHONE"), Tier::View, false) else {
        panic!("the name is taken");
    };
    assert_eq!(
        err.to_string(),
        "a device named 'phone' already exists; revoke it first: clauth devices revoke phone"
    );
    assert!(live_pairing().is_none(), "a refused pair mints no code");
}

/// A live code holds its name: an `add` under it would make the redemption
/// fail and its waiter read the added device as its own success.
#[test]
fn a_waiting_code_holds_its_name_against_add() {
    let _home = HomeSandbox::new();
    let _pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let err =
        devices::add(&name("Phone"), Tier::Control, false).expect_err("the code holds the name");
    assert_eq!(
        err.to_string(),
        "a pairing code for 'phone' is waiting to be entered; let it finish or pick another name"
    );
}

#[test]
fn an_expired_code_holds_no_name() {
    let _home = HomeSandbox::new();
    begin_at(
        &name("phone"),
        Tier::View,
        false,
        now_epoch_secs() - CODE_TTL_SECS,
    )
    .expect("begin");
    devices::add(&name("phone"), Tier::View, false).expect("an expired code blocks nothing");
}

// ── redemption ──────────────────────────────────────────────────────────────

#[test]
fn the_right_code_mints_a_device_with_the_pairings_tier() {
    for tier in [Tier::View, Tier::Control] {
        let _home = HomeSandbox::new();
        let pending = begin(&name("phone"), tier.clone(), false).expect("begin");
        let Redeemed::Paired {
            name: minted_name,
            tier: minted_tier,
            token,
        } = redeem(pending.code()).expect("redeem")
        else {
            panic!("the right code must pair");
        };
        assert_eq!((minted_name.as_str(), &minted_tier), ("phone", &tier));
        let device = devices::authenticate(Some(&token))
            .expect("read")
            .expect("the minted token verifies");
        assert_eq!(
            (device.name.as_str(), &device.tier, &device.joined),
            ("phone", &tier, &devices::Joined::Pair)
        );
        assert!(live_pairing().is_none(), "a redeemed code is gone");
    }
}

#[test]
fn a_wrong_code_is_refused_and_costs_one_attempt() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    assert!(!paired(
        &redeem(&wrong_code(pending.code())).expect("redeem")
    ));
    assert_eq!(
        live_pairing().expect("still live").attempts_left,
        CODE_ATTEMPTS - 1
    );
    assert!(
        paired(&redeem(pending.code()).expect("redeem")),
        "a typo does not spend the code"
    );
}

/// PA-1: the fifth wrong try deletes the code, so an online guesser gets five
/// tries at 40 bits, and the burn is said once in the log.
#[test]
fn the_fifth_wrong_try_burns_the_code() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let wrong = wrong_code(pending.code());
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();

    for left in (1..CODE_ATTEMPTS).rev() {
        assert!(!paired(&redeem(&wrong).expect("redeem")));
        assert_eq!(live_pairing().expect("live").attempts_left, left);
    }
    assert!(!paired(&redeem(&wrong).expect("redeem")));
    assert!(
        live_pairing().is_none(),
        "the fifth wrong try deletes the code"
    );
    assert!(
        !paired(&redeem(pending.code()).expect("redeem")),
        "a burned code redeems nothing, the right one included"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_none()
    );
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth api: the pairing code for 'phone' was dropped after 5 wrong tries".to_string()
        ]
    );
}

/// PA-4: the code is live for the ruling's 5 minutes and not a second past
/// them, and the attempt that finds it dead deletes it. The 300 is spelled out
/// because every other test derives its expiry from `CODE_TTL_SECS`.
#[test]
fn a_code_redeems_until_its_expiry_and_not_at_it() {
    let _home = HomeSandbox::new();
    let t0 = 1_800_000_000;
    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    assert_eq!(
        (pending.expires_at, live_pairing().expect("live").expires_at),
        (t0 + 300, epoch_secs_to_iso(t0 + 300)),
        "a code expires 300 seconds after its mint"
    );
    assert!(
        !paired(&redeem_at(pending.code(), t0 + 300).expect("redeem")),
        "at the expiry instant the code is dead"
    );
    assert!(
        live_pairing().is_none(),
        "the attempt that found it expired deleted it"
    );

    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    assert!(
        paired(&redeem_at(pending.code(), t0 + 299).expect("redeem")),
        "one second before, it pairs"
    );
}

/// PA-2: a code pairs once.
#[test]
fn a_redeemed_code_is_refused_the_second_time() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    assert!(paired(&redeem(pending.code()).expect("first")));
    assert!(!paired(&redeem(pending.code()).expect("second")));
    assert_eq!(devices::read_store().expect("read").devices.len(), 1);
}

/// With no code waiting, a redemption answers without the state flock, so an
/// unpaired peer cannot take the cross-process lock at will.
#[test]
fn with_no_code_waiting_a_redemption_takes_no_lock() {
    let _home = HomeSandbox::new();
    let before = crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get);
    assert!(!paired(
        &redeem(&Code("ABCD2345".to_string())).expect("redeem")
    ));
    assert_eq!(
        crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get),
        before
    );
}

#[test]
fn with_no_code_live_a_redemption_is_refused() {
    let _home = HomeSandbox::new();
    assert!(!paired(
        &redeem(&Code("ABCD2345".to_string())).expect("redeem")
    ));
}

/// The ordering: the device list reaches the disk before the code goes, so a
/// write that fails leaves the code to redeem again.
#[test]
fn a_failed_store_write_leaves_the_code_live() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    devices::fail_next_write();
    let err = redeem(pending.code()).expect_err("the injected write failure propagates");
    assert!(
        format!("{err:#}").contains("injected failure writing the device list"),
        "{err:#}"
    );
    let live = live_pairing().expect("the code must survive a write that did not land");
    assert_eq!(
        live.attempts_left, CODE_ATTEMPTS,
        "the right code cost nothing"
    );
    assert!(paired(&redeem(pending.code()).expect("retry")));
}

/// The strict flush after the store write is what stands between the list and
/// the code's deletion: a directory sync that fails fails the redemption, and
/// `pairing.json` stays. The store's bytes have landed by then, so a retry
/// finds the name taken and mints nothing; the code's survival is what this
/// holds.
#[cfg(unix)]
#[test]
fn a_failed_directory_sync_leaves_the_code_live() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let dir = clauth_dir().expect("dir");
    if std::fs::metadata(&dir).expect("stat").uid() == 0 {
        eprintln!("SKIPPING: running as root, which can read any directory");
        return;
    }
    let mode = std::fs::metadata(&dir).expect("mode").permissions();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).expect("drop read");
    let redeemed = redeem(pending.code());
    std::fs::set_permissions(&dir, mode).expect("restore");
    let err = redeemed.expect_err("the directory sync's failure propagates");
    assert!(format!("{err:#}").contains("failed to flush"), "{err:#}");
    let live = live_pairing().expect("the code must survive a store write that did not land");
    assert_eq!(
        live.attempts_left, CODE_ATTEMPTS,
        "the right code cost nothing"
    );
}

/// A pending-code delete that fails after the mint still answers 201 with the
/// device on disk and its token, and the failed delete reaches the daemon log.
/// The leftover code file stays on disk beside the device row.
#[test]
fn a_failed_code_delete_after_the_mint_still_answers_201() {
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();

    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let resp = post_pair(&ctx, &pair_body(pending.code()));
    drop(capture);

    assert_eq!(
        resp.status, 201,
        "the mint answers even when its code delete fails"
    );
    let body = body_json(&resp);
    let token = body["token"].as_str().expect("the 201 carries the token");
    let found = devices::authenticate(Some(token))
        .expect("read")
        .expect("the minted token authenticates");
    assert_eq!((found.name.as_str(), &found.tier), ("phone", &Tier::View));
    // The line states only the failure and its error, and is pinned whole. The
    // route's own success line is not this message.
    let logged: Vec<String> = lines
        .snapshot()
        .into_iter()
        .filter(|line| line.starts_with("clauth api: the pairing code for 'phone'"))
        .collect();
    assert_eq!(
        logged,
        vec![format!(
            "clauth api: the pairing code for 'phone' minted its device but could not be \
             deleted: {}",
            logged_delete_failure()
        )],
        "the failed delete is logged"
    );
}

/// The injected delete failure as a log line carries it: the log bounds an
/// error's length, and a long temp path (Windows CI's) passes that bound.
fn logged_delete_failure() -> String {
    sanitize_for_log(&format!(
        "failed to delete {}: injected failure deleting the pairing code",
        pairing_path().expect("path").display()
    ))
}

/// The same failed delete on the name-taken refusal logs that refusal's own
/// path: nothing minted, so the line must not claim a redemption. The refusal
/// line comes first, the leftover file second.
#[test]
fn a_code_whose_name_was_taken_logs_its_failed_delete_as_a_refusal() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    devices::seed_for_tests(
        "phone",
        Tier::View,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )
    .expect("seed");
    fail_next_discard();
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();

    assert!(!paired(&redeem(pending.code()).expect("redeem")));

    let logged: Vec<String> = lines
        .snapshot()
        .into_iter()
        .filter(|line| line.starts_with("clauth api: the pairing code for 'phone'"))
        .collect();
    assert_eq!(
        logged,
        vec![
            "clauth api: the pairing code for 'phone' was refused: a device took that name first"
                .to_string(),
            format!(
                "clauth api: the pairing code for 'phone' could not be deleted after a device \
                 took its name: {}",
                logged_delete_failure()
            ),
        ],
        "the failed delete is logged as the refusal it followed"
    );
}

/// A HOME path holding a newline reaches each failed-delete log line through
/// `POST /api/v1/pair`, and each line flattens it to one line. Unix only: a
/// Windows file name cannot hold a control byte.
#[cfg(unix)]
#[test]
fn a_control_byte_in_the_home_path_is_flattened_in_each_delete_failure_line() {
    let _home = HomeSandbox::new();
    let parent = tempfile::tempdir_in("/tmp").expect("parent");
    let weird = parent.path().join("x\nclauth api: forged line");
    std::fs::create_dir_all(&weird).expect("home");
    crate::profile::mkdir_700(&weird.join(".clauth")).expect("clauth dir");
    crate::profile::set_home_override(weird);
    let ctx = ctx();
    let flat_error = format!(
        "failed to delete {}: injected failure deleting the pairing code",
        pairing_path().expect("path").display()
    )
    .replace('\n', " ");

    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let resp = post_pair(&ctx, &pair_body(pending.code()));
    drop(capture);
    assert_eq!(
        resp.status, 201,
        "the mint answers despite the failed delete"
    );
    let logged: Vec<String> = lines
        .snapshot()
        .into_iter()
        .filter(|line| line.starts_with("clauth api: the pairing code for 'phone'"))
        .collect();
    assert_eq!(
        logged,
        vec![format!(
            "clauth api: the pairing code for 'phone' minted its device but could not be \
             deleted: {flat_error}"
        )],
        "the minted line is one flattened line"
    );

    let pending = begin(&name("tablet"), Tier::View, false).expect("begin");
    devices::seed_for_tests(
        "tablet",
        Tier::View,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )
    .expect("seed");
    fail_next_discard();
    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    assert_eq!(post_pair(&ctx, &pair_body(pending.code())).status, 403);
    drop(capture);
    let logged: Vec<String> = lines
        .snapshot()
        .into_iter()
        .filter(|line| line.starts_with("clauth api: the pairing code for 'tablet'"))
        .collect();
    assert_eq!(
        logged,
        vec![
            "clauth api: the pairing code for 'tablet' was refused: a device took that name first"
                .to_string(),
            format!(
                "clauth api: the pairing code for 'tablet' could not be deleted after a device \
                 took its name: {flat_error}"
            ),
        ],
        "the name-taken line is one flattened line"
    );
}

/// A pending-code delete that fails after the mint leaves both the device and
/// the code file on disk: the wait must end at once saying what paired, not sit
/// out the leftover code and then call it expired — the remedy that line offers
/// is refused by then (the name is taken).
#[test]
fn a_failed_code_delete_after_the_mint_ends_the_wait_paired() {
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert_eq!(
        post_pair(&ctx, &pair_body(pending.code())).status,
        201,
        "the mint answers even when its code delete fails"
    );

    // Bounded: the pre-fix wait sits out the code's five minutes, so a poll
    // that never settles fails the test instead of parking the suite.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let waited = wait_for(
        &pending,
        || (std::time::Instant::now() > deadline).then_some(0),
        Duration::from_millis(5),
    )
    .expect("the wait survives the leftover code file");

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let outcome = finish(&pending, Ok(waited));
    drop(guard);
    assert!(outcome.is_ok(), "the paired wait exits 0: {outcome:?}");
    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "paired 'phone' (view)\n",
        "the waiter's line names the paired device"
    );
    assert!(
        live_pairing().is_some(),
        "the code file left by the failed delete stays on disk"
    );
}

// ── redemption over the route ───────────────────────────────────────────────

/// PA-3: however many requests race one right code, exactly one mints.
#[test]
fn concurrent_redemptions_of_one_code_yield_one_201() {
    const RACERS: usize = 16;
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let body = pair_body(pending.code());
    let barrier = std::sync::Barrier::new(RACERS);

    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let racers: Vec<_> = (0..RACERS)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    post_pair(&ctx, &body).status
                })
            })
            .collect();
        racers
            .into_iter()
            .map(|racer| racer.join().expect("racer"))
            .collect()
    });

    assert_eq!(
        statuses.iter().filter(|status| **status == 201).count(),
        1,
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .all(|status| *status == 201 || *status == 403),
        "{statuses:?}"
    );
    assert_eq!(devices::read_store().expect("read").devices.len(), 1);
}

/// `racers` requests, released together, each posting the same wrong code
/// against one live code: each racer's status, and every line any of them
/// logged.
fn race_wrong_codes(racers: usize) -> (Vec<u16>, Vec<String>) {
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let body = pair_body(&wrong_code(pending.code()));
    let barrier = std::sync::Barrier::new(racers);
    let lines = crate::logline::LogLines::new();
    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..racers)
            .map(|_| {
                scope.spawn(|| {
                    let _capture = lines.capture_here();
                    barrier.wait();
                    post_pair(&ctx, &body).status
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|racer| racer.join().expect("racer"))
            .collect()
    });
    (statuses, lines.snapshot())
}

/// PA-1 under concurrency: wrong codes racing one live code each cost one
/// attempt, because the count is read and written inside the redemption's
/// hold; a count read before it would let every racer spend the same try.
#[test]
fn concurrent_wrong_codes_each_cost_one_attempt() {
    let _home = HomeSandbox::new();
    let (statuses, logged) = race_wrong_codes(4);
    assert_eq!(statuses, vec![403; 4]);
    assert_eq!(
        live_pairing().expect("still live").attempts_left,
        CODE_ATTEMPTS - 4
    );
    assert!(logged.is_empty(), "{logged:?}");
}

/// Five wrong codes burn the code however they interleave, and the burn is
/// said once; the racers past the fifth find nothing left to guess at.
#[test]
fn concurrent_wrong_codes_burn_the_code_at_the_fifth() {
    let _home = HomeSandbox::new();
    let (statuses, logged) = race_wrong_codes(8);
    assert_eq!(statuses, vec![403; 8]);
    assert!(live_pairing().is_none(), "five wrong codes delete it");
    assert_eq!(
        logged,
        vec!["clauth api: the pairing code for 'phone' was dropped after 5 wrong tries"]
    );
}

/// The 201 carries the token, and no log line carries it or the code: the
/// pairing line names the peer and the device, nothing else.
#[test]
fn the_201_carries_the_token_and_no_log_line_carries_a_secret() {
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::Control, false).expect("begin");
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();

    let resp = post_pair(&ctx, &pair_body(pending.code()));

    assert_eq!(resp.status, 201);
    let body = body_json(&resp);
    let token = body["token"]
        .as_str()
        .expect("the token rides the 201")
        .to_string();
    assert_eq!(
        body,
        serde_json::json!({"ok": true, "name": "phone", "tier": "control", "token": token})
    );
    assert!(devices::authenticate(Some(&token)).expect("read").is_some());
    let logged = lines.snapshot();
    assert_eq!(
        logged,
        vec![format!(
            "clauth api: {} paired device 'phone' (control)",
            peer()
        )]
    );
    for line in &logged {
        for secret in [
            token.as_str(),
            pending.code().0.as_str(),
            &pending.code().to_string(),
        ] {
            assert!(!line.contains(secret), "a secret reached the log");
        }
    }
}

/// The tier in the pairing line comes off `pairing.json`, which a newer build
/// or a hand edit may have written, so it reaches the log sanitized, like the
/// device name beside it.
#[test]
fn the_pairing_line_sanitizes_the_tier_it_read() {
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let path = pairing_path().expect("path");
    let mut file = read_pairing(&path).expect("read").expect("live");
    file.tier = Tier::Unknown("view\nclauth api: forged".to_string());
    write_pairing(&path, &file).expect("rewrite the tier");
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();

    assert_eq!(post_pair(&ctx, &pair_body(pending.code())).status, 201);

    assert_eq!(
        lines.snapshot(),
        vec![format!(
            "clauth api: {} paired device 'phone' (view clauth api: forged)",
            peer()
        )]
    );
}

/// One refusal shape for every failed redemption, byte for byte, so the answer
/// tells a prober nothing about the host's state.
#[test]
fn every_failed_redemption_answers_the_same_bytes() {
    let _home = HomeSandbox::new();
    let ctx = ctx();

    let none = post_pair(&ctx, r#"{"code":"ABCD-2345"}"#);

    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let wrong_body = pair_body(&wrong_code(pending.code()));
    let wrong = post_pair(&ctx, &wrong_body);
    for _ in 1..CODE_ATTEMPTS {
        post_pair(&ctx, &wrong_body);
    }
    let burned = post_pair(&ctx, &pair_body(pending.code()));

    let stale = begin_at(
        &name("phone"),
        Tier::View,
        false,
        now_epoch_secs() - CODE_TTL_SECS,
    )
    .expect("begin");
    let expired = post_pair(&ctx, &pair_body(stale.code()));

    assert_eq!(
        (none.status, body_json(&none)),
        (
            403,
            serde_json::json!({
                "ok": false,
                "error": "pairing_refused",
                "reason": "that code did not pair a device: check it, or run `clauth devices \
                           pair <name>` on the host for a new one",
                "notice": null,
            })
        )
    );
    for (case, resp) in [
        ("wrong", &wrong),
        ("burned", &burned),
        ("expired", &expired),
    ] {
        assert!(
            resp.status == none.status && resp.body == none.body,
            "{case} answered differently from no code at all"
        );
    }
}

/// A body holding no code is a 400 judged before the pairing is read, so it
/// costs no attempt.
#[test]
fn a_body_holding_no_code_is_400_and_costs_no_attempt() {
    let _home = HomeSandbox::new();
    let ctx = ctx();
    let _pending = begin(&name("phone"), Tier::View, false).expect("begin");
    for body in [
        "",
        "not json",
        "{}",
        r#"{"code":7}"#,
        r#"{"code":"ABCDEFG"}"#,
        r#"{"code":"ABCDEFGHJ"}"#,
        r#"{"code":"ABCDEFGU"}"#,
    ] {
        let resp = post_pair(&ctx, body);
        assert_eq!(
            (resp.status, body_json(&resp)),
            (
                400,
                serde_json::json!({"ok": false, "error": "bad_request", "notice": null})
            ),
            "{body:?}"
        );
    }
    assert_eq!(
        live_pairing().expect("live").attempts_left,
        CODE_ATTEMPTS,
        "a malformed body costs nothing"
    );
}

// ── the wait ────────────────────────────────────────────────────────────────

#[test]
fn a_new_code_replaces_the_one_waiting() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("tablet"), Tier::Control, false).expect("second");
    let now = now_epoch_secs();
    assert_eq!(
        observe(&first, now).expect("observe"),
        Some(Outcome::Replaced)
    );
    assert_eq!(
        observe(&second, now).expect("observe"),
        None,
        "the new code is the live one"
    );
    withdraw(&first).expect("withdraw");
    assert!(
        live_pairing().is_some(),
        "withdrawing a replaced code leaves its replacement"
    );
    assert!(paired(&redeem(second.code()).expect("redeem")));
}

#[test]
fn the_wait_reads_each_ending() {
    {
        let _home = HomeSandbox::new();
        let pending = begin(&name("phone"), Tier::Control, false).expect("begin");
        redeem(pending.code()).expect("redeem");
        assert_eq!(
            observe(&pending, now_epoch_secs()).expect("observe"),
            Some(Outcome::Paired(Tier::Control))
        );
    }
    {
        let _home = HomeSandbox::new();
        let pending = begin(&name("phone"), Tier::View, false).expect("begin");
        for _ in 0..CODE_ATTEMPTS {
            redeem(&wrong_code(pending.code())).expect("redeem");
        }
        assert_eq!(
            observe(&pending, now_epoch_secs()).expect("observe"),
            Some(Outcome::Burned)
        );
    }
    {
        let _home = HomeSandbox::new();
        let now = now_epoch_secs();
        let pending =
            begin_at(&name("phone"), Tier::View, false, now - CODE_TTL_SECS).expect("begin");
        assert_eq!(
            observe(&pending, now).expect("observe"),
            Some(Outcome::Expired),
            "past its expiry and still on disk"
        );
        redeem_at(pending.code(), now).expect("redeem");
        assert_eq!(
            observe(&pending, now).expect("observe"),
            Some(Outcome::Expired),
            "past its expiry and deleted by the attempt that found it"
        );
    }
}

#[test]
fn the_wait_ends_when_another_thread_redeems() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let code = pending.code().clone();
    // Bounded: a redemption that never lands must fail the test, not park it
    // until the code expires 5 minutes later.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let waited = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            redeem(&code).expect("redeem");
        });
        wait_for(
            &pending,
            || (std::time::Instant::now() > deadline).then_some(0),
            Duration::from_millis(5),
        )
        .expect("wait")
    });
    assert_eq!(waited, Waited::Done(Outcome::Paired(Tier::View)));
}

/// A rename replace landing while the wait's poll opens its files: on Windows
/// the open inside the rename window answers `os error 32`, which used to end
/// the wait and withdraw a live code. The host's own writers churn both files
/// the poll reads — the live code, through the whole-file rewrite a wrong try
/// lands, and the device list through `devices add` — while the waiter rides
/// them out to its real outcome, which arrives inside the churn window so the
/// polls after the code's delete read the device list under renames too.
/// Windows only — a POSIX open succeeds silently through the same window (and
/// Linux reads errno 32 as `EPIPE`), so the fixture proves nothing there.
#[cfg(windows)]
#[test]
fn renames_under_the_poll_do_not_end_the_wait() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let code = pending.code().clone();
    let churn_until = std::time::Instant::now() + Duration::from_millis(1500);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    // Scoped, so a failing wait still joins both writers before the sandbox
    // HOME is restored underneath them.
    let (waited, code_rewrites, store_rewrites, redeemed, redeemed_during_churn) =
        std::thread::scope(|scope| {
            // Each rewrite takes the state lock as the host's real writer does,
            // so the churn can never resurrect the code the redemption deleted.
            let churner = scope.spawn(move || {
                let pairing = pairing_path().expect("path");
                let mut code_rewrites = 0usize;
                let mut store_rewrites = 0usize;
                while std::time::Instant::now() < churn_until {
                    let rewrote = with_state_lock(|_| {
                        let Some(live) = read_pairing(&pairing)? else {
                            return Ok::<bool, anyhow::Error>(false);
                        };
                        write_pairing(&pairing, &live)?;
                        Ok(true)
                    })
                    .expect("rewrite the live code");
                    if rewrote {
                        code_rewrites += 1;
                    }
                    devices::add(&name(&format!("churn{store_rewrites}")), Tier::View, false)
                        .expect("rewrite the device list");
                    store_rewrites += 1;
                }
                (code_rewrites, store_rewrites)
            });
            let redeemer = scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(700));
                let redeemed = redeem(&code);
                (redeemed, std::time::Instant::now() < churn_until)
            });
            let waited = wait_for(
                &pending,
                || (std::time::Instant::now() > deadline).then_some(0),
                Duration::from_millis(2),
            )
            .expect("the wait survives the rename churn");
            let (code_rewrites, store_rewrites) = churner.join().expect("churner");
            let (redeemed, redeemed_during_churn) = redeemer.join().expect("redeemer");
            (
                waited,
                code_rewrites,
                store_rewrites,
                redeemed,
                redeemed_during_churn,
            )
        });
    assert_eq!(waited, Waited::Done(Outcome::Paired(Tier::View)));
    assert!(
        paired(&redeemed.expect("redeem")),
        "the redemption minted inside the churn"
    );
    assert!(
        redeemed_during_churn,
        "the redemption must land inside the churn window the poll races"
    );
    assert!(
        code_rewrites > 0,
        "the churn must have rewritten the code file the poll reads"
    );
    assert!(
        store_rewrites > 0,
        "the churn must have rewritten the device list the poll reads"
    );
}

/// Open `path` so that every other open of it fails with a sharing violation
/// until the handle drops.
#[cfg(windows)]
fn hold_against_opens(path: &std::path::Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .expect("hold the file against other opens")
}

/// On Windows a file held against other opens fails their open with a sharing
/// violation, so the code read waits out the hold and the device-list read
/// then spends what the five-second allowance leaves instead of a fresh five
/// seconds: the two reads of the first look after a signal share one
/// allowance. The code is held two seconds, so reads with five seconds each
/// cannot return before the seventh.
#[cfg(windows)]
#[test]
fn the_reads_before_the_notice_share_one_sharing_deadline() {
    let _home = HomeSandbox::new();
    devices::add(&name("tablet"), Tier::View, false).expect("seed the device list");
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let store = crate::profile::clauth_dir()
        .expect("dir")
        .join("devices.json");
    let held_pairing = hold_against_opens(&pairing_path().expect("path"));
    let _held_store = hold_against_opens(&store);
    let (result, elapsed) = std::thread::scope(|scope| {
        let (started, started_rx) = std::sync::mpsc::channel();
        let reader = scope.spawn(move || {
            let start = Instant::now();
            started.send(start).expect("signal the read start");
            let result = observe_before_notice(&pending, now_epoch_secs());
            (result, start.elapsed())
        });
        let start = started_rx.recv().expect("the read started");
        let release_at = start + Duration::from_secs(2);
        std::thread::sleep(release_at.saturating_duration_since(Instant::now()));
        drop(held_pairing);
        reader.join().expect("the read returned")
    });
    assert!(
        matches!(result, Ok(None)),
        "the live code's list read failed over its sharing violation: {result:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(4),
        "the list read waited out the allowance, elapsed {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(7),
        "the list read spent the shared allowance, not a fresh five seconds: elapsed {elapsed:?}"
    );
}

/// A poll of the wait gives each file its own five seconds: with the code file
/// held for three seconds and then deleted, and the device list held for six,
/// the list read outlives five seconds from the poll's start and the wait still
/// ends on the code's own outcome.
#[cfg(windows)]
#[test]
fn a_code_burned_under_a_held_file_still_ends_the_wait_as_burned() {
    let _home = HomeSandbox::new();
    devices::add(&name("tablet"), Tier::View, false).expect("seed the device list");
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let pairing = pairing_path().expect("path");
    let store = crate::profile::clauth_dir()
        .expect("dir")
        .join("devices.json");
    let held_pairing = hold_against_opens(&pairing);
    let held_store = hold_against_opens(&store);
    let waited = std::thread::scope(|scope| {
        let (started, started_rx) = std::sync::mpsc::channel();
        let pending = &pending;
        let waiter = scope.spawn(move || {
            started
                .send(Instant::now())
                .expect("signal the wait's start");
            wait_for(pending, || None, Duration::from_millis(5))
        });
        let start = started_rx.recv().expect("the wait started");
        let sleep_until = |at: Duration| {
            std::thread::sleep((start + at).saturating_duration_since(Instant::now()));
        };
        sleep_until(Duration::from_secs(3));
        drop(held_pairing);
        std::fs::remove_file(&pairing).expect("burn the code");
        sleep_until(Duration::from_secs(6));
        drop(held_store);
        waiter.join().expect("the wait returned")
    });
    assert_eq!(
        ended(&pending, waited),
        (
            1,
            String::new(),
            "the code was dropped after 5 wrong tries; run `clauth devices pair phone` for a new \
             one"
            .to_string()
        )
    );
}

/// A signal ends the wait with the code still live; `finish` withdraws it and
/// the run exits `128 + signal`.
#[test]
fn a_signal_withdraws_the_code_and_exits_128_plus_the_signal() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let waited = wait_for(&pending, || Some(2), Duration::from_millis(5)).expect("wait");
    assert_eq!(waited, Waited::Interrupted(2));
    assert!(
        live_pairing().is_some(),
        "the wait leaves the code to finish"
    );

    let err = finish(&pending, Ok(waited)).expect_err("a signal ends the run");
    assert!(live_pairing().is_none(), "finish withdraws the code");
    assert_eq!(crate::exit_code(Err(err)), 130);
}

/// The first Ctrl-C says what is happening and what a second one does, before
/// the withdrawal can sit in the state-flock wait: the code stays redeemable
/// for the rest of its five minutes if the second Ctrl-C quits first. The
/// withdrawal itself follows the notice.
#[test]
fn the_first_interrupt_prints_the_withdrawing_notice() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let err = finish(&pending, Ok(Waited::Interrupted(2))).expect_err("a signal ends the run");
    drop(guard);
    assert_eq!(crate::exit_code(Err(err)), 130);
    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "clauth: withdrawing the pairing code; Ctrl-C again quits now and leaves it \
         redeemable for 5 more minutes\nclauth: pairing code withdrawn\n",
        "the notice comes first, then the withdrawal"
    );
}

/// The notice's `<N>` is the ceiling of the seconds the code still has, not
/// the TTL it started with, and its noun follows that count: `minute` at one
/// minute left (one second short of it rounds up to one too), `minutes` from
/// two on. A code already expired when the signal is read withdraws without a
/// notice.
#[test]
fn the_withdrawing_notice_counts_the_minutes_left() {
    let _home = HomeSandbox::new();
    for (secs_left, rendered) in [
        (90, "2 more minutes"),
        (60, "1 more minute"),
        (59, "1 more minute"),
    ] {
        let pending = begin_at(
            &name("phone"),
            Tier::View,
            false,
            now_epoch_secs() - (CODE_TTL_SECS - secs_left),
        )
        .expect("begin");
        let captured = crate::out::ErrCapture::new();
        let guard = captured.capture_here();
        let err = finish(&pending, Ok(Waited::Interrupted(2))).expect_err("a signal ends the run");
        drop(guard);
        assert_eq!(crate::exit_code(Err(err)), 130);
        assert_eq!(
            String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
            format!(
                "clauth: withdrawing the pairing code; Ctrl-C again quits now and leaves it \
                 redeemable for {rendered}\nclauth: pairing code withdrawn\n"
            ),
            "at {secs_left} s left the notice renders {rendered}"
        );
    }
}

/// A signal read after the code expired between two polls withdraws it and
/// exits `128 + signal` with no withdrawing notice.
#[test]
fn a_signal_after_the_code_expired_withdraws_without_the_notice() {
    let _home = HomeSandbox::new();
    let pending = begin_at(
        &name("phone"),
        Tier::View,
        false,
        now_epoch_secs() - CODE_TTL_SECS - 30,
    )
    .expect("begin");
    assert!(
        live_pairing().is_some(),
        "the expired code is still on disk"
    );
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    let code = crate::exit_code(result);
    assert_eq!(
        (
            code,
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (130, "clauth: pairing code withdrawn\n"),
        "an expired code withdraws without the notice"
    );
    assert!(live_pairing().is_none(), "the expired code is withdrawn");
}

/// A signal whose lock-free read fails keeps the notice-then-withdraw path,
/// and a code past its expiry renders the clamped `0 more minutes` rather than
/// wrapping negative.
#[test]
fn a_signal_whose_read_fails_still_prints_the_notice() {
    let _home = HomeSandbox::new();
    let pending = begin_at(
        &name("phone"),
        Tier::View,
        false,
        now_epoch_secs() - CODE_TTL_SECS - 30,
    )
    .expect("begin");
    let path = pairing_path().expect("path");
    std::fs::remove_file(&path).expect("remove the pairing file");
    std::fs::create_dir_all(&path).expect("replace it with a directory");
    let os_error = crate::testutil::directory_read_error(&path);
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    let code = crate::exit_code(result);
    assert_eq!(
        (
            code,
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (
            130,
            format!(
                "clauth: withdrawing the pairing code; Ctrl-C again quits now and leaves it \
                 redeemable for 0 more minutes\nclauth: could not withdraw the pairing code, \
                 which stays redeemable until it expires: failed to read {}: {os_error}\n",
                path.display()
            )
            .as_str()
        ),
        "an unreadable code keeps the notice and the clamped count"
    );
}

#[test]
fn every_other_ending_exits_one_with_its_reason() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let failures = [Outcome::Replaced, Outcome::Burned, Outcome::Expired]
        .map(|outcome| finish(&pending, Ok(Waited::Done(outcome))).expect_err("not paired"));
    assert_eq!(
        failures.each_ref().map(ToString::to_string),
        [
            "a newer `clauth devices pair` replaced this code before anyone entered it",
            "the code was dropped after 5 wrong tries; run `clauth devices pair phone` for a new \
             one",
            "the code expired unused; run `clauth devices pair phone` for a new one",
        ]
    );
    assert!(
        live_pairing().is_none(),
        "an expired ending withdraws its code"
    );
    for err in failures {
        assert_eq!(crate::exit_code(Err(err)), 1);
    }
    finish(&pending, Ok(Waited::Done(Outcome::Paired(Tier::View)))).expect("paired exits 0");
}

/// A wait error over a stranded mint reports the device the code minted: the
/// failed delete left the code beside that device row, so the pairing is the
/// ending and the run exits 0.
#[test]
fn a_wait_error_after_a_stranded_mint_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem(pending.code()).expect("redeem")));
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Err(anyhow::anyhow!("the wait failed")));
    drop(guard);
    assert_eq!(
        (
            crate::exit_code(result),
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (0, "paired 'phone' (view)\n"),
        "the wait-error ending reports the stranded mint"
    );
    assert!(live_pairing().is_none(), "the leftover code is withdrawn");
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some(),
        "the minted device stays"
    );
}

/// A wait error with no device minted keeps its error and exit code.
#[test]
fn a_wait_error_with_no_minted_device_keeps_its_error() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Err(anyhow::anyhow!("the wait failed")));
    drop(guard);
    let Err(err) = result else {
        panic!("no device paired, so the wait error stands");
    };
    assert_eq!(err.to_string(), "the wait failed");
    assert_eq!(crate::exit_code(Err(err)), 1);
    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "",
        "the error ending prints nothing of its own"
    );
    assert!(live_pairing().is_none(), "the code is withdrawn");
}

/// An expired wait still names the device its code minted: the failed delete
/// left the code stranded beside that row, and the expired ending's own remedy
/// is refused by then — a device holds the name — so the ending must read the
/// store once and say what paired instead.
#[test]
fn an_expired_wait_names_the_device_its_code_minted() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem(pending.code()).expect("redeem")));
    let expired_now = now_epoch_secs() + CODE_TTL_SECS;
    assert_eq!(
        observe(&pending, expired_now).expect("observe"),
        Some(Outcome::Expired),
        "the stranded code reads expired once its expiry passes"
    );
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let outcome = finish(&pending, Ok(Waited::Done(Outcome::Expired)));
    drop(guard);
    assert!(
        outcome.is_ok(),
        "the expired ending over a minted device exits 0: {outcome:?}"
    );
    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "paired 'phone' (view)\n",
        "the expired line names the paired device"
    );
}

/// A signal read after the code already paired reports the pairing alone,
/// never a withdrawal that did not happen: the wait looks for a signal before
/// it looks at the files, so a redemption can land between two polls.
#[test]
fn a_signal_after_the_code_paired_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::Control, false).expect("begin");
    assert!(paired(&redeem(pending.code()).expect("redeem")));

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);

    assert_eq!(
        crate::exit_code(result),
        0,
        "the device paired, so the run did too"
    );
    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "paired 'phone' (control)\n",
        "the ending alone"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some()
    );
}

/// The same race after a code-file delete failed beside its minted device:
/// the signal reports the pairing the code minted, never a withdrawal of a
/// code that already paired.
#[test]
fn a_signal_after_a_stranded_mint_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem(pending.code()).expect("redeem")));

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    let code = crate::exit_code(result);

    assert_eq!(
        (
            code,
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (0, "paired 'phone' (view)\n"),
        "the stranded mint reports its pairing alone"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some(),
        "the minted device stays"
    );
}

/// A signal read after a stranded mint's code expired reports the pairing: the
/// failed delete left the code beside the device row, and the device is the
/// ending whether or not the leftover code has expired since.
#[test]
fn a_signal_after_an_expired_stranded_mint_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let t0 = now_epoch_secs() - CODE_TTL_SECS - 30;
    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem_at(pending.code(), t0).expect("redeem")));
    assert!(live_pairing().is_some(), "the stranded code stays on disk");

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);

    assert_eq!(
        (
            crate::exit_code(result),
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (0, "paired 'phone' (view)\n"),
        "the expired stranded mint reports its pairing alone"
    );
    assert!(
        live_pairing().is_none(),
        "the expired leftover code is withdrawn"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some(),
        "the minted device stays"
    );
}

/// A stranded mint landing between the signal's lock-free read and its
/// withdraw reports the pairing: the test holds the state flock while the
/// waiter prints the notice and blocks on the withdraw, then redeems the code
/// with its code-file delete failing, and releases.
#[test]
fn a_stranded_mint_inside_the_signal_window_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let captured = crate::out::ErrCapture::new();
    let notice = "clauth: withdrawing the pairing code; Ctrl-C again quits now and leaves it \
                  redeemable for 5 more minutes\n";
    let result = std::thread::scope(|scope| {
        let waiter = crate::lock::with_state_lock(|_| {
            let waiter = {
                let pending = &pending;
                let captured = &captured;
                scope.spawn(move || {
                    let guard = captured.capture_here();
                    let result = finish(pending, Ok(Waited::Interrupted(2)));
                    drop(guard);
                    result
                })
            };
            // Bounded: a waiter that never prints the notice fails the test
            // instead of parking the suite under the held flock.
            let deadline = Instant::now() + Duration::from_secs(10);
            while !captured
                .snapshot()
                .windows(notice.len())
                .any(|window| window == notice.as_bytes())
            {
                assert!(Instant::now() < deadline, "the notice was never printed");
                std::thread::sleep(Duration::from_millis(1));
            }
            fail_next_discard();
            assert!(paired(&redeem(pending.code()).expect("redeem")));
            Ok(waiter)
        })
        .expect("hold");
        waiter.join().expect("waiter")
    });
    assert_eq!(
        (
            crate::exit_code(result),
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (0, format!("{notice}paired 'phone' (view)\n").as_str()),
        "the stranded mint inside the window reports its pairing"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some(),
        "the minted device stays"
    );
}

/// A signal over a stranded mint whose withdraw fails still names the paired
/// device: the failed delete's line comes first, then the pairing, and the
/// run exits 0.
#[test]
fn a_signal_whose_withdraw_fails_over_a_minted_code_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let t0 = now_epoch_secs() - CODE_TTL_SECS - 30;
    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem_at(pending.code(), t0).expect("redeem")));
    fail_next_discard();
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    let withdrawn = pairing_path().expect("path");
    assert_eq!(
        (
            crate::exit_code(result),
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (
            0,
            format!(
                "clauth: could not withdraw the pairing code, which stays redeemable until it \
                 expires: failed to delete {}: injected failure deleting the pairing code\n\
                 paired 'phone' (view)\n",
                withdrawn.display()
            )
            .as_str()
        ),
        "a failed withdraw still reports the device the code minted"
    );
    assert!(
        live_pairing().is_some(),
        "the expired code the failed withdraw left behind is still on disk"
    );
    assert!(
        devices::read_store()
            .expect("read")
            .named("phone")
            .is_some(),
        "the minted device stays"
    );
}

/// A signal over an expired stranded code whose device list cannot be read
/// keeps the withdrawn line and exit code: the pairing cannot be named.
#[test]
fn a_signal_over_an_unreadable_store_keeps_the_withdrawn_ending() {
    let _home = HomeSandbox::new();
    let t0 = now_epoch_secs() - CODE_TTL_SECS - 30;
    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem_at(pending.code(), t0).expect("redeem")));
    let store = crate::profile::clauth_dir()
        .expect("dir")
        .join("devices.json");
    std::fs::write(&store, "{ not json").expect("damage the store");
    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    assert_eq!(
        (
            crate::exit_code(result),
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (130, "clauth: pairing code withdrawn\n"),
        "an unreadable store keeps the withdrawn ending"
    );
    assert!(live_pairing().is_none(), "the expired code is withdrawn");
}

/// Only a device that joined by pairing is a code's outcome: a device added
/// under an expired code's name keeps the withdraw and exit 130.
#[test]
fn an_expired_signal_over_a_device_added_under_its_name_withdraws_and_exits_130() {
    let _home = HomeSandbox::new();
    let t0 = now_epoch_secs() - CODE_TTL_SECS - 30;
    let pending = begin_at(&name("phone"), Tier::View, false, t0).expect("begin");
    devices::add(&name("phone"), Tier::Control, false).expect("the expired code holds no name");

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&pending, Ok(Waited::Interrupted(2)));
    drop(guard);
    let code = crate::exit_code(result);
    assert_eq!(
        (
            code,
            String::from_utf8(captured.snapshot())
                .expect("utf8 stderr")
                .as_str()
        ),
        (130, "clauth: pairing code withdrawn\n"),
        "only a pairing device is a code's outcome"
    );
    assert!(live_pairing().is_none(), "the expired code is withdrawn");
}

/// The same race with a newer code: the signal reports the replacement error
/// alone, and the newer code stays live for whoever minted it.
#[test]
fn a_signal_after_the_code_was_replaced_reports_the_replacement() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let _second = begin(&name("tablet"), Tier::View, false).expect("second");

    let captured = crate::out::ErrCapture::new();
    let guard = captured.capture_here();
    let result = finish(&first, Ok(Waited::Interrupted(2)));
    drop(guard);
    let Err(err) = result else {
        panic!("a replaced code is no pairing");
    };

    assert_eq!(
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        "",
        "the replacement error prints with no notice before it"
    );
    assert_eq!(
        err.to_string(),
        "a newer `clauth devices pair` replaced this code before anyone entered it"
    );
    assert!(live_pairing().is_some(), "the newer code stays live");
}

/// What `finish` ends `pending`'s run with: its exit code, what it wrote to
/// stderr, and the error it returned (empty when it returned none).
fn ended(pending: &Pending, waited: Result<Waited>) -> (i32, String, String) {
    ended_into(&crate::out::ErrCapture::new(), pending, waited)
}

/// [`ended`] writing stderr into `captured`, for a caller that reads it while
/// `finish` still runs.
fn ended_into(
    captured: &crate::out::ErrCapture,
    pending: &Pending,
    waited: Result<Waited>,
) -> (i32, String, String) {
    let guard = captured.capture_here();
    let result = finish(pending, waited);
    drop(guard);
    let error = result
        .as_ref()
        .err()
        .map_or_else(String::new, ToString::to_string);
    (
        crate::exit_code(result),
        String::from_utf8(captured.snapshot()).expect("utf8 stderr"),
        error,
    )
}

/// The notice a signal prints over a code minted moments ago.
const FRESH_NOTICE: &str = "clauth: withdrawing the pairing code; Ctrl-C again quits now and \
                            leaves it redeemable for 5 more minutes\n";

/// [`ended`] for a signal, with `inside` run between the notice and the
/// withdraw: this thread holds the state flock until `inside` returns, and the
/// withdraw waits for it.
fn signal_ended_around(pending: &Pending, inside: impl FnOnce()) -> (i32, String, String) {
    let captured = crate::out::ErrCapture::new();
    std::thread::scope(|scope| {
        let waiter = with_state_lock(|_| {
            let waiter = scope.spawn(|| ended_into(&captured, pending, Ok(Waited::Interrupted(2))));
            // Bounded: a waiter that never prints the notice fails the test
            // instead of parking the suite under the held flock.
            let deadline = Instant::now() + Duration::from_secs(10);
            while captured.snapshot() != FRESH_NOTICE.as_bytes() {
                assert!(Instant::now() < deadline, "the notice was never printed");
                std::thread::sleep(Duration::from_millis(1));
            }
            inside();
            Ok(waiter)
        })
        .expect("hold");
        waiter.join().expect("waiter")
    })
}

/// Put a directory where the code file goes, which no read gets through, and
/// answer the could-not-withdraw line that draws.
fn block_the_code_file() -> String {
    let path = pairing_path().expect("path");
    std::fs::create_dir_all(&path).expect("put a directory in the code file's place");
    format!(
        "clauth: could not withdraw the pairing code, which stays redeemable until it expires: \
         failed to read {}: {}\n",
        path.display(),
        crate::testutil::directory_read_error(&path)
    )
}

/// A second `pair` for the same name replaced this code and minted its device:
/// the device is that code's, so a wait error here stays the ending, with the
/// other code's file still on disk.
#[test]
fn a_wait_error_after_another_codes_stranded_mint_keeps_its_error() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("phone"), Tier::Control, false).expect("second");
    fail_next_discard();
    assert!(paired(&redeem(second.code()).expect("redeem")));

    assert_eq!(
        ended(&first, Err(anyhow::anyhow!("the wait failed"))),
        (1, String::new(), "the wait failed".to_string())
    );
    assert!(live_pairing().is_some(), "the other code is left alone");
}

/// The same with the other code spent and gone.
#[test]
fn a_wait_error_after_another_codes_mint_keeps_its_error() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("phone"), Tier::Control, false).expect("second");
    assert!(paired(&redeem(second.code()).expect("redeem")));

    assert_eq!(
        ended(&first, Err(anyhow::anyhow!("the wait failed"))),
        (1, String::new(), "the wait failed".to_string())
    );
}

/// A code file nobody can read says nothing about whose device holds the name:
/// the wait error stays the ending.
#[test]
fn a_wait_error_over_an_unreadable_code_file_keeps_its_error() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("phone"), Tier::Control, false).expect("second");
    assert!(paired(&redeem(second.code()).expect("redeem")));
    let could_not = block_the_code_file();

    assert_eq!(
        ended(&first, Err(anyhow::anyhow!("the wait failed"))),
        (1, could_not, "the wait failed".to_string())
    );
}

/// The same for a signal: the could-not-withdraw line, and the signal's exit.
#[test]
fn a_signal_over_an_unreadable_code_file_reports_no_pairing() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("phone"), Tier::Control, false).expect("second");
    assert!(paired(&redeem(second.code()).expect("redeem")));
    let could_not = block_the_code_file();

    let (code, stderr, _) = ended(&first, Ok(Waited::Interrupted(2)));
    assert_eq!((code, stderr), (130, format!("{FRESH_NOTICE}{could_not}")));
}

/// A code that expired is no more the owner of another code's device than a
/// live one.
#[test]
fn an_expired_wait_after_another_codes_mint_reports_no_pairing() {
    let _home = HomeSandbox::new();
    let first = begin(&name("phone"), Tier::View, false).expect("first");
    let second = begin(&name("phone"), Tier::Control, false).expect("second");
    assert!(paired(&redeem(second.code()).expect("redeem")));

    assert_eq!(
        ended(&first, Ok(Waited::Done(Outcome::Expired))),
        (
            1,
            String::new(),
            "the code expired unused; run `clauth devices pair phone` for a new one".to_string()
        )
    );
}

/// A withdraw that cannot delete this run's own code still found it, so the
/// device under the name is this code's: the failed delete is named, then the
/// pairing, though the code has minutes left.
#[test]
fn a_signal_whose_withdraw_fails_over_a_live_minted_code_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    let got = signal_ended_around(&pending, || {
        fail_next_discard();
        assert!(paired(&redeem(pending.code()).expect("redeem")));
        fail_next_discard();
    });
    let path = pairing_path().expect("path");
    assert_eq!(
        got,
        (
            0,
            format!(
                "{FRESH_NOTICE}clauth: could not withdraw the pairing code, which stays \
                 redeemable until it expires: failed to delete {}: injected failure deleting the \
                 pairing code\npaired 'phone' (view)\n",
                path.display()
            ),
            String::new()
        )
    );
    assert!(live_pairing().is_some(), "the undeleted code is on disk");
}

/// The wait-error ending over the same failed delete.
#[test]
fn a_wait_error_whose_withdraw_fails_over_a_minted_code_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem(pending.code()).expect("redeem")));
    fail_next_discard();
    let path = pairing_path().expect("path");
    assert_eq!(
        ended(&pending, Err(anyhow::anyhow!("the wait failed"))),
        (
            0,
            format!(
                "clauth: could not withdraw the pairing code, which stays redeemable until it \
                 expires: failed to delete {}: injected failure deleting the pairing code\n\
                 paired 'phone' (view)\n",
                path.display()
            ),
            String::new()
        )
    );
}

/// The expired ending over the same failed delete.
#[test]
fn an_expired_wait_whose_withdraw_fails_over_a_minted_code_reports_the_pairing() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    assert!(paired(&redeem(pending.code()).expect("redeem")));
    fail_next_discard();
    let path = pairing_path().expect("path");
    assert_eq!(
        ended(&pending, Ok(Waited::Done(Outcome::Expired))),
        (
            0,
            format!(
                "clauth: could not withdraw the pairing code, which stays redeemable until it \
                 expires: failed to delete {}: injected failure deleting the pairing code\n\
                 paired 'phone' (view)\n",
                path.display()
            ),
            String::new()
        )
    );
}

/// A code that minted nothing and could not be deleted was not withdrawn: the
/// signal says the delete failed and nothing more.
#[test]
fn a_signal_whose_withdraw_fails_over_an_unused_code_never_says_withdrawn() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    fail_next_discard();
    let path = pairing_path().expect("path");
    let (code, stderr, _) = ended(&pending, Ok(Waited::Interrupted(2)));
    assert_eq!(
        (code, stderr),
        (
            130,
            format!(
                "{FRESH_NOTICE}clauth: could not withdraw the pairing code, which stays \
                 redeemable until it expires: failed to delete {}: injected failure deleting the \
                 pairing code\n",
                path.display()
            )
        )
    );
}

/// A withdraw that finds the code gone reads what became of it: spent by a
/// device, or replaced by a second `pair` whose own device holds the name.
#[test]
fn a_signal_whose_withdraw_finds_the_code_gone_reports_what_became_of_it() {
    {
        let _home = HomeSandbox::new();
        let pending = begin(&name("phone"), Tier::View, false).expect("begin");
        assert_eq!(
            signal_ended_around(&pending, || {
                assert!(paired(&redeem(pending.code()).expect("redeem")));
            }),
            (
                0,
                format!("{FRESH_NOTICE}paired 'phone' (view)\n"),
                String::new()
            ),
            "spent"
        );
    }
    {
        let _home = HomeSandbox::new();
        let first = begin(&name("phone"), Tier::View, false).expect("first");
        assert_eq!(
            signal_ended_around(&first, || {
                let second = begin(&name("phone"), Tier::Control, false).expect("second");
                fail_next_discard();
                assert!(paired(&redeem(second.code()).expect("redeem")));
            }),
            (
                1,
                FRESH_NOTICE.to_string(),
                "a newer `clauth devices pair` replaced this code before anyone entered it"
                    .to_string()
            ),
            "replaced"
        );
    }
}

/// The redemption's last guard: a code whose name a device took meanwhile is
/// consumed and refused, never minting a second device under that name. `add`
/// and `pair` both refuse a waiting code's name, so only a hand edit reaches
/// this state; the test plants it directly.
#[test]
fn a_code_whose_name_was_taken_is_refused_and_consumed() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    devices::seed_for_tests(
        "phone",
        Tier::View,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )
    .expect("seed");
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();

    assert!(!paired(&redeem(pending.code()).expect("redeem")));

    assert!(live_pairing().is_none(), "the code is consumed");
    assert_eq!(
        devices::read_store().expect("read").devices.len(),
        1,
        "no second device under the name"
    );
    assert_eq!(
        lines.snapshot(),
        vec![
            "clauth api: the pairing code for 'phone' was refused: a device took that name first"
                .to_string()
        ]
    );
}

/// A pairing file that does not parse redeems nothing and is deleted by the
/// first attempt that finds it, so the probes after it answer without the
/// flock.
#[test]
fn an_unparseable_pairing_file_is_deleted_by_the_attempt_that_finds_it() {
    let _home = HomeSandbox::new();
    let path = pairing_path().expect("path");
    crate::profile::mkdir_700(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, b"{ not json").expect("damage the pairing file");

    assert!(!paired(
        &redeem(&Code("ABCD2345".to_string())).expect("redeem")
    ));
    assert!(!path.exists(), "the attempt that found it deleted it");

    let before = crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get);
    assert!(!paired(
        &redeem(&Code("ABCD2345".to_string())).expect("redeem")
    ));
    assert_eq!(
        crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get),
        before,
        "the next probe takes no lock"
    );
}

/// A code that burned is not read as paired when an `add` takes its name before
/// the next poll: only a device that joined by pairing can be a code's outcome.
#[test]
fn a_burned_code_is_not_read_as_paired_by_a_later_add() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("begin");
    for _ in 0..CODE_ATTEMPTS {
        redeem(&wrong_code(pending.code())).expect("redeem");
    }
    devices::add(&name("phone"), Tier::Control, false).expect("a burned code holds no name");

    assert_eq!(
        observe(&pending, now_epoch_secs()).expect("observe"),
        Some(Outcome::Burned)
    );
}

/// The lost-code fallback with a withdraw that fails pins its sentence by
/// exact words. Replacing the code file with a directory makes [`withdraw`]
/// fail its read on every platform; the read error and the sandbox path are
/// inputs to the sentence, so only those two are substituted, never the
/// approved copy.
#[test]
fn a_lost_code_line_with_a_failed_withdraw_pins_its_sentence() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("tray"), Tier::View, false).expect("mint the code");
    let path = pairing_path().expect("path");
    std::fs::remove_file(&path).expect("remove the code file");
    std::fs::create_dir(&path).expect("replace it with an unreadable entry");
    let err = withdraw_lost(&pending, None).expect_err("the withdraw read fails");
    let read_err = std::fs::read(&path).expect_err("a directory refuses a plain read");
    assert_eq!(
        err.to_string(),
        format!(
            "the pairing code for 'tray' never reached its reader and could not be withdrawn: \
             failed to read {}: {read_err}; it stays redeemable until it expires in 5 minutes",
            path.display()
        )
    );
}

/// The same arm with the write error present AND the withdrawal failing — the
/// double failure — pins its sentence by exact words: the parenthetical names
/// the write error, and the TTL is the operator's only remaining guarantee.
/// The dir-in-place-of-`pairing.json` seam makes [`withdraw`] fail its read on
/// every platform; the read error and the sandbox path are inputs to the
/// sentence, so only those two are substituted, never the approved copy.
#[test]
fn a_lost_code_line_with_a_write_error_and_a_failed_withdraw_pins_its_sentence() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("tray"), Tier::View, false).expect("mint the code");
    let path = pairing_path().expect("path");
    std::fs::remove_file(&path).expect("remove the code file");
    std::fs::create_dir(&path).expect("replace it with an unreadable entry");
    let write_err = std::io::Error::other("full disk");
    let err = withdraw_lost(&pending, Some(write_err)).expect_err("the withdraw read fails");
    let read_err = std::fs::read(&path).expect_err("a directory refuses a plain read");
    assert_eq!(
        err.to_string(),
        format!(
            "the pairing code for 'tray' never reached its reader (full disk) and could not be \
             withdrawn: failed to read {}: {read_err}; it stays redeemable until it expires in 5 minutes",
            path.display()
        )
    );
}

/// A withdraw that finds the code but cannot delete it is a failed withdraw
/// too: the code stays, and the sentence says so.
#[test]
fn a_lost_code_line_with_a_failed_delete_pins_its_sentence() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("tray"), Tier::View, false).expect("mint the code");
    fail_next_discard();
    let err = withdraw_lost(&pending, None).expect_err("the delete fails");
    assert_eq!(
        err.to_string(),
        format!(
            "the pairing code for 'tray' never reached its reader and could not be withdrawn: \
             failed to delete {}: injected failure deleting the pairing code; it stays redeemable \
             until it expires in 5 minutes",
            pairing_path().expect("path").display()
        )
    );
}

/// The lost-code fallback with a withdraw that lands pins its success-arm
/// sentence by exact words, so a reword of the approved copy cannot ship green.
#[test]
fn a_lost_code_line_with_a_withdrawn_code_pins_its_sentence() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("tray"), Tier::View, false).expect("mint the code");
    let err = withdraw_lost(&pending, None).expect_err("the withdraw lands");
    assert_eq!(
        err.to_string(),
        "the pairing code for 'tray' never reached its reader; it was withdrawn"
    );
}

/// The same arm under a write error renders the io error's Display in a
/// parenthetical, pinned exactly against the real message the helper produces.
#[test]
fn a_lost_code_line_with_a_write_error_pins_the_cause_and_withdrawal() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("tray"), Tier::View, false).expect("mint the code");
    let write_err = std::io::Error::other("full disk");
    let err = withdraw_lost(&pending, Some(write_err)).expect_err("the withdraw lands");
    assert_eq!(
        err.to_string(),
        "the pairing code for 'tray' never reached its reader (full disk); it was withdrawn"
    );
}

/// `Withdrawn::NotOurs` from `withdraw` means a newer `pair` replaced the code before
/// anyone read it; the message says replaced, not withdrawn, by exact words.
#[test]
fn a_lost_code_line_on_a_replaced_code_says_replaced() {
    let _home = HomeSandbox::new();
    let first = begin(&name("tray"), Tier::View, false).expect("first code");
    begin(&name("tray"), Tier::View, false).expect("a newer pair replaces it");
    let err = withdraw_lost(&first, None).expect_err("the code is already gone");
    assert_eq!(
        err.to_string(),
        "the pairing code for 'tray' never reached its reader; a newer `clauth devices pair` had already replaced it"
    );
}

/// The replaced sentence under a write error still renders the parenthetical,
/// pinned exactly against the real message the helper produces.
#[test]
fn a_lost_code_line_with_a_write_error_and_a_replaced_code_pins_its_sentence() {
    let _home = HomeSandbox::new();
    let first = begin(&name("tray"), Tier::View, false).expect("first code");
    begin(&name("tray"), Tier::View, false).expect("a newer pair replaces it");
    let write_err = std::io::Error::other("full disk");
    let err = withdraw_lost(&first, Some(write_err)).expect_err("the code is already gone");
    assert_eq!(
        err.to_string(),
        "the pairing code for 'tray' never reached its reader (full disk); a newer `clauth devices pair` had already replaced it"
    );
}

// ── sessions grant ─────────────────────────────────────────────────────────

/// A code minted with the grant carries it into the redeemed device; a code
/// minted without it redeems to a device with the grant off.
#[test]
fn a_pairing_code_carries_the_sessions_grant() {
    for sessions in [false, true] {
        let _home = HomeSandbox::new();
        let pending = begin(&name("phone"), Tier::Control, sessions).expect("begin");
        let Redeemed::Paired { token, .. } = redeem(pending.code()).expect("redeem") else {
            panic!("the right code must pair");
        };
        let device = devices::authenticate(Some(&token))
            .expect("read")
            .expect("the minted token verifies");
        assert_eq!(device.sessions, sessions, "the grant rides the pairing");
        assert!(live_pairing().is_none(), "a redeemed code is gone");
    }
}

/// A pending file written by a build before the sessions field existed (no
/// key) redeems to an ungranted device, not a refused pairing.
#[test]
fn a_pre_sessions_pairing_file_redeems_ungranted() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::Control, true).expect("begin");
    let path = pairing_path().expect("path");
    let mut body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
    body.as_object_mut().expect("object").remove("sessions");
    std::fs::write(&path, body.to_string()).expect("strip the key");

    let Redeemed::Paired { token, .. } = redeem(pending.code()).expect("redeem") else {
        panic!("a pre-field pending file must still pair");
    };
    let device = devices::authenticate(Some(&token))
        .expect("read")
        .expect("the minted token verifies");
    assert!(!device.sessions, "a missing key reads as the grant off");
}

fn origins(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|entry| (*entry).to_owned()).collect()
}

#[test]
fn a_pairing_link_joins_the_app_page_the_published_address_and_the_code() {
    let link = pair_link(
        Some("https://app.example.net"),
        &origins(&["https://other.example.org"]),
        None,
        Some(("box.tail1234.ts.net", 8443)),
        "K7QM-2XPA",
    );
    assert_eq!(
        link,
        PairLink::Link(
            "https://app.example.net/#daemon=box.tail1234.ts.net:8443&code=K7QM-2XPA".to_owned()
        )
    );
}

#[test]
fn a_pairing_link_keeps_the_app_pages_own_path_and_one_slash() {
    for (app_url, expected) in [
        (
            "https://app.example.net/",
            "https://app.example.net/#daemon=box.example.net:9443&code=K7QM-2XPA",
        ),
        (
            "https://example.net/clauth/",
            "https://example.net/clauth/#daemon=box.example.net:9443&code=K7QM-2XPA",
        ),
    ] {
        let link = pair_link(
            Some(app_url),
            &[],
            None,
            Some(("box.example.net", 9443)),
            "K7QM-2XPA",
        );
        assert_eq!(
            link,
            PairLink::Link(expected.to_owned()),
            "app_url {app_url:?}"
        );
    }
}

#[test]
fn a_public_address_outranks_the_address_the_daemon_published() {
    let link = pair_link(
        Some("https://app.example.net"),
        &[],
        Some("clauth.example.net:443"),
        Some(("box.tail1234.ts.net", 8443)),
        "K7QM-2XPA",
    );
    assert_eq!(
        link,
        PairLink::Link(
            "https://app.example.net/#daemon=clauth.example.net:443&code=K7QM-2XPA".to_owned()
        )
    );
}

#[test]
fn a_public_address_alone_builds_the_link_with_no_daemon_listening() {
    let link = pair_link(
        Some("https://app.example.net"),
        &[],
        Some("clauth.example.net:443"),
        None,
        "K7QM-2XPA",
    );
    assert_eq!(
        link,
        PairLink::Link(
            "https://app.example.net/#daemon=clauth.example.net:443&code=K7QM-2XPA".to_owned()
        )
    );
}

#[test]
fn no_published_address_and_no_public_address_builds_no_link() {
    let link = pair_link(
        Some("https://app.example.net"),
        &[],
        None,
        None,
        "K7QM-2XPA",
    );
    assert_eq!(link, PairLink::NoAddress);
}

#[test]
fn an_unset_app_url_takes_the_single_app_origins_entry() {
    let link = pair_link(
        None,
        &origins(&["https://pwa.example.net"]),
        None,
        Some(("box.example.net", 8443)),
        "K7QM-2XPA",
    );
    assert_eq!(
        link,
        PairLink::Link(
            "https://pwa.example.net/#daemon=box.example.net:8443&code=K7QM-2XPA".to_owned()
        )
    );
}

#[test]
fn an_unset_app_url_with_several_origins_builds_no_link() {
    let link = pair_link(
        None,
        &origins(&["https://pwa.example.net", "https://other.example.org"]),
        None,
        Some(("box.example.net", 8443)),
        "K7QM-2XPA",
    );
    assert_eq!(link, PairLink::SeveralOrigins);
}

#[test]
fn an_unset_app_url_with_no_origins_builds_no_link() {
    let link = pair_link(
        None,
        &[],
        None,
        Some(("box.example.net", 8443)),
        "K7QM-2XPA",
    );
    assert_eq!(link, PairLink::NoAppUrl);
}

#[test]
fn the_serve_table_reads_app_url_and_public_address() {
    let serve: crate::profile::ServeSettings = toml::from_str(
        "app_url = \"https://app.example.net\"\npublic_address = \"clauth.example.net:443\"\n",
    )
    .expect("the table parses");
    assert_eq!(serve.app_url.as_deref(), Some("https://app.example.net"));
    assert_eq!(
        serve.public_address.as_deref(),
        Some("clauth.example.net:443")
    );
    let unset: crate::profile::ServeSettings = toml::from_str("").expect("an empty table parses");
    assert_eq!(unset.app_url, None);
    assert_eq!(unset.public_address, None);
}

/// `[serve]` with the two pairing keys and `app_origins` set as given.
fn serve(
    app_url: Option<&str>,
    app_origins: &[&str],
    public_address: Option<&str>,
) -> ServeSettings {
    ServeSettings {
        app_url: app_url.map(str::to_owned),
        app_origins: crate::profile::AppOrigins {
            entries: origins(app_origins),
            unreadable: Vec::new(),
        },
        public_address: public_address.map(str::to_owned),
        ..ServeSettings::default()
    }
}

/// A running daemon whose `--listen` API published `box.tail1234.ts.net:8443`.
fn around(serve: ServeSettings) -> Surroundings {
    Surroundings {
        daemon_absent: false,
        serve: Ok(serve),
        listen: Some(ListenSlot {
            host: "box.tail1234.ts.net".to_owned(),
            port: 8443,
        }),
    }
}

/// What [`announce`] wrote for a view code minted for `phone`: its stdout,
/// its stderr, and the code itself.
fn announced(show: Show, around: &Surroundings) -> (String, String, String) {
    let pending = begin(&name("phone"), Tier::View, false).expect("mint");
    let mut out = Vec::new();
    let err = crate::out::ErrCapture::new();
    {
        let _capture = err.capture_here();
        announce(&mut out, &pending, false, show, around).expect("announce");
    }
    (
        String::from_utf8(out).expect("utf-8 stdout"),
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        pending.code().to_string(),
    )
}

const TTL_LINE: &str = "clauth: enter the code on the device within 5 minutes to pair 'phone' \
                        (view); Ctrl-C withdraws it\n";

fn link_for(code: &str) -> String {
    format!("https://app.example.net/#daemon=box.tail1234.ts.net:8443&code={code}")
}

#[test]
fn a_piped_pair_prints_the_code_alone_and_no_link() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(Some("https://app.example.net"), &[], None)),
    );
    assert_eq!(out, format!("{code}\n"), "stdout carries the code alone");
    assert_eq!(err, TTL_LINE, "a stderr that is no terminal gets no link");
}

#[test]
fn a_terminal_pair_prints_the_qr_code_and_the_link_on_stderr() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(Some("https://app.example.net"), &[], None)),
    );
    let link = link_for(&code);
    let qr = render_qr(&link).expect("the link fits a QR code");
    assert!(!qr.is_empty(), "the QR code draws something");
    assert_eq!(out, format!("{code}\n"), "stdout carries the code alone");
    assert_eq!(
        err,
        format!("{qr}\nclauth: pairing link: {link}\n{TTL_LINE}"),
    );
}

#[test]
fn no_qr_keeps_the_link_and_drops_the_qr_code() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: false,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(Some("https://app.example.net"), &[], None)),
    );
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(
        err,
        format!("clauth: pairing link: {}\n{TTL_LINE}", link_for(&code)),
    );
}

/// `pair`'s flags land in [`Show`] field by field: `--no-qr` inverts into the
/// QR switch and `--json` stays its own. A flipped mapping would print the QR
/// code under `--no-qr` with every rendering test still green.
#[test]
fn show_maps_the_json_and_no_qr_flags_onto_its_fields() {
    for (json, no_qr, terminal, columns, want) in [
        (
            false,
            false,
            true,
            Some(80),
            Show {
                json: false,
                qr: true,
                terminal: true,
                columns: Some(80),
            },
        ),
        (
            true,
            false,
            false,
            None,
            Show {
                json: true,
                qr: true,
                terminal: false,
                columns: None,
            },
        ),
        (
            false,
            true,
            true,
            Some(120),
            Show {
                json: false,
                qr: false,
                terminal: true,
                columns: Some(120),
            },
        ),
        (
            true,
            true,
            false,
            None,
            Show {
                json: true,
                qr: false,
                terminal: false,
                columns: None,
            },
        ),
    ] {
        assert_eq!(
            Show::from_flags(json, no_qr, terminal, columns),
            want,
            "json {json}, no_qr {no_qr}, terminal {terminal}, columns {columns:?}"
        );
    }
}

#[test]
fn json_prints_the_code_and_the_link_and_a_null_link_when_there_is_none() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: true,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, _, code) = announced(
        show,
        &around(serve(Some("https://app.example.net"), &[], None)),
    );
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(
        parsed,
        serde_json::json!({"code": code, "link": link_for(&code)}),
    );
    assert!(out.ends_with("}\n"), "one line: {out:?}");

    let unlinked = Surroundings {
        listen: None,
        ..around(serve(Some("https://app.example.net"), &[], None))
    };
    let (out, _, code) = announced(show, &unlinked);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(parsed, serde_json::json!({"code": code, "link": null}));
}

#[test]
fn with_no_daemon_there_is_no_link_and_the_no_daemon_line_prints() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let absent = Surroundings {
        daemon_absent: true,
        serve: Ok(serve(Some("https://app.example.net"), &[], None)),
        listen: None,
    };
    let (out, err, code) = announced(show, &absent);
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(
        err,
        format!(
            "{TTL_LINE}clauth: no clauth daemon is running here, so nothing can redeem the \
             code; start one with `clauth daemon --listen`\n"
        ),
    );
}

#[test]
fn with_no_daemon_a_public_address_still_builds_no_link() {
    let _home = HomeSandbox::new();
    let absent = Surroundings {
        daemon_absent: true,
        serve: Ok(serve(
            Some("https://app.example.net"),
            &[],
            Some("clauth.example.net:443"),
        )),
        listen: None,
    };
    let terminal = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(terminal, &absent);
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(
        err,
        format!(
            "{TTL_LINE}clauth: no clauth daemon is running here, so nothing can redeem the \
             code; start one with `clauth daemon --listen`\n"
        ),
    );
    let json = Show {
        json: true,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, _, code) = announced(json, &absent);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(parsed, serde_json::json!({"code": code, "link": null}));
}

#[test]
fn several_origins_and_no_app_url_print_the_line_naming_app_url() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(
            None,
            &["https://pwa.example.net", "https://other.example.org"],
            None,
        )),
    );
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: [serve] app_origins lists several origins; set \
             [serve] app_url to the one that is the app's page\n{TTL_LINE}"
        ),
    );
}

/// A running daemon whose feed holds no `listen` slot gets one line naming a
/// fix for each common cause, since the feed cannot tell them apart: no
/// `--listen`, sent to the in-place restart (a plain `clauth daemon --listen`
/// beside a running daemon exits at once), or a certificate naming no single
/// DNS host, sent to `[serve] public_address`.
#[test]
fn a_daemon_publishing_no_address_prints_the_line_naming_each_fix() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let unpublished = Surroundings {
        listen: None,
        ..around(serve(Some("https://app.example.net"), &[], None))
    };
    let (out, err, code) = announced(show, &unpublished);
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: the running daemon publishes no address (it runs \
             without --listen, or its certificate names no single DNS host); restart it \
             with `clauth daemon --replace --listen`, or, if it already listens, set \
             [serve] public_address to a host:port its certificate covers\n{TTL_LINE}"
        ),
    );
}

/// `--json` carries the link where a script reads it, so a `null` link there
/// gets the same line naming the key as a terminal run, though stderr is no
/// terminal; a plain run with no terminal shows no link either way, so it
/// prints no such line.
#[test]
fn a_json_run_without_a_terminal_still_names_the_key_its_null_link_needs() {
    let _home = HomeSandbox::new();
    let several = around(serve(
        None,
        &["https://pwa.example.net", "https://other.example.org"],
        None,
    ));
    let json = Show {
        json: true,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, err, code) = announced(json, &several);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(parsed, serde_json::json!({"code": code, "link": null}));
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: [serve] app_origins lists several origins; set \
             [serve] app_url to the one that is the app's page\n{TTL_LINE}"
        ),
    );

    let piped = Show {
        json: false,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, err, code) = announced(piped, &several);
    assert_eq!(out, format!("{code}\n"));
    assert_eq!(err, TTL_LINE);
}

/// Under `--json` with no terminal the link rides the stdout object alone: its
/// stderr line and its QR carry the live code, so they stay terminal-only even
/// where the reason line for a missing link now prints.
#[test]
fn a_json_run_without_a_terminal_prints_the_link_only_in_its_stdout_object() {
    let _home = HomeSandbox::new();
    let json = Show {
        json: true,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, err, code) = announced(
        json,
        &around(serve(Some("https://app.example.net"), &[], None)),
    );
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(
        parsed,
        serde_json::json!({"code": code, "link": link_for(&code)}),
    );
    assert_eq!(err, TTL_LINE);
}

/// A `profiles.toml` that does not read leaves the link `null`, and a `--json`
/// run with no terminal names that cause as a terminal run does.
#[test]
fn a_json_run_without_a_terminal_names_an_unreadable_profiles_file() {
    let _home = HomeSandbox::new();
    let unreadable = Surroundings {
        daemon_absent: false,
        serve: Err("expected `=`, found newline at line 3".to_owned()),
        listen: None,
    };
    let json = Show {
        json: true,
        qr: true,
        terminal: false,
        columns: None,
    };
    let (out, err, code) = announced(json, &unreadable);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("stdout is one JSON object");
    assert_eq!(parsed, serde_json::json!({"code": code, "link": null}));
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: profiles.toml does not read: expected `=`, found newline \
             at line 3\n{TTL_LINE}"
        ),
    );
}

/// A pairing link holds the live code, so its `Debug` redacts it as `Code`'s
/// does: a formatter is how a credential reaches a log line or an assert
/// message.
#[test]
fn a_pairing_link_never_formats_its_code() {
    let link = PairLink::Link(link_for("K7QM-2XPA"));
    assert_eq!(format!("{link:?}"), "Link(<redacted>)");
    assert_eq!(format!("{:?}", PairLink::NoAddress), "NoAddress");
}

/// The QR code read back module by module: a light quiet zone of four modules
/// around exactly the symbol that encodes the link. Two modules per character
/// cell, light drawn as block: `█` both light, ` ` both dark, `▀` the top
/// light, `▄` the bottom light.
#[test]
fn the_qr_code_draws_the_links_own_symbol_inside_a_light_quiet_zone() {
    let link = "https://app.example.net/#daemon=box.tail1234.ts.net:8443&code=K7QM-2XPA";
    let drawn = render_qr(link).expect("the link fits a QR code");
    let symbol = qrcode::QrCode::new(link.as_bytes()).expect("the oracle encodes the link");
    let width = symbol.width();
    let side = width + 8;
    let mut rows: Vec<Vec<bool>> = Vec::new();
    for line in drawn.lines() {
        let (mut top, mut bottom) = (Vec::new(), Vec::new());
        for cell in line.chars() {
            let (up, down) = match cell {
                '█' => (true, true),
                ' ' => (false, false),
                '▀' => (true, false),
                '▄' => (false, true),
                other => panic!("{other:?} is no half-block cell"),
            };
            top.push(up);
            bottom.push(down);
        }
        rows.push(top);
        rows.push(bottom);
    }
    // An odd side leaves the last cell row's bottom half unused.
    rows.truncate(side);
    assert_eq!(rows.len(), side, "one row per module, quiet zone included");
    let colors = symbol.to_colors();
    for (y, row) in rows.iter().enumerate() {
        assert_eq!(
            row.len(),
            side,
            "row {y} spans the symbol and its quiet zone"
        );
        for (x, light) in row.iter().enumerate() {
            let inside = (4..4 + width).contains(&x) && (4..4 + width).contains(&y);
            let want_light = !inside || colors[(y - 4) * width + (x - 4)] == qrcode::Color::Light;
            assert_eq!(*light, want_light, "module ({x}, {y})");
        }
    }
}

// ── the read side of the published listen slot ─────────────────────────────

/// Write the feed a daemon writes, built from `live` through the same
/// [`crate::daemon::status_json::build_status`] its tick calls, into the
/// sandbox's `status.json`.
fn write_feed(live: &crate::daemon::LiveStores) {
    let config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    let body = crate::daemon::status_json::build_status(
        &config,
        60_000,
        Some(&live.snapshot().signals()),
        false,
    );
    let dir = clauth_dir().expect("clauth dir");
    std::fs::create_dir_all(&dir).expect("create the clauth dir");
    std::fs::write(
        dir.join("status.json"),
        serde_json::to_vec_pretty(&body).expect("the writer's encoding"),
    )
    .expect("write the feed");
}

/// `pair` reads the slot back off the feed: the field name and shape the
/// writer emits, `null` when the writer served no listener, and nothing when
/// no feed is on disk.
#[test]
fn published_listen_reads_the_slot_the_daemon_wrote() {
    let _home = HomeSandbox::new();
    assert_eq!(
        crate::daemon::published_listen(),
        None,
        "no feed on disk publishes nothing"
    );

    let live = crate::daemon::LiveStores::default();
    write_feed(&live);
    assert_eq!(
        crate::daemon::published_listen(),
        None,
        "the writer's `listen: null` reads as no address"
    );

    live.listen
        .set(ListenSlot {
            host: "box.tail1234.ts.net".to_owned(),
            port: 8443,
        })
        .expect("the first listen slot");
    write_feed(&live);
    assert_eq!(
        crate::daemon::published_listen(),
        Some(ListenSlot {
            host: "box.tail1234.ts.net".to_owned(),
            port: 8443,
        }),
        "the slot the daemon published, read back field for field"
    );
}

/// With no daemon holding the singleton, a feed left behind names a listener
/// nobody runs: [`Surroundings::read`] drops it, so `pair` builds no link and
/// says no daemon is running.
#[test]
fn surroundings_read_drops_a_feed_with_no_daemon_to_serve_it() {
    let _home = HomeSandbox::new();
    let live = crate::daemon::LiveStores::default();
    live.listen
        .set(ListenSlot {
            host: "stale.example.net".to_owned(),
            port: 8443,
        })
        .expect("the first listen slot");
    write_feed(&live);

    let around = Surroundings::read();
    assert!(
        around.daemon_absent,
        "no lock file in the sandbox is positively no daemon"
    );
    assert_eq!(
        around.listen, None,
        "a feed a gone daemon wrote names no live listener"
    );
}

// ── the no-link arms and the QR's width on a terminal ──────────────────────

/// What [`announce`] wrote for `pending` under `show`: its stdout and stderr.
fn announce_pending(pending: &Pending, show: Show, around: &Surroundings) -> (String, String) {
    let mut out = Vec::new();
    let err = crate::out::ErrCapture::new();
    {
        let _capture = err.capture_here();
        announce(&mut out, pending, false, show, around).expect("announce");
    }
    (
        String::from_utf8(out).expect("utf-8 stdout"),
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
    )
}

/// A `[serve] app_url` the link cannot carry prints the one line naming it and
/// names the reason, never a half-built link.
#[test]
fn a_bad_app_url_prints_the_line_naming_app_url() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(Some("http://app.example.net"), &[], None)),
    );
    assert_eq!(out, format!("{code}\n"), "stdout carries the code alone");
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: [serve] app_url \"http://app.example.net\" does not \
             count: its scheme is not https\n{TTL_LINE}"
        ),
    );
}

/// A `[serve] public_address` that is no `host:port` prints the one line
/// naming it and its reason.
#[test]
fn a_bad_public_address_prints_the_line_naming_public_address() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(
        show,
        &around(serve(
            Some("https://app.example.net"),
            &[],
            Some("https://host:443"),
        )),
    );
    assert_eq!(out, format!("{code}\n"), "stdout carries the code alone");
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: [serve] public_address \"https://host:443\" does not \
             count: it has a scheme; it takes host:port alone\n{TTL_LINE}"
        ),
    );
}

/// The one counted `app_origins` entry being plain http (loopback, which the
/// API accepts) prints the line naming `app_url` as the page to set.
#[test]
fn a_plain_http_app_origin_prints_the_line_naming_app_url() {
    let _home = HomeSandbox::new();
    let show = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: None,
    };
    let (out, err, code) = announced(show, &around(serve(None, &["http://127.0.0.1:8080"], None)));
    assert_eq!(out, format!("{code}\n"), "stdout carries the code alone");
    assert_eq!(
        err,
        format!(
            "clauth: no pairing link: the one [serve] app_origins entry \
             \"http://127.0.0.1:8080\" is plain http, which a phone cannot open; set [serve] \
             app_url to the app's https page\n{TTL_LINE}"
        ),
    );
}

/// A terminal narrower than the symbol skips the QR with one line saying so,
/// and the link still prints; a terminal exactly the symbol's width draws it.
#[test]
fn a_terminal_narrower_than_the_qr_skips_it_and_says_so() {
    let _home = HomeSandbox::new();
    let pending = begin(&name("phone"), Tier::View, false).expect("mint");
    let around = around(serve(Some("https://app.example.net"), &[], None));
    let link = link_for(&pending.code().to_string());
    let qr = render_qr(&link).expect("the link fits a QR code");
    // One column per module, the four-module quiet zone included: the
    // oracle's own geometry, never the renderer's output measured back.
    let columns = u16::try_from(
        qrcode::QrCode::new(link.as_bytes())
            .expect("the oracle encodes the link")
            .width()
            + 8,
    )
    .expect("a QR symbol fits u16 columns");

    let narrow = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: Some(columns - 1),
    };
    let (out, err) = announce_pending(&pending, narrow, &around);
    assert_eq!(
        out,
        format!("{}\n", pending.code()),
        "stdout carries the code alone"
    );
    assert_eq!(
        err,
        format!(
            "clauth: the terminal is too narrow for the QR code: it needs {columns} columns \
             and this one has {}; pass --no-qr to drop it\nclauth: pairing link: {link}\n\
             {TTL_LINE}",
            columns - 1
        ),
    );

    let exact = Show {
        json: false,
        qr: true,
        terminal: true,
        columns: Some(columns),
    };
    let (_, err) = announce_pending(&pending, exact, &around);
    assert_eq!(
        err,
        format!("{qr}\nclauth: pairing link: {link}\n{TTL_LINE}"),
        "a terminal exactly as wide as the symbol draws it"
    );
}
