use super::*;

// 2026-11-06T21:20:00Z, the clock every merge below judges "still running" by.
const NOW: i64 = 1_794_000_000;
// 2026-11-10T09:00:00Z: a weekly reset ahead of NOW.
const WEEK_RESET: i64 = 1_794_301_200;
const WEEK_RESET_ISO: &str = "2026-11-10T09:00:00+00:00";
// The stored body was fetched 50 minutes before NOW, in epoch ms.
const BODY_AT_MS: u64 = 1_793_997_000_000;

fn reading(used: f64, reset: i64) -> Reading {
    Reading {
        used_percentage: used,
        resets_at: reset,
    }
}

fn weekly(used: f64, reset: i64, seen_at_ms: u64) -> Spooled {
    Spooled::new(None, Some(reading(used, reset)), seen_at_ms).expect("a reading")
}

fn window(used: f64, resets_at: &str) -> UsageWindow {
    UsageWindow {
        utilization: used,
        resets_at: Some(resets_at.to_owned()),
    }
}

/// A polled body: a 7d window plus what only `/usage` reads, a plan, a
/// per-model cap and extra usage.
fn body(seven: Option<UsageWindow>) -> UsageInfo {
    serde_json::from_value(serde_json::json!({
        "plan": {"subscription_status": "active"},
        "weekly_scoped": [{"label": "Opus", "utilization": 12.0, "resets_at": WEEK_RESET_ISO}],
        "extra_usage": {"is_enabled": true, "monthly_limit": 50.0, "used_credits": 3.0},
    }))
    .map(|mut info: UsageInfo| {
        info.seven_day = seven;
        info.fetched_at = Some(BODY_AT_MS);
        info
    })
    .expect("a body")
}

fn as_json(info: &UsageInfo) -> serde_json::Value {
    serde_json::to_value(info).expect("serializes")
}

/// The reading dates the window it read and nothing else: the body's own
/// stamp, which dates the per-model cap and extra usage, stays the fetch's.
#[test]
fn a_newer_reading_of_the_same_window_raises_the_body_and_dates_only_that_window() {
    let prev = body(Some(window(30.0, "2026-11-10T09:00:00.783034+00:00")));
    let landed = land_on(
        Some(&prev),
        &weekly(41.0, WEEK_RESET, BODY_AT_MS + 60_000),
        NOW,
    )
    .expect("a reading newer than the body lands");
    let mut expected = prev;
    expected.seven_day = Some(window(41.0, "2026-11-10T09:00:00.783034+00:00"));
    expected.seven_day_read_at = Some(1_793_997_060_000);
    assert_eq!(as_json(&landed), as_json(&expected));
    assert_eq!(
        as_json(&landed)["fetched_at"],
        serde_json::json!(1_793_997_000_000u64),
        "the fetch's stamp stays the body's"
    );
}

#[test]
fn a_lower_newer_reading_keeps_the_higher_figure_under_the_readings_date() {
    let prev = body(Some(window(50.0, WEEK_RESET_ISO)));
    let landed =
        land_on(Some(&prev), &weekly(41.0, WEEK_RESET, BODY_AT_MS + 1), NOW).expect("lands");
    let mut expected = prev;
    expected.seven_day_read_at = Some(1_793_997_000_001);
    assert_eq!(as_json(&landed), as_json(&expected));
}

/// Each window is judged against its own read time: a reading newer than the
/// fetch but older than a window a later reading already dated leaves that
/// window, and still lands on the other one.
#[test]
fn a_reading_lands_only_on_the_windows_read_before_it() {
    let mut prev = body(Some(window(30.0, WEEK_RESET_ISO)));
    prev.seven_day_read_at = Some(BODY_AT_MS + 100);
    let both = |seen_at_ms| {
        Spooled::new(
            Some(reading(20.0, NOW + 3_600)),
            Some(reading(90.0, WEEK_RESET)),
            seen_at_ms,
        )
        .expect("a reading")
    };

    let landed = land_on(Some(&prev), &both(BODY_AT_MS + 50), NOW).expect("the 5h lands");
    let mut expected = prev.clone();
    expected.five_hour = Some(window(20.0, "2026-11-06T22:20:00+00:00"));
    expected.five_hour_read_at = Some(1_793_997_000_050);
    assert_eq!(as_json(&landed), as_json(&expected));

    let mut read_later = prev;
    read_later.five_hour = Some(window(20.0, "2026-11-06T22:20:00+00:00"));
    read_later.five_hour_read_at = Some(BODY_AT_MS + 100);
    assert!(
        land_on(Some(&read_later), &both(BODY_AT_MS + 100), NOW).is_none(),
        "a reading no newer than either window's own read lands nothing"
    );
}

#[test]
fn a_reading_no_newer_than_the_body_changes_nothing() {
    let prev = body(Some(window(30.0, WEEK_RESET_ISO)));
    assert!(land_on(Some(&prev), &weekly(90.0, WEEK_RESET, BODY_AT_MS - 1), NOW).is_none());
    assert!(land_on(Some(&prev), &weekly(90.0, WEEK_RESET, BODY_AT_MS), NOW).is_none());
}

#[test]
fn a_later_reset_starts_the_new_window() {
    // the body still holds last week's window, already lapsed
    let prev = body(Some(window(97.0, "2026-11-06T21:19:00+00:00")));
    let landed = land_on(
        Some(&prev),
        &weekly(2.0, 1_794_604_740, BODY_AT_MS + 5),
        NOW,
    )
    .expect("lands");
    assert_eq!(
        as_json(&landed)["seven_day"],
        serde_json::json!({"utilization": 2.0, "resets_at": "2026-11-13T21:19:00+00:00"})
    );
}

#[test]
fn a_reading_of_an_earlier_or_lapsed_window_lands_nothing() {
    let prev = body(Some(window(5.0, "2026-11-17T09:00:00+00:00")));
    assert!(land_on(Some(&prev), &weekly(97.0, WEEK_RESET, BODY_AT_MS + 5), NOW).is_none());
    assert!(land_on(Some(&prev), &weekly(40.0, NOW, BODY_AT_MS + 5), NOW).is_none());
    let bad =
        Spooled::new(None, Some(reading(f64::NAN, WEEK_RESET)), BODY_AT_MS + 5).expect("a reading");
    assert!(land_on(Some(&prev), &bad, NOW).is_none());
}

#[test]
fn a_reading_fills_a_window_the_body_lacks_and_a_body_never_read() {
    let landed = land_on(None, &weekly(35.0, WEEK_RESET, 7), NOW).expect("lands");
    let expected = UsageInfo {
        seven_day: Some(window(35.0, WEEK_RESET_ISO)),
        seven_day_read_at: Some(7),
        ..UsageInfo::default()
    };
    assert_eq!(as_json(&landed), as_json(&expected));
}

#[test]
fn a_plan_without_a_5h_limit_keeps_its_5h_window_empty() {
    let five =
        Spooled::new(Some(reading(20.0, NOW + 3_600)), None, BODY_AT_MS + 5).expect("a reading");
    let mut marked = body(None);
    marked.no_five_hour_limit = true;
    assert!(land_on(Some(&marked), &five, NOW).is_none());
    let plain = land_on(Some(&body(None)), &five, NOW).expect("lands");
    assert_eq!(
        as_json(&plain)["five_hour"],
        serde_json::json!({"utilization": 20.0, "resets_at": "2026-11-06T22:20:00+00:00"})
    );
}

#[test]
fn a_spooled_reading_names_no_window_or_a_finite_one() {
    assert!(Spooled::new(None, None, 1).is_none());
    assert!(Reading::new(f64::NAN, 1.0).is_none());
    assert!(Reading::new(-1.0, 1.0).is_none());
    assert!(Reading::new(1.0, f64::INFINITY).is_none());
    assert!(Reading::new(1.0, 0.0).is_none());
    assert_eq!(Reading::new(35.0, 99.9), Some(reading(35.0, 99)));
}

#[test]
fn should_report_a_figure_once_per_profile() {
    let name = "observed-report-test-profile";
    assert!(first_report(name, "5h - / 7d 91%"));
    assert!(!first_report(name, "5h - / 7d 91%"));
    assert!(first_report(name, "5h - / 7d 92%"));
    assert!(first_report(
        "another-observed-report-test",
        "5h - / 7d 92%"
    ));
}

fn profile(home: &crate::testutil::HomeSandbox, name: &str) -> ProfileName {
    crate::testutil::register_names(&[name]);
    let name = ProfileName::from(name);
    std::fs::create_dir_all(home.home().join(".clauth/profiles").join(name.as_str())).unwrap();
    name
}

fn spool_names(name: &ProfileName) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(spool_dir(name).unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn every_repaint_of_one_reply_is_one_spool_file() {
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "w");
    spool(&name, &weekly(35.0, WEEK_RESET, 1_000)).unwrap();
    spool(&name, &weekly(35.0, WEEK_RESET, 1_000)).unwrap();
    assert_eq!(spool_names(&name), ["00000000000000001000.json"]);
    // a subagent's reply since raised the figure the same reply time carries
    spool(&name, &weekly(36.0, WEEK_RESET, 1_000)).unwrap();
    spool(&name, &weekly(36.0, WEEK_RESET, 2_000)).unwrap();
    assert_eq!(
        spool_names(&name),
        ["00000000000000001000.json", "00000000000000002000.json"]
    );
    let read: Vec<Option<Spooled>> = spooled(&name).into_iter().map(|(_, r)| r).collect();
    assert_eq!(
        read,
        [
            Some(weekly(36.0, WEEK_RESET, 1_000)),
            Some(weekly(36.0, WEEK_RESET, 2_000))
        ]
    );
}

#[test]
fn a_full_spool_takes_no_new_reading() {
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "full");
    for at in 1..=256 {
        spool(&name, &weekly(1.0, WEEK_RESET, at)).unwrap();
    }
    spool(&name, &weekly(1.0, WEEK_RESET, 257)).unwrap();
    assert_eq!(spool_names(&name).len(), 256);
    assert!(!spool_names(&name).contains(&"00000000000000000257.json".to_owned()));
}

/// The same-window boundary: a reading whose reset sits exactly
/// [`SAME_WINDOW_SECS`] from the stored one names the same window (the stored
/// reset stands, the higher figure wins); one second further starts a new one.
#[test]
fn a_reset_exactly_at_the_same_window_boundary_folds_into_the_stored_window() {
    let prev = body(Some(window(30.0, WEEK_RESET_ISO)));
    let at = BODY_AT_MS + 60_000;
    let folded = land_on(Some(&prev), &weekly(41.0, WEEK_RESET + 600, at), NOW)
        .expect("a newer reading lands");
    assert_eq!(
        folded
            .seven_day
            .as_ref()
            .map(|w| (w.utilization, w.resets_at.as_deref())),
        Some((41.0, Some(WEEK_RESET_ISO))),
        "600 s off is the same window: the stored reset stands, the higher figure wins"
    );
    let fresh = land_on(Some(&prev), &weekly(20.0, WEEK_RESET + 601, at), NOW)
        .expect("a newer reading lands");
    let reset = epoch_secs_to_iso(WEEK_RESET + 601);
    assert_eq!(
        fresh
            .seven_day
            .as_ref()
            .map(|w| (w.utilization, w.resets_at.as_deref())),
        Some((20.0, Some(reset.as_str()))),
        "601 s off is a new window: the reading's own reset and figure"
    );
}

/// The cap counts the reading SLOTS `spooled` lists, not every entry in the
/// dir: a write's temp sibling or a foreign file takes no room from a reading,
/// while a non-parsing `.json` holds its own.
#[test]
fn the_spool_cap_counts_only_the_files_that_are_readings() {
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "junk");
    let dir = spool_dir(&name).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..256 {
        std::fs::write(dir.join(format!("junk-{i}.txt")), b"x").unwrap();
    }
    spool(&name, &weekly(1.0, WEEK_RESET, 300)).unwrap();
    assert!(
        spool_names(&name).contains(&"00000000000000000300.json".to_owned()),
        "entries `spooled` never lists take no room: {:?}",
        spool_names(&name)
    );

    // A non-parsing `.json` is one of `spooled`'s names, so it takes a slot:
    // 256 of them fill the cap and the next reading is refused.
    let full = profile(&home, "junkjson");
    let dir = spool_dir(&full).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..256 {
        std::fs::write(dir.join(format!("{i:020}.json")), br#"{"schema":2}"#).unwrap();
    }
    spool(&full, &weekly(1.0, WEEK_RESET, 300)).unwrap();
    assert!(
        !spool_names(&full).contains(&"00000000000000000300.json".to_owned()),
        "a non-parsing `.json` holds its slot: {:?}",
        spool_names(&full)
    );
}

#[test]
fn the_spool_lists_oldest_first_and_reads_nothing_but_a_reading() {
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "list");
    spool(&name, &weekly(2.0, WEEK_RESET, 20)).unwrap();
    spool(&name, &weekly(1.0, WEEK_RESET, 10)).unwrap();
    let dir = spool_dir(&name).unwrap();
    std::fs::write(dir.join(".00000000000000000030.json.tmp.1.2"), b"{}").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    std::fs::write(
        dir.join("00000000000000000040.json"),
        br#"{"schema":2,"seen_at_ms":40}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("00000000000000000050.json"),
        vec![b' '; 4 * 1024 + 1],
    )
    .unwrap();
    let listed: Vec<(String, Option<Spooled>)> = spooled(&name)
        .into_iter()
        .map(|(p, r)| (p.file_name().unwrap().to_string_lossy().into_owned(), r))
        .collect();
    assert_eq!(
        listed,
        [
            (
                "00000000000000000010.json".to_owned(),
                Some(weekly(1.0, WEEK_RESET, 10))
            ),
            (
                "00000000000000000020.json".to_owned(),
                Some(weekly(2.0, WEEK_RESET, 20))
            ),
            ("00000000000000000040.json".to_owned(), None),
            ("00000000000000000050.json".to_owned(), None),
        ]
    );
}

#[cfg(unix)]
#[test]
fn the_spool_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "perm");
    spool(&name, &weekly(1.0, WEEK_RESET, 1)).unwrap();
    let dir = spool_dir(&name).unwrap();
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let file = dir.join("00000000000000000001.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn an_oauth_forget_drops_the_undrained_spool() {
    let home = crate::testutil::HomeSandbox::new();
    let name = profile(&home, "forgotten");
    spool(&name, &weekly(1.0, WEEK_RESET, 1)).unwrap();
    crate::usage::forget_disk(&name, crate::usage::Half::ThirdParty);
    assert_eq!(spooled(&name).len(), 1, "another half's forget keeps it");
    crate::usage::forget_disk(&name, crate::usage::Half::OAuth);
    assert_eq!(spooled(&name), Vec::<(PathBuf, Option<Spooled>)>::new());
    assert!(!spool_dir(&name).unwrap().exists());
}
