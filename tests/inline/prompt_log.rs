//! One year's prompt counts, over made-up logs on a made-up clock. Every
//! expected figure is worked out by hand from the UTC instants in the fixture:
//! the zone is +01:00, and +02:00 while its summer time runs.

use super::*;

use chrono::{FixedOffset, MappedLocalTime, NaiveDateTime};

/// Central European time over 2025 to 2027, by its published change instants.
/// Only the direction the reader may use works: an instant has one local time,
/// a local time can have two instants or none.
#[derive(Clone)]
struct Berlin;

impl Berlin {
    const SUMMERS: [(&str, &str); 3] = [
        ("2025-03-30T01:00:00", "2025-10-26T01:00:00"),
        ("2026-03-29T01:00:00", "2026-10-25T01:00:00"),
        ("2027-03-28T01:00:00", "2027-10-31T01:00:00"),
    ];
}

impl TimeZone for Berlin {
    type Offset = FixedOffset;

    fn from_offset(_: &FixedOffset) -> Self {
        Self
    }

    fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
        panic!("{local} is local: only an instant has one offset")
    }

    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
        panic!("{local} is local: only an instant has one offset")
    }

    fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
        panic!("{utc} names no instant")
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        let summer = Self::SUMMERS.iter().any(|(from, to)| {
            let instant = |s: &str| s.parse::<NaiveDateTime>().expect("a change instant");
            (instant(from)..instant(to)).contains(utc)
        });
        FixedOffset::east_opt(if summer { 7200 } else { 3600 }).expect("an offset")
    }
}

fn instant(utc: &str) -> DateTime<Utc> {
    utc.parse().expect("a UTC instant")
}

fn date(s: &str) -> NaiveDate {
    s.parse().expect("a date")
}

fn time(s: &str) -> NaiveTime {
    s.parse().expect("a time")
}

/// `path` in a spelling absolute on the machine the tests run on: `/srv/ada`
/// on unix, `C:\srv\ada` on Windows, where every project a log writes has a
/// drive.
fn rooted(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{}", path.replace('/', "\\"))
    } else {
        path.to_string()
    }
}

/// A folder name as the reader builds it: a folder with its own name.
fn named(name: &str) -> FolderName {
    FolderName {
        name: name.to_owned(),
        home: false,
    }
}

/// A line of Claude Code's log.
fn claude(utc: &str, text: &str, project: &str, session: &str) -> String {
    serde_json::json!({
        "display": text,
        "pastedContents": {},
        "timestamp": instant(utc).timestamp_millis(),
        "project": project,
        "sessionId": session,
    })
    .to_string()
}

/// A line of codex's log.
fn codex(utc: &str, text: &str, session: &str) -> String {
    serde_json::json!({
        "session_id": session,
        "ts": instant(utc).timestamp(),
        "text": text,
    })
    .to_string()
}

/// Claude Code lines that differ in their instant alone.
fn typed_at(instants: &[&str]) -> Vec<String> {
    let garden = rooted("/srv/code/garden");
    instants
        .iter()
        .map(|utc| claude(utc, "fix the gate", &garden, "s1"))
        .collect()
}

/// A dir for the logs, none written yet.
struct Logs(tempfile::TempDir);

impl Logs {
    fn empty() -> Self {
        Self(tempfile::tempdir().expect("a temp dir"))
    }

    fn new(claude: &[String], codex: &[String]) -> Self {
        let logs = Self::empty();
        std::fs::write(logs.claude_log(), claude.join("\n")).expect("write Claude Code's log");
        std::fs::write(logs.codex_log(), codex.join("\n")).expect("write codex's log");
        logs
    }

    fn claude_log(&self) -> std::path::PathBuf {
        self.0.path().join("claude.jsonl")
    }

    /// The one codex log `new` writes.
    fn codex_log(&self) -> std::path::PathBuf {
        self.0.path().join("codex.jsonl")
    }

    /// One more codex log, named `name`, beside the first.
    fn codex_log_named(&self, name: &str) -> std::path::PathBuf {
        self.0.path().join(name)
    }

    fn read(&self, today: &str) -> YearPrompts {
        self.read_codex(&[self.codex_log().as_path()], today)
    }

    /// Reads Claude Code's log with `codex` as the codex logs.
    fn read_codex(&self, codex: &[&Path], today: &str) -> YearPrompts {
        read_2026(&self.claude_log(), codex, today)
    }
}

/// 2026 as the zone's clock showed it, for a user whose home is `/srv/ada`,
/// spelled absolutely on the machine the tests run on.
fn read_2026(claude: &Path, codex: &[&Path], today: &str) -> YearPrompts {
    let home = rooted("/srv/ada");
    let sources = Sources {
        claude_log: claude,
        codex_logs: codex,
        home: Path::new(&home),
    };
    year_prompts(&sources, 2026, &Berlin, date(today))
}

fn read_claude(lines: &[String], today: &str) -> YearPrompts {
    Logs::new(lines, &[]).read(today)
}

fn no_prompts() -> YearPrompts {
    YearPrompts {
        total: 0,
        by_hour: [0; 24],
        by_day: BTreeMap::new(),
        longest_run: None,
        busiest_evening: None,
        latest_night: None,
        first: None,
        logs_start_earlier: false,
        shares: None,
        median_gap: None,
        words: [
            (Word::Please, 0),
            (Word::Thanks, 0),
            (Word::Continue, 0),
            (Word::Hi, 0),
            (Word::Wtf, 0),
        ],
        folders: Vec::new(),
        unreadable: Vec::new(),
    }
}

/// `by_hour` from its non-zero hours.
fn hours(filled: &[(usize, u64)]) -> [u64; 24] {
    let mut all = [0; 24];
    for &(hour, prompts) in filled {
        all[hour] = prompts;
    }
    all
}

// ── the total, the hours and the days ────────────────────────────────────────

#[test]
fn the_total_holds_the_prompts_dated_in_the_year_on_the_local_clock() {
    let year = Logs::new(
        &typed_at(&[
            "2025-12-31T22:59:59.999Z", // Dec 31 2025, 23:59:59
            "2025-12-31T23:00:00Z",     // Jan 1 2026, 00:00, still 2025 in UTC
            "2026-12-31T22:59:59.999Z", // Dec 31 2026, 23:59:59
            "2026-12-31T23:00:00Z",     // Jan 1 2027, 00:00, still 2026 in UTC
        ]),
        &[
            codex("2025-12-31T22:59:59Z", "one", "c1"),
            codex("2026-06-15T10:00:00Z", "two", "c1"),
            codex("2026-12-31T23:00:00Z", "three", "c1"),
        ],
    )
    .read("2027-01-05");

    assert_eq!(year.total, 3);
    assert_eq!(
        year.by_day,
        BTreeMap::from([
            (date("2026-01-01"), 1),
            (date("2026-06-15"), 1),
            (date("2026-12-31"), 1),
        ])
    );
    assert_eq!(year.by_hour, hours(&[(0, 1), (12, 1), (23, 1)]));
}

#[test]
fn each_prompt_lands_on_the_hour_its_own_clock_showed() {
    let year = read_claude(
        &typed_at(&[
            "2026-03-29T00:59:59Z", // 01:59:59, the last second of winter time
            "2026-03-29T01:00:00Z", // 03:00: the clock skipped 02:00 to 02:59
            "2026-07-14T10:30:00Z", // 12:30 in summer
            "2026-10-25T00:30:00Z", // 02:30, the first time round
            "2026-10-25T01:30:00Z", // 02:30 again, after the change back
            "2026-12-14T10:30:00Z", // 11:30 in winter
        ]),
        "2026-12-20",
    );

    assert_eq!(
        year.by_hour,
        hours(&[(1, 1), (2, 2), (3, 1), (11, 1), (12, 1)])
    );
    assert_eq!(
        year.by_day,
        BTreeMap::from([
            (date("2026-03-29"), 2),
            (date("2026-07-14"), 1),
            (date("2026-10-25"), 2),
            (date("2026-12-14"), 1),
        ])
    );
    assert_eq!(year.total, 6);
}

#[test]
fn a_prompt_is_text_that_is_no_bare_command() {
    for (text, counted) in [
        ("fix the gate", 1),
        ("  fix  ", 1),
        ("/review continue x", 1),
        ("/review\ncontinue", 1),
        ("look at /model", 1),
        ("that worked!", 1),
        ("", 0),
        (" \n\t ", 0),
        ("/model", 0),
        ("  /usage \n", 0),
        ("/", 0),
        ("!ls -la", 0),
        ("  ! ls", 0),
        ("!", 0),
    ] {
        let utc = "2026-06-15T10:00:00Z";
        let in_claude = Logs::new(&[claude(utc, text, "/srv/code/garden", "s1")], &[]);
        let in_codex = Logs::new(&[], &[codex(utc, text, "c1")]);
        assert_eq!(in_claude.read("2026-12-20").total, counted, "{text:?}");
        assert_eq!(in_codex.read("2026-12-20").total, counted, "{text:?}");
    }
}

// ── the longest run ──────────────────────────────────────────────────────────

fn run(days: u64, first: &str, last: &str, then: AfterRun) -> Run {
    Run {
        days,
        first: date(first),
        last: date(last),
        then,
    }
}

/// Prompts at noon on each day.
fn run_over(days: &[&str], today: &str) -> Option<Run> {
    let noons: Vec<String> = days.iter().map(|d| format!("{d}T11:00:00Z")).collect();
    let noons: Vec<&str> = noons.iter().map(String::as_str).collect();
    read_claude(&typed_at(&noons), today).longest_run
}

#[test]
fn the_longest_run_is_followed_by_the_silence_up_to_the_next_prompt() {
    // Out of order, across a month's end, with a shorter later run.
    let days = [
        "2026-05-01",
        "2026-04-29",
        "2026-04-30",
        "2026-05-06",
        "2026-05-07",
        "2026-04-29",
    ];
    assert_eq!(
        run_over(&days, "2026-12-20"),
        Some(run(
            3,
            "2026-04-29",
            "2026-05-01",
            AfterRun::Silence { days: 4 }
        ))
    );
}

#[test]
fn equal_runs_give_the_latest() {
    let days = ["2026-05-01", "2026-05-02", "2026-05-04", "2026-05-05"];
    assert_eq!(
        run_over(&days, "2026-12-20"),
        Some(run(
            2,
            "2026-05-04",
            "2026-05-05",
            AfterRun::Silence { days: 228 }
        ))
    );
}

#[test]
fn a_run_that_reached_yesterday_still_runs() {
    let days = ["2026-12-18", "2026-12-19"];
    for (today, then) in [
        ("2026-12-19", AfterRun::StillRunning),
        ("2026-12-20", AfterRun::StillRunning),
        ("2026-12-21", AfterRun::Silence { days: 1 }),
        ("2026-12-22", AfterRun::Silence { days: 2 }),
    ] {
        assert_eq!(
            run_over(&days, today),
            Some(run(2, "2026-12-18", "2026-12-19", then)),
            "on {today}"
        );
    }
}

/// The recap opens in January too, when the year's last run is judged by what
/// the next year's lines say.
#[test]
fn a_run_at_the_years_end_is_judged_by_the_next_years_prompts() {
    for (next, today, then) in [
        ("2027-01-01", "2027-01-05", AfterRun::IntoNextYear),
        ("2027-01-03", "2027-01-05", AfterRun::Silence { days: 2 }),
        ("2027-01-04", "2027-01-01", AfterRun::StillRunning),
    ] {
        assert_eq!(
            run_over(&["2026-12-30", "2026-12-31", next, "2027-01-04"], today),
            Some(run(2, "2026-12-30", "2026-12-31", then)),
            "next prompt on {next}, read on {today}"
        );
    }
    assert_eq!(
        run_over(&["2026-12-30", "2026-12-31"], "2027-01-05"),
        Some(run(
            2,
            "2026-12-30",
            "2026-12-31",
            AfterRun::Silence { days: 4 }
        ))
    );
}

#[test]
fn a_run_counts_no_day_outside_the_year() {
    assert_eq!(
        run_over(
            &["2025-12-30", "2025-12-31", "2026-01-01", "2026-01-02"],
            "2026-12-20"
        ),
        Some(run(
            2,
            "2026-01-01",
            "2026-01-02",
            AfterRun::Silence { days: 351 }
        ))
    );
}

/// A bare command is no prompt, so it neither makes a day nor ends a silence.
#[test]
fn a_command_ends_no_silence() {
    let mut lines = typed_at(&["2026-05-01T10:00:00Z", "2026-05-09T10:00:00Z"]);
    lines.push(claude("2026-05-10T10:00:00Z", "/model", "/srv/a", "s1"));
    lines.push(claude("2027-01-01T10:00:00Z", "/model", "/srv/a", "s1"));
    assert_eq!(
        read_claude(&lines, "2026-05-13").longest_run,
        Some(run(
            1,
            "2026-05-09",
            "2026-05-09",
            AfterRun::Silence { days: 3 }
        ))
    );
}

// ── evenings ─────────────────────────────────────────────────────────────────

#[test]
fn the_busiest_evening_runs_past_midnight_and_keeps_its_date() {
    let garden = rooted("/srv/code/garden");
    let shed = rooted("/srv/code/shed");
    let year = Logs::new(
        &[
            // The last one first: the order of the lines is not the order of the day.
            claude("2026-08-14T00:31:00Z", "five", &shed, "s2"), // 02:31, Aug 14
            claude("2026-08-13T21:10:00Z", "one", &garden, "s1"), // 23:10
            claude("2026-08-13T21:50:00Z", "two", &garden, "s1"), // 23:50
            claude("2026-08-14T03:00:00Z", "six", &garden, "s1"), // 05:00, the next day
            claude("2026-08-12T10:00:00Z", "zero", &garden, "s1"), // the day before
            claude("2026-08-13T02:59:00Z", "zero", &garden, "s1"), // 04:59, the day before
        ],
        &[codex("2026-08-13T22:05:00Z", "three", "c1")], // 00:05, Aug 14
    )
    .read("2026-12-20");

    assert_eq!(
        year.busiest_evening,
        Some(BusiestEvening {
            date: date("2026-08-13"),
            prompts: 4,
            first: time("23:10:00"),
            last: time("02:31:00"),
            by_hour: vec![(23, 2), (0, 1), (1, 0), (2, 1)],
            folder: Some(named("garden")),
        })
    );
}

#[test]
fn an_evening_starts_at_five() {
    let year = read_claude(
        &typed_at(&["2026-08-13T03:00:00Z", "2026-08-14T02:59:59Z"]),
        "2026-12-20",
    );
    let evening = year.busiest_evening.expect("an evening");
    assert_eq!(evening.date, date("2026-08-13"));
    assert_eq!(evening.prompts, 2);
    assert_eq!(
        (evening.first, evening.last),
        (time("05:00:00"), time("04:59:59"))
    );
    assert_eq!(evening.by_hour.first(), Some(&(5, 1)));
    assert_eq!(evening.by_hour.last(), Some(&(4, 1)));
    assert_eq!(evening.by_hour.len(), 24);
}

#[test]
fn equally_busy_evenings_give_the_latest() {
    let year = read_claude(
        &typed_at(&[
            "2026-09-02T18:00:00Z",
            "2026-09-02T18:01:00Z",
            "2026-09-01T18:00:00Z",
            "2026-09-01T18:01:00Z",
            "2026-09-03T18:00:00Z",
        ]),
        "2026-12-20",
    );
    let evening = year.busiest_evening.expect("an evening");
    assert_eq!((evening.date, evening.prompts), (date("2026-09-02"), 2));
}

/// 02:50 summer time comes before 02:10 winter time.
#[test]
fn first_and_last_follow_the_instants_not_the_clock() {
    let year = read_claude(
        &typed_at(&["2026-10-25T01:10:00Z", "2026-10-25T00:50:00Z"]),
        "2026-12-20",
    );
    let evening = year.busiest_evening.expect("an evening");
    assert_eq!(
        (evening.first, evening.last),
        (time("02:50:00"), time("02:10:00"))
    );
    assert_eq!(evening.by_hour, vec![(2, 2)]);
}

#[test]
fn the_busiest_evening_names_a_folder_that_holds_half_of_it() {
    let at = |n: usize, project: &str| {
        let project = rooted(project);
        claude(&format!("2026-09-01T18:0{n}:00Z"), "go", &project, "s1")
    };
    let nameless = |n: usize| codex(&format!("2026-09-01T18:1{n}:00Z"), "go", "c1");
    let folder = |claude: &[String], codex: &[String]| {
        let evening = Logs::new(claude, codex).read("2026-12-20").busiest_evening;
        evening
            .expect("an evening")
            .folder
            .map(|f| f.as_str().to_owned())
    };

    // Exactly half, the rest typed in codex.
    assert_eq!(
        folder(&[at(0, "/srv/shed")], &[nameless(0)]).as_deref(),
        Some("shed")
    );
    // Under half, though no other folder has more.
    assert_eq!(
        folder(&[at(0, "/srv/shed")], &[nameless(0), nameless(1)]),
        None
    );
    // Half each: the first by name, whichever came first.
    assert_eq!(
        folder(&[at(0, "/srv/shed"), at(1, "/srv/garden")], &[]).as_deref(),
        Some("garden")
    );
    assert_eq!(folder(&[], &[nameless(0)]), None);
}

#[test]
fn the_latest_night_is_the_latest_clock_time_before_five() {
    let year = read_claude(
        &typed_at(&[
            "2026-06-02T02:40:00Z", // 04:40
            "2026-06-20T01:15:00Z", // 03:15, a later date
            "2026-07-01T03:00:00Z", // 05:00: a morning
            "2026-07-02T21:59:00Z", // 23:59: not past midnight
        ]),
        "2026-12-20",
    );
    assert_eq!(
        year.latest_night,
        Some(LatestNight {
            evening: date("2026-06-01"),
            time: time("04:40:00"),
        })
    );
}

#[test]
fn equally_late_nights_give_the_latest_date() {
    let year = read_claude(
        &typed_at(&[
            "2026-06-10T02:40:00Z",
            "2026-11-03T03:40:00Z", // 04:40 in winter
            "2026-06-02T02:40:00Z",
        ]),
        "2026-12-20",
    );
    let night = year.latest_night.expect("a late night");
    assert_eq!(
        (night.evening, night.time),
        (date("2026-11-02"), time("04:40:00"))
    );
}

#[test]
fn midnight_is_night_and_five_is_not() {
    let night = |utc: &str| read_claude(&typed_at(&[utc]), "2026-12-20").latest_night;
    assert_eq!(
        night("2026-06-01T22:00:00Z"),
        Some(LatestNight {
            evening: date("2026-06-01"),
            time: time("00:00:00"),
        })
    );
    assert_eq!(night("2026-06-01T03:00:00Z"), None);
    assert_eq!(night("2026-06-01T21:59:59Z"), None);
}

/// A prompt just past the year's first midnight is the year's, and its evening
/// still began the day before.
#[test]
fn the_years_first_night_belongs_to_december() {
    let year = read_claude(&typed_at(&["2026-01-01T01:00:00Z"]), "2026-12-20");
    assert_eq!(
        year.latest_night,
        Some(LatestNight {
            evening: date("2025-12-31"),
            time: time("02:00:00"),
        })
    );
    let evening = year.busiest_evening.expect("an evening");
    assert_eq!((evening.date, evening.prompts), (date("2025-12-31"), 1));
}

// ── the first prompt ─────────────────────────────────────────────────────────

#[test]
fn the_first_prompt_is_the_earliest_of_both_logs() {
    let garden_dir = rooted("/srv/code/garden");
    let later_dir = rooted("/srv/code/shed");
    let garden = claude("2026-01-03T00:12:00Z", "one", &garden_dir, "s1");
    let later = claude("2026-01-04T10:00:00Z", "two", &later_dir, "s1");
    let year = Logs::new(
        &[later.clone(), garden.clone()],
        &[codex("2026-01-05T10:00:00Z", "three", "c1")],
    )
    .read("2026-12-20");
    assert_eq!(
        year.first,
        Some(FirstPrompt {
            date: date("2026-01-03"),
            time: time("01:12:00"),
            folder: Some(named("garden")),
        })
    );

    let year = Logs::new(
        &[later, garden],
        &[codex("2026-01-02T10:00:00Z", "three", "c1")],
    )
    .read("2026-12-20");
    assert_eq!(
        year.first,
        Some(FirstPrompt {
            date: date("2026-01-02"),
            time: time("11:00:00"),
            folder: None,
        })
    );
}

#[test]
fn any_dated_line_before_the_year_says_the_logs_start_earlier() {
    let first = claude("2026-01-03T10:00:00Z", "one", "/srv/a", "s1");
    let earlier = |claude: &[String], codex: &[String]| {
        let year = Logs::new(claude, codex).read("2026-12-20");
        assert_eq!(year.total, 1);
        year.logs_start_earlier
    };
    let with = |line: String| [first.clone(), line];

    assert!(!earlier(std::slice::from_ref(&first), &[]));
    // Dec 31, 23:59:59; a command is a dated line.
    let eve = claude("2025-12-31T22:59:59Z", "/model", "/srv/a", "s1");
    assert!(earlier(&with(eve), &[]));
    let long_ago = claude("2021-05-01T10:00:00Z", "one", "/srv/a", "s1");
    assert!(earlier(&with(long_ago), &[]));
    let in_codex = codex("2025-11-01T10:00:00Z", "one", "c1");
    assert!(earlier(std::slice::from_ref(&first), &[in_codex]));
    // Jan 1, 00:00 on the local clock, 2025 only in UTC.
    let new_year = claude("2025-12-31T23:00:00Z", "/model", "/srv/a", "s1");
    assert!(!earlier(&with(new_year), &[]));
    let next_year = claude("2027-02-01T10:00:00Z", "two", "/srv/a", "s1");
    assert!(!earlier(&with(next_year), &[]));
}

// ── shares and pauses ────────────────────────────────────────────────────────

#[test]
fn shares_split_at_ten_five_and_nine() {
    let year = read_claude(
        &typed_at(&[
            "2026-08-12T19:59:59Z", // 21:59, a Wednesday: neither
            "2026-08-12T20:00:00Z", // 22:00: night
            "2026-08-13T02:59:59Z", // 04:59: night
            "2026-08-13T03:00:00Z", // 05:00: early
            "2026-08-13T06:59:59Z", // 08:59: early
            "2026-08-13T07:00:00Z", // 09:00: neither
            "2026-08-13T07:01:00Z",
            "2026-08-13T22:00:00Z", // 00:00: night
        ]),
        "2026-12-20",
    );
    assert_eq!(
        year.shares,
        Some(Shares {
            night: 0.375,
            early: 0.25,
            weekend: 0.0,
        })
    );
}

#[test]
fn the_weekend_is_saturday_and_sunday_on_the_calendar() {
    let year = read_claude(
        &typed_at(&[
            "2026-08-14T21:59:59Z", // Friday, 23:59
            "2026-08-14T22:00:00Z", // Saturday, 00:00, though its evening is Friday's
            "2026-08-15T10:00:00Z", // Saturday
            "2026-08-16T21:59:59Z", // Sunday, 23:59
            "2026-08-16T22:00:00Z", // Monday, 00:00
        ]),
        "2026-12-20",
    );
    assert_eq!(
        year.shares,
        Some(Shares {
            night: 0.8,
            early: 0.0,
            weekend: 0.6,
        })
    );
}

#[test]
fn the_median_gap_is_over_consecutive_prompts_of_one_session() {
    let in_claude = |second: u32, session: &str, text: &str| {
        let utc = format!("2026-06-15T10:{:02}:{:02}Z", second / 60, second % 60);
        claude(&utc, text, "/srv/a", session)
    };
    let in_codex = |second: u32, session: &str| {
        codex(&format!("2026-06-15T10:00:{second:02}Z"), "go", session)
    };
    let gap = |claude: &[String], codex: &[String]| {
        Logs::new(claude, codex).read("2026-12-20").median_gap
    };

    // Two sessions interleaved: 10 and 100 in one, 40 in the other.
    let three = [
        in_claude(0, "s1", "go"),
        in_claude(5, "s2", "go"),
        in_claude(10, "s1", "go"),
        in_claude(45, "s2", "go"),
        in_claude(60, "s1", "/model"),
        in_claude(110, "s1", "go"),
    ];
    assert_eq!(gap(&three, &[]), Some(Duration::from_secs(40)));
    // A fourth of 15 in codex: the middle two are 15 and 40.
    assert_eq!(
        gap(&three, &[in_codex(0, "c1"), in_codex(15, "c1")]),
        Some(Duration::from_millis(27_500))
    );
    // Two prompts at once are no pause at all, and that is a gap of 0.
    assert_eq!(
        gap(&[], &[in_codex(7, "c1"), in_codex(7, "c1")]),
        Some(Duration::ZERO)
    );
    // One prompt per session, the same id in both logs included.
    assert_eq!(
        gap(
            &[in_claude(0, "s1", "go"), in_claude(9, "s2", "go")],
            &[in_codex(30, "s1")]
        ),
        None
    );
    // A clock set back measures nothing; the pauses on either side do.
    let set_back = [
        in_claude(30, "s1", "go"),
        in_claude(10, "s1", "go"),
        in_claude(16, "s1", "go"),
    ];
    assert_eq!(gap(&set_back, &[]), Some(Duration::from_secs(6)));
    // Pauses are whole seconds, so 1.9 s is 1.
    let close = [
        claude("2026-06-15T10:00:00.000Z", "go", "/srv/a", "s1"),
        claude("2026-06-15T10:00:01.900Z", "go", "/srv/a", "s1"),
    ];
    assert_eq!(gap(&close, &[]), Some(Duration::from_secs(1)));
}

#[test]
fn a_gap_across_the_years_edge_is_not_the_years() {
    let year = read_claude(
        &typed_at(&[
            "2025-12-31T22:59:50Z",
            "2025-12-31T23:00:00Z",
            "2026-12-31T22:59:50Z",
            "2026-12-31T23:00:00Z",
        ]),
        "2027-01-05",
    );
    // From Jan 1, 00:00:00 to Dec 31, 23:59:50.
    assert_eq!(year.median_gap, Some(Duration::from_secs(31_535_990)));
}

// ── words and folders ────────────────────────────────────────────────────────

#[test]
fn listed_words_count_once_per_prompt() {
    const PLEASE: [u64; 5] = [1, 0, 0, 0, 0];
    const THANKS: [u64; 5] = [0, 1, 0, 0, 0];
    const CONTINUE: [u64; 5] = [0, 0, 1, 0, 0];
    const HI: [u64; 5] = [0, 0, 0, 1, 0];
    const WTF: [u64; 5] = [0, 0, 0, 0, 1];
    const NONE: [u64; 5] = [0; 5];
    for (text, counts) in [
        ("fix it please", PLEASE),
        ("PLEASE, please, pls", PLEASE),
        ("plz fix", PLEASE),
        ("(pls)", PLEASE),
        ("/fix it,please", PLEASE),
        ("pleased with the displeasure", NONE),
        ("set please_retry", NONE),
        ("Thanks!", THANKS),
        ("ok\nthx", THANKS),
        ("thank you, thanksgiving", NONE),
        ("what. WTF?", WTF),
        ("wtfm", NONE),
        ("please, wtf, thanks", [1, 1, 0, 0, 1]),
        // Only a prompt that is nothing but the word.
        ("continue", CONTINUE),
        (" Continue... ", CONTINUE),
        ("continue !", CONTINUE),
        ("CONTINUE\u{2026}", CONTINUE),
        ("continue\u{ff0c}", CONTINUE), // a fullwidth comma
        ("continue \u{2014}", CONTINUE),
        ("hi\u{2019}", HI),
        ("hi\u{301c}", HI), // a wave dash
        ("hi ~", HI),
        ("hi \u{1f44b}", NONE), // a waving hand is no punctuation
        ("h\u{e9}", NONE),
        ("continue please", PLEASE),
        ("/review continue", NONE),
        ("and continue", NONE),
        ("continued", NONE),
        ("hi", HI),
        ("Hi!", HI),
        ("hi there", NONE),
        ("oh hi", NONE),
        ("hi1", NONE),
        ("hi hi", NONE),
        ("\"hi\"", NONE),
    ] {
        let year = read_claude(
            &[claude("2026-06-15T10:00:00Z", text, "/srv/a", "s1")],
            "2026-12-20",
        );
        assert_eq!(year.words.map(|(_, count)| count), counts, "{text:?}");
    }
}

#[test]
fn word_counts_add_up_over_both_logs_of_the_year() {
    let year = Logs::new(
        &[
            claude("2026-06-15T10:00:00Z", "please", "/srv/a", "s1"),
            claude("2025-06-15T10:00:00Z", "please", "/srv/a", "s1"),
            claude("2026-06-15T10:01:00Z", "continue", "/srv/a", "s1"),
        ],
        &[
            codex("2026-06-15T10:00:00Z", "pls and thx", "c1"),
            codex("2026-06-15T10:01:00Z", "! please", "c1"),
        ],
    )
    .read("2026-12-20");
    assert_eq!(
        year.words,
        [
            (Word::Please, 2),
            (Word::Thanks, 1),
            (Word::Continue, 1),
            (Word::Hi, 0),
            (Word::Wtf, 0),
        ]
    );
}

#[test]
fn folders_count_by_name_most_prompts_first() {
    let projects = [
        rooted("/srv/ada/shed"),
        rooted("/mnt/backup/shed/"),
        rooted("/srv/ada/garden"),
        rooted("/srv/ada"),
        rooted("/srv/ada/"),
        rooted("/srv/ada/attic"),
        rooted("/"),
        rooted("/srv/ada/garden/.."),
        String::new(),
    ];
    let lines: Vec<String> = projects
        .iter()
        .map(|project| claude("2026-06-15T10:00:00Z", "go", project, "s1"))
        .chain([claude("2025-06-15T10:00:00Z", "go", "/srv/old", "s1")])
        .collect();
    let year = Logs::new(&lines, &[codex("2026-06-15T10:00:00Z", "go", "c1")]).read("2026-12-20");

    let folders: Vec<(&str, u64)> = year
        .folders
        .iter()
        .map(|(name, prompts)| (name.as_str(), *prompts))
        .collect();
    assert_eq!(
        folders,
        [("home", 2), ("shed", 2), ("attic", 1), ("garden", 1)]
    );
    assert_eq!(year.total, 10);
}

// ── lines and logs that cannot be read ───────────────────────────────────────

const MARKER: &str = "xyzzy-marker-plugh";

/// Lines neither log can be read from, each holding the marker where a careless
/// error would quote it.
fn bad_lines() -> Vec<(&'static str, Vec<u8>)> {
    let m = MARKER;
    let json = |line: String| line.into_bytes();
    // Every other field of both logs, so that the one under test is at fault.
    let claude = r#""pastedContents":{},"project":"/srv/a","sessionId":"s1""#;
    let codex = r#""session_id":"c1""#;
    let at = r#""timestamp":1781517600000,"ts":1781517600"#;
    let both = format!("{claude},{codex}");
    let text = format!(r#""display":"{m}","text":"{m}""#);
    let mut not_utf8 = json(format!(r#"{{{both},{at},"display":"{m}"#));
    not_utf8.extend_from_slice(b"\xff\xfe\",\"text\":\"\xff\"}");
    vec![
        ("not JSON", json(format!("{m} {m}"))),
        (
            "cut short",
            json(format!(r#"{{{both},{at},"display":"{m}"#)),
        ),
        ("two on a line", json(format!("{{{both},{at},{text}}} {m}"))),
        ("empty", Vec::new()),
        ("JSON, but no object", json(format!(r#""{m}""#))),
        (
            "an array",
            json(format!(r#"["{m}",1781517600000,"/srv/a","s1"]"#)),
        ),
        (
            "an array in codex's order",
            json(format!(r#"["{m}",1781517600,"c1"]"#)),
        ),
        ("no time", json(format!("{{{both},{text}}}"))),
        (
            "a time that is text",
            json(format!(r#"{{{both},{text},"timestamp":"{m}","ts":"{m}"}}"#)),
        ),
        (
            "a time past the calendar",
            json(format!(
                r#"{{{both},{text},"timestamp":9223372036854775807,"ts":9223372036854775807}}"#
            )),
        ),
        (
            "a time far past the year",
            json(format!(
                r#"{{{both},{text},"timestamp":8000000000000000,"ts":8000000000000}}"#
            )),
        ),
        (
            "no time at all, as zero",
            json(format!(r#"{{{both},{text},"timestamp":0,"ts":0}}"#)),
        ),
        (
            "a time before 1970",
            json(format!(
                r#"{{{both},{text},"timestamp":-8000000000000000,"ts":-8000000000000}}"#
            )),
        ),
        ("no text", json(format!("{{{both},{at}}}"))),
        (
            "text that is a list",
            json(format!(
                r#"{{{both},{at},"display":["{m}"],"text":["{m}"]}}"#
            )),
        ),
        (
            "a session that is a list",
            json(format!(
                r#"{{"project":"/srv/a","sessionId":["{m}"],"session_id":["{m}"],{at},{text}}}"#
            )),
        ),
        ("not UTF-8", not_utf8),
    ]
}

/// Each bad line between two good ones, in both logs at once.
#[test]
fn a_bad_line_costs_only_itself() {
    for (what, bad) in bad_lines() {
        let between = |before: String, after: String| {
            let mut log = before.into_bytes();
            log.push(b'\n');
            log.extend_from_slice(&bad);
            log.push(b'\n');
            log.extend_from_slice(after.as_bytes());
            log
        };
        let good = |utc: &str| claude(utc, "go", "/srv/code/garden", "s1");
        let logs = Logs::empty();
        std::fs::write(
            logs.claude_log(),
            between(good("2026-06-15T09:00:00Z"), good("2026-06-15T09:00:20Z")),
        )
        .expect("write Claude Code's log");
        std::fs::write(
            logs.codex_log(),
            between(
                codex("2026-06-15T09:10:00Z", "go", "c1"),
                codex("2026-06-15T09:10:30Z", "go", "c1"),
            ),
        )
        .expect("write codex's log");

        let year = logs.read("2026-12-20");
        assert_eq!(year.total, 4, "{what}");
        assert!(!year.logs_start_earlier, "{what}");
        assert_eq!(year.by_hour, hours(&[(11, 4)]), "{what}");
        assert_eq!(year.median_gap, Some(Duration::from_secs(25)), "{what}");
    }
}

/// Both tools write these fields on every line; a prompt without them is still
/// a typed prompt, only with no folder and no session.
#[test]
fn a_line_without_a_folder_or_a_session_is_still_a_prompt() {
    let claude_line = r#"{"display":"please","timestamp":1781517600000}"#;
    let codex_line = r#"{"text":"please","ts":1781517600}"#;
    let year = Logs::new(
        &[claude_line.to_string(), claude_line.to_string()],
        &[codex_line.to_string(), codex_line.to_string()],
    )
    .read("2026-12-20");
    assert_eq!(year.total, 4);
    assert_eq!(year.folders, []);
    assert_eq!(year.median_gap, None);
}

#[test]
fn a_project_that_is_no_text_costs_its_line() {
    let line = r#"{"display":"please","timestamp":1781517600000,"project":7}"#;
    assert_eq!(read_claude(&[line.to_string()], "2026-12-20").total, 0);
}

/// A 50 MB line is skipped whole, its tail never read as a line of its own.
#[test]
fn a_line_of_50_mb_costs_only_itself() {
    let mut huge = claude("2026-06-15T10:00:00Z", "go", "/srv/a", "s1");
    let padding = "a ".repeat(25 * 1024 * 1024);
    huge.insert_str(huge.len() - 1, &format!(r#","padding":"{padding}""#));
    let lines = [
        claude("2026-06-15T09:00:00Z", "go", "/srv/a", "s1"),
        huge,
        claude("2026-06-15T11:00:00Z", "go", "/srv/a", "s1"),
    ];
    let year = read_claude(&lines, "2026-12-20");
    assert_eq!(year.by_hour, hours(&[(11, 1), (13, 1)]));
}

/// A long paste is an ordinary prompt up to the cap, newline included.
#[test]
fn a_line_counts_up_to_the_cap() {
    let cap = usize::try_from(LINE_CAP).expect("the cap fits");
    let of_length = |len: usize| {
        let bare = claude("2026-06-15T10:00:00Z", "", "/srv/a", "s1").len();
        let line = claude(
            "2026-06-15T10:00:00Z",
            &"a".repeat(len - bare),
            "/srv/a",
            "s1",
        );
        assert_eq!(line.len(), len);
        line
    };
    let next = claude("2026-06-15T11:00:00Z", "go", "/srv/a", "s1");
    let total = |len: usize| read_claude(&[of_length(len), next.clone()], "2026-12-20").total;
    assert_eq!(total(cap - 1), 2);
    assert_eq!(total(cap), 1);
}

/// The cap counts a line's newline, and a log's last line has none: a line
/// exactly the cap long is within it, one byte more is over.
#[test]
fn a_last_line_of_the_caps_length_is_read() {
    let cap = usize::try_from(LINE_CAP).expect("the cap fits");
    let of_length = |len: usize| {
        let bare = claude("2026-06-15T10:00:00Z", "", "/srv/a", "s1").len();
        let line = claude(
            "2026-06-15T10:00:00Z",
            &"a".repeat(len - bare),
            "/srv/a",
            "s1",
        );
        assert_eq!(line.len(), len);
        line
    };
    let total = |len: usize, newline: bool| {
        let logs = Logs::empty();
        let mut line = of_length(len);
        if newline {
            line.push('\n');
        }
        std::fs::write(logs.claude_log(), line).expect("write the log");
        logs.read("2026-12-20").total
    };
    assert_eq!(total(cap - 1, false), 1);
    assert_eq!(total(cap, false), 1);
    assert_eq!(total(cap + 1, false), 0);
    assert_eq!(total(cap - 1, true), 1);
    assert_eq!(total(cap, true), 0);
    assert_eq!(total(cap + 1, true), 0);
}

#[test]
fn windows_line_ends_and_a_missing_last_newline_lose_nothing() {
    let logs = Logs::empty();
    let one = claude("2026-06-15T10:00:00Z", "one", "/srv/a", "s1");
    let two = claude("2026-06-15T11:00:00Z", "two", "/srv/a", "s1");
    std::fs::write(logs.claude_log(), format!("{one}\r\n\r\n{two}")).expect("write the log");
    assert_eq!(logs.read("2026-12-20").total, 2);
}

#[test]
fn a_missing_or_empty_log_holds_no_prompts() {
    assert_eq!(Logs::empty().read("2026-12-20"), no_prompts());
    assert_eq!(Logs::new(&[], &[]).read("2026-12-20"), no_prompts());

    let logs = Logs::empty();
    let line = codex("2026-06-15T10:00:00Z", "go", "c1");
    std::fs::write(logs.codex_log(), line).expect("write codex's log");
    assert_eq!(logs.read("2026-12-20").total, 1);

    let logs = Logs::empty();
    std::fs::write(logs.claude_log(), &typed_at(&["2026-06-15T10:00:00Z"])[0])
        .expect("write Claude Code's log");
    assert_eq!(logs.read("2026-12-20").total, 1);
}

/// Reads with `path` as each log in turn, the other one good, and gives what
/// each read got. Bounded: a reader that blocks on the path reds here instead
/// of hanging the suite.
fn reads_with(path: &Path) -> [YearPrompts; 2] {
    let logs = Logs::new(
        &typed_at(&["2026-06-15T10:00:00Z"]),
        &[codex("2026-06-15T10:00:00Z", "go", "c1")],
    );
    [
        (path.to_path_buf(), logs.codex_log()),
        (logs.claude_log(), path.to_path_buf()),
    ]
    .map(|(claude, codex)| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read = read_2026(&claude, &[codex.as_path()], "2026-12-20");
            tx.send(read).expect("report the read");
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the read returns within the bound")
    })
}

/// The one good prompt counted, and `log` named as the one that failed.
fn assert_only_failure(year: &YearPrompts, log: Log) {
    assert_eq!(year.total, 1);
    assert_eq!(year.unreadable, [UnreadableLog(log)]);
}

/// The one good prompt counted and no log named.
#[cfg(unix)]
fn assert_read_quietly(year: &YearPrompts) {
    assert_eq!(year.total, 1);
    assert!(year.unreadable.is_empty(), "{:?}", year.unreadable);
}

#[test]
fn a_directory_in_a_logs_place_is_unreadable() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let [as_claude, as_codex] = reads_with(dir.path());
    assert_only_failure(&as_claude, Log::ClaudeCode);
    assert_only_failure(&as_codex, Log::Codex(0));
}

#[cfg(unix)]
#[test]
fn a_fifo_in_a_logs_place_is_unreadable_and_never_blocks() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let fifo = dir.path().join("fifo");
    crate::testutil::mkfifo(&fifo);
    let [as_claude, as_codex] = reads_with(&fifo);
    assert_only_failure(&as_claude, Log::ClaudeCode);
    assert_only_failure(&as_codex, Log::Codex(0));
}

#[cfg(unix)]
#[test]
fn a_looping_link_is_unreadable_and_a_dangling_one_holds_no_prompts() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().expect("a temp dir");
    let looping = dir.path().join("looping");
    symlink(&looping, &looping).expect("link to itself");
    let [as_claude, as_codex] = reads_with(&looping);
    assert_only_failure(&as_claude, Log::ClaudeCode);
    assert_only_failure(&as_codex, Log::Codex(0));

    let dangling = dir.path().join("dangling");
    symlink(dir.path().join("gone"), &dangling).expect("link to nothing");
    let [as_claude, as_codex] = reads_with(&dangling);
    assert_read_quietly(&as_claude);
    assert_read_quietly(&as_codex);

    // A link to a log is how a shared session's tree holds it.
    let log = dir.path().join("log");
    std::fs::write(&log, "").expect("write a log");
    let linked = dir.path().join("linked");
    symlink(&log, &linked).expect("link to a log");
    let [as_claude, as_codex] = reads_with(&linked);
    assert_read_quietly(&as_claude);
    assert_read_quietly(&as_codex);
}

#[cfg(unix)]
#[test]
fn a_log_the_user_may_not_read_is_unreadable() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("a temp dir");
    let log = dir.path().join("log");
    std::fs::write(&log, "").expect("write a log");
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o000)).expect("lock the log");
    if std::fs::File::open(&log).is_ok() {
        return; // root reads it regardless
    }
    let [as_claude, as_codex] = reads_with(&log);
    assert_only_failure(&as_claude, Log::ClaudeCode);
    assert_only_failure(&as_codex, Log::Codex(0));
}

/// A log that opens and then fails its read. A process's own memory file is a
/// regular file whose first page no process has mapped.
#[cfg(target_os = "linux")]
#[test]
fn a_log_whose_read_fails_is_unreadable() {
    let [as_claude, as_codex] = reads_with(Path::new("/proc/self/mem"));
    assert_only_failure(&as_claude, Log::ClaudeCode);
    assert_only_failure(&as_codex, Log::Codex(0));
}

#[test]
fn the_error_names_the_log() {
    assert_eq!(
        UnreadableLog(Log::ClaudeCode).to_string(),
        "could not read Claude Code's prompt log"
    );
    assert_eq!(
        UnreadableLog(Log::Codex(0)).to_string(),
        "could not read codex's prompt log"
    );
}

// ── several codex logs ──────────────────────────────────────────────────────

#[test]
fn every_codex_log_adds_its_prompts_whatever_their_order() {
    let logs = Logs::new(&typed_at(&["2026-01-15T10:00:00Z"]), &[]);
    let alone = logs.read_codex(&[], "2026-12-20");
    assert_eq!(alone.total, 1, "Claude Code's prompt alone");
    assert!(alone.unreadable.is_empty(), "{:?}", alone.unreadable);

    let a = logs.codex_log_named("a.jsonl");
    let b = logs.codex_log_named("b.jsonl");
    let c = logs.codex_log_named("c.jsonl");
    for (path, hour, session) in [(&a, 11, "a1"), (&b, 12, "b1"), (&c, 13, "c1")] {
        std::fs::write(
            path,
            codex(&format!("2026-01-15T{hour}:00:00Z"), "go", session),
        )
        .expect("write a codex log");
    }
    let one = logs.read_codex(&[a.as_path()], "2026-12-20");
    assert_eq!(one.total, 2);
    assert_eq!(one.by_hour, hours(&[(11, 1), (12, 1)]));

    let forward = logs.read_codex(&[a.as_path(), b.as_path(), c.as_path()], "2026-12-20");
    assert_eq!(forward.total, 4);
    assert_eq!(
        forward.by_hour,
        hours(&[(11, 1), (12, 1), (13, 1), (14, 1)])
    );
    let backward = logs.read_codex(&[c.as_path(), b.as_path(), a.as_path()], "2026-12-20");
    assert_eq!(forward, backward);
}

#[test]
fn a_codex_file_reached_by_two_paths_counts_once() {
    let logs = Logs::empty();
    let log = logs.codex_log();
    std::fs::write(&log, codex("2026-01-15T10:00:00Z", "go", "c1")).expect("write the log");
    let one = logs.read_codex(&[log.as_path()], "2026-12-20");
    assert_eq!(one.total, 1);

    let twice = logs.read_codex(&[log.as_path(), log.as_path()], "2026-12-20");
    assert_eq!(twice.total, 1);

    // A second spelling, through the directory itself.
    let spelling = logs.0.path().join(".").join("codex.jsonl");
    let spelled = logs.read_codex(&[log.as_path(), spelling.as_path()], "2026-12-20");
    assert_eq!(spelled.total, 1);

    // Another case: the same file where the file system ignores it, as macOS's
    // and Windows' own do, and no file anywhere else.
    let shouted = logs.0.path().join("CODEX.jsonl");
    let in_both_cases = logs.read_codex(&[log.as_path(), shouted.as_path()], "2026-12-20");
    assert_eq!(in_both_cases.total, 1);

    // A hard link.
    let hard = logs.0.path().join("hard.jsonl");
    std::fs::hard_link(&log, &hard).expect("hard link to the log");
    let hard_linked = logs.read_codex(&[log.as_path(), hard.as_path()], "2026-12-20");
    assert_eq!(hard_linked.total, 1);

    // A symlink.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = logs.0.path().join("link.jsonl");
        symlink(&log, &link).expect("link to the log");
        let linked = logs.read_codex(&[log.as_path(), link.as_path()], "2026-12-20");
        assert_eq!(linked.total, 1);
    }
}

#[test]
fn sessions_of_two_codex_logs_never_mix() {
    let logs = Logs::empty();
    let a = logs.codex_log_named("a.jsonl");
    let b = logs.codex_log_named("b.jsonl");
    std::fs::write(
        &a,
        [
            codex("2026-01-15T10:00:00Z", "go", "same"),
            codex("2026-01-15T10:00:10Z", "go", "same"),
        ]
        .join("\n"),
    )
    .expect("write the first log");
    std::fs::write(
        &b,
        [
            codex("2026-01-15T10:02:00Z", "go", "same"),
            codex("2026-01-15T10:02:50Z", "go", "same"),
        ]
        .join("\n"),
    )
    .expect("write the second log");
    let year = logs.read_codex(&[a.as_path(), b.as_path()], "2026-12-20");
    assert_eq!(year.total, 4);
    // The pauses are 10 s and 50 s. One session map for both logs would add the
    // 110 s between them and put the median at 50.
    assert_eq!(year.median_gap, Some(Duration::from_secs(30)));
}

#[test]
fn an_unreadable_codex_log_costs_only_its_prompts() {
    let logs = Logs::new(
        &typed_at(&["2026-01-15T09:00:00Z", "2026-01-15T10:00:00Z"]),
        &[],
    );
    let good: Vec<std::path::PathBuf> = (0..3)
        .map(|n| {
            let path = logs.codex_log_named(&format!("codex-{n}.jsonl"));
            std::fs::write(
                &path,
                codex(&format!("2026-01-15T1{n}:00:00Z"), "go", &format!("c{n}")),
            )
            .expect("write a codex log");
            path
        })
        .collect();
    for blocked_at in 0..good.len() {
        let blocked = logs.0.path().join(format!("blocked-{blocked_at}"));
        std::fs::create_dir_all(&blocked).expect("a directory in the log's place");
        let paths: Vec<&Path> = good
            .iter()
            .enumerate()
            .map(|(n, path)| {
                if n == blocked_at {
                    blocked.as_path()
                } else {
                    path.as_path()
                }
            })
            .collect();
        let year = logs.read_codex(&paths, "2026-12-20");
        assert_eq!(year.total, 4, "with codex log {blocked_at} unreadable");
        assert_eq!(
            year.unreadable,
            [UnreadableLog(Log::Codex(blocked_at))],
            "with codex log {blocked_at} unreadable"
        );
    }
}

#[test]
fn an_unreadable_claude_log_costs_only_its_prompts() {
    let logs = Logs::empty();
    let codex_log = logs.codex_log_named("codex.jsonl");
    std::fs::write(&codex_log, codex("2026-01-15T10:00:00Z", "go", "c1"))
        .expect("write the codex log");
    let blocked = logs.0.path().join("blocked");
    std::fs::create_dir_all(&blocked).expect("a directory in the log's place");
    let year = read_2026(&blocked, &[codex_log.as_path()], "2026-12-20");
    assert_eq!(year.total, 1);
    assert_eq!(year.unreadable, [UnreadableLog(Log::ClaudeCode)]);
}

/// Two good lines, then a read error: a log that breaks partway through costs
/// every prompt it held, never the half it got to.
#[test]
fn a_log_that_fails_partway_keeps_none_of_its_prompts() {
    /// Delivers its bytes, then fails every read.
    struct FailingAfter {
        bytes: Vec<u8>,
        cursor: usize,
    }

    impl std::io::Read for FailingAfter {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.cursor >= self.bytes.len() {
                return Err(std::io::Error::other("the disk gave out"));
            }
            let n = buf.len().min(self.bytes.len() - self.cursor);
            buf[..n].copy_from_slice(&self.bytes[self.cursor..self.cursor + n]);
            self.cursor += n;
            Ok(n)
        }
    }

    let lines = format!(
        "{}\n{}\n",
        codex("2026-01-15T10:00:00Z", "go", "c1"),
        codex("2026-01-15T10:00:10Z", "go", "c1"),
    );
    let reader = BufReader::new(FailingAfter {
        bytes: lines.into_bytes(),
        cursor: 0,
    });
    let mut tally = Tally::new(2026, &Berlin, Path::new("/srv/ada"), date("2026-12-20"));
    assert_eq!(tally.read_lines(Log::Codex(0), reader), Err(()));
    assert_eq!(tally.finish(date("2026-12-20")), no_prompts());
}

/// A failed log's lines touch every figure a tally holds, the ones outside the
/// year included, and none of them stays; the log read before it keeps its own.
#[test]
fn a_log_that_fails_partway_leaves_the_other_logs_figures_alone() {
    /// Fails every read.
    struct Broken;

    impl std::io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the disk gave out"))
        }
    }

    let today = date("2027-01-10");
    let good = typed_at(&["2026-12-30T10:00:00Z", "2026-12-31T10:00:00Z"]).join("\n");
    let old = rooted("/srv/old");
    let shed = rooted("/srv/shed");
    let bad = [
        claude("2025-06-15T10:00:00Z", "go", &old, "s1"), // before the year
        claude("2026-02-01T01:00:00Z", "please", &shed, "s1"), // the first, at night
        claude("2026-02-01T01:00:30Z", "continue", &shed, "s1"), // a pause
        claude("2026-02-01T01:00:40Z", "hi", &shed, "s1"), // the busiest evening
        claude("2027-01-01T10:00:00Z", "go", &shed, "s1"), // the run goes on
        String::new(),
    ]
    .join("\n");

    let home = rooted("/srv/ada");
    let mut tally = Tally::new(2026, &Berlin, Path::new(&home), today);
    assert_eq!(tally.read_lines(Log::ClaudeCode, good.as_bytes()), Ok(()));
    let mut with_bad = tally.clone();
    assert_eq!(with_bad.read_lines(Log::ClaudeCode, bad.as_bytes()), Ok(()));
    let alone = tally.clone().finish(today);
    let moved = with_bad.finish(today);
    assert!(!alone.logs_start_earlier && moved.logs_start_earlier);
    assert_ne!(alone.first, moved.first);
    assert_ne!(alone.longest_run, moved.longest_run);
    assert_ne!(alone.busiest_evening, moved.busiest_evening);
    assert_ne!(alone.latest_night, moved.latest_night);
    assert_ne!(alone.median_gap, moved.median_gap);
    assert_ne!(alone.words, moved.words);
    assert_ne!(alone.folders, moved.folders);

    let fails_after = BufReader::new(std::io::Read::chain(bad.as_bytes(), Broken));
    assert_eq!(tally.read_lines(Log::ClaudeCode, fails_after), Err(()));
    assert_eq!(tally.finish(today), alone);
}

/// A line both formats read, in one file named as both tools' log.
#[test]
fn a_file_named_as_both_tools_log_counts_once() {
    let logs = Logs::empty();
    let at = instant("2026-06-15T10:00:00Z");
    let line = serde_json::json!({
        "display": "go",
        "timestamp": at.timestamp_millis(),
        "project": rooted("/srv/shed"),
        "text": "go",
        "ts": at.timestamp(),
    })
    .to_string();
    std::fs::write(logs.claude_log(), line).expect("write the log");
    let as_codex = read_2026(
        &logs.codex_log(),
        &[logs.claude_log().as_path()],
        "2026-12-20",
    );
    assert_eq!(as_codex.total, 1, "codex's shape reads the line too");

    let year = logs.read_codex(&[logs.claude_log().as_path()], "2026-12-20");
    assert_eq!(year.total, 1);
    assert_eq!(year.folders, [(named("shed"), 1)]);
    assert_eq!(year.unreadable, []);
}

#[test]
fn every_place_of_an_unreadable_log_is_named() {
    let logs = Logs::new(&typed_at(&["2026-01-15T10:00:00Z"]), &[]);
    let blocked = logs.codex_log_named("blocked");
    std::fs::create_dir_all(&blocked).expect("a directory in the log's place");
    let year = logs.read_codex(&[blocked.as_path(), blocked.as_path()], "2026-12-20");
    assert_eq!(year.total, 1);
    assert_eq!(
        year.unreadable,
        [UnreadableLog(Log::Codex(0)), UnreadableLog(Log::Codex(1))]
    );
}

#[test]
fn every_unreadable_log_is_named_in_source_order() {
    let logs = Logs::new(&[], &[codex("2026-01-15T10:00:00Z", "go", "c1")]);
    let (one, two) = (logs.codex_log_named("one"), logs.codex_log_named("two"));
    for blocked in [&one, &two] {
        std::fs::create_dir_all(blocked).expect("a directory in the log's place");
    }
    let codex_log = logs.codex_log();
    let year = read_2026(&one, &[codex_log.as_path(), two.as_path()], "2026-12-20");
    assert_eq!(year.total, 1);
    assert_eq!(
        year.unreadable,
        [UnreadableLog(Log::ClaudeCode), UnreadableLog(Log::Codex(1))]
    );
}

/// What a file system without birth times, or a copy that keeps them, gives:
/// two logs that differ in everything but when they were made. SetFileTime sets
/// a creation time on Windows, where CI runs this; wine reports the host file's
/// own time instead, so this stops at its precondition there.
#[cfg(windows)]
#[test]
fn logs_made_in_one_instant_are_two_logs() {
    use std::os::windows::fs::FileTimesExt as _;
    let logs = Logs::empty();
    let paths = ["a.jsonl", "b.jsonl"].map(|name| logs.codex_log_named(name));
    let made = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for path in &paths {
        std::fs::write(path, codex("2026-01-15T10:00:00Z", "go", "c1")).expect("write a log");
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|log| log.set_times(std::fs::FileTimes::new().set_created(made)))
            .expect("set when the log was made");
        let created = std::fs::metadata(path).and_then(|meta| meta.created());
        assert_eq!(created.expect("a birth time"), made);
    }
    let [a, b] = &paths;
    assert_eq!(logs.read_codex(&[a, b], "2026-12-20").total, 2);
    assert_eq!(logs.read_codex(&[a, a], "2026-12-20").total, 1);
}

/// A volume that numbers no file answers 0 or all ones for each: two logs there
/// are told apart by where their names lead.
#[test]
fn a_volume_without_file_numbers_keeps_its_logs_apart() {
    let logs = Logs::empty();
    let [a, b] = ["a", "b"].map(|name| logs.codex_log_named(name));
    for log in [&a, &b] {
        std::fs::write(log, "").expect("write a log");
    }
    let nested = logs.codex_log_named("nested");
    std::fs::create_dir_all(&nested).expect("make a folder");
    let same_a = nested.join("..").join("a");
    for number in [None, Some((0, 0)), Some((7, 0)), Some((7, u64::MAX))] {
        let of = |path: &Path| FileIdent::of(number, path).expect("the file is there");
        assert_ne!(of(&a), of(&b), "{number:?}");
        assert_eq!(of(&a), of(&same_a), "{number:?}");
    }
    let numbered = |path: &Path| FileIdent::of(Some((7, 1)), path);
    assert_eq!(numbered(&a), Some(FileIdent::Number(7, 1)));
    assert_eq!(numbered(&a), numbered(&b));
}

/// A log deleted after its read frees its file number, and the next log made
/// may get it.
#[test]
fn a_log_made_after_another_was_deleted_still_counts() {
    let logs = Logs::empty();
    let mut tally = Tally::new(2026, &Berlin, Path::new("/srv/ada"), date("2026-12-20"));
    let mut seen = Vec::new();
    for name in ["a", "b"] {
        let log = logs.codex_log_named(name);
        std::fs::write(&log, codex("2026-06-15T10:00:00Z", "go", "c1")).expect("write a log");
        tally.read(Log::Codex(0), &log, &mut seen);
        std::fs::remove_file(&log).expect("delete the log");
    }
    assert_eq!(tally.finish(date("2026-12-20")).total, 2);
}

// ── folder names ─────────────────────────────────────────────────────────────

/// Only an absolute path has a folder to name. Anything else would come out
/// whole: a text, or another system's path with the user's name in it.
#[test]
fn a_project_that_is_no_path_from_a_root_names_no_folder() {
    for project in [
        MARKER,
        "garden",
        "garden/shed",
        "ssh://host/garden",
        "",
        #[cfg(unix)]
        r"C:\Users\ada\garden",
        // Rooted at the current drive, or at a drive's own directory: no
        // absolute path, so no folder.
        #[cfg(windows)]
        "/srv/garden",
        #[cfg(windows)]
        r"\garden",
        #[cfg(windows)]
        "C:garden",
    ] {
        let line = claude("2026-06-15T10:00:00Z", "please go", project, "s1");
        let year = read_claude(&[line], "2026-12-20");
        assert_eq!(year.total, 1, "{project}");
        assert_eq!(year.words[0], (Word::Please, 1), "{project}");
        assert_eq!(year.folders, [], "{project}");
        assert_eq!(year.first.and_then(|first| first.folder), None, "{project}");
        let evening = year.busiest_evening.and_then(|evening| evening.folder);
        assert_eq!(evening, None, "{project}");
    }
}

/// The home a user is given may hold a link, as `/home` is one to `/var/home` on
/// some systems, while a tool there logs where that link leads.
#[cfg(unix)]
#[test]
fn a_home_behind_a_link_is_still_named_home() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let real = crate::canonical::plain(dir.path())
        .expect("the temp dir's own path")
        .join("ada");
    std::fs::create_dir_all(&real).expect("make the home");
    let home = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &home).expect("link to the home");
    let log = dir.path().join("log");
    let lines = [&real, &home, &real.join("garden")].map(|project| {
        claude(
            "2026-06-15T10:00:00Z",
            "go",
            &project.to_string_lossy(),
            "s1",
        )
    });
    std::fs::write(&log, lines.join("\n")).expect("write the log");

    let sources = Sources {
        claude_log: &log,
        codex_logs: &[],
        home: &home,
    };
    let year = year_prompts(&sources, 2026, &Berlin, date("2026-12-20"));
    let home_name = FolderName {
        name: "home".to_owned(),
        home: true,
    };
    let garden_name = named("garden");
    assert_eq!(year.folders, [(home_name, 2), (garden_name, 1)]);
}

#[test]
fn the_home_folder_is_told_from_a_folder_named_home() {
    // The home spelling is `C:\Users\ada` on Windows and `/Users/ada` on unix
    // and macOS; `home` under it is a folder that is only named so.
    let home = rooted("/Users/ada");
    let homes = [PathBuf::from(&home)];
    let home_folder = FolderName::of(&home, &homes).expect("the home folder");
    assert_eq!(home_folder.as_str(), "home");
    assert!(home_folder.is_home());
    // A trailing separator spells the same directory.
    let slashed = FolderName::of(&format!("{home}/"), &homes).expect("the home folder");
    assert_eq!(slashed, home_folder);
    assert!(slashed.is_home());
    for project in [rooted("/srv/home"), rooted("/Users/ada/home")] {
        let folder = FolderName::of(&project, &homes).expect("a folder named home");
        assert_eq!(folder.as_str(), "home", "{project}");
        assert!(!folder.is_home(), "{project}");
        assert_ne!(folder, home_folder, "{project}");
    }
}

#[test]
fn the_reader_marks_the_home_folder_and_only_it() {
    let home = rooted("/Users/ada");
    let named_project = rooted("/Users/ada/home");
    for (project, is_home) in [(&home, true), (&named_project, false)] {
        let line = claude("2026-06-15T10:00:00Z", "go", project, "s1");
        let dir = tempfile::tempdir().expect("a temp dir");
        let log = dir.path().join("history.jsonl");
        std::fs::write(&log, line).expect("write the log");
        let home_dir = PathBuf::from(&home);
        let sources = Sources {
            claude_log: &log,
            codex_logs: &[],
            home: &home_dir,
        };
        let year = year_prompts(&sources, 2026, &Berlin, date("2026-12-20"));
        assert_eq!(year.total, 1, "{project}");
        let first = year
            .first
            .expect("a first prompt")
            .folder
            .expect("a folder");
        assert_eq!(first.as_str(), "home", "{project}");
        assert_eq!(first.is_home(), is_home, "{project}");
        let evening = year
            .busiest_evening
            .expect("an evening")
            .folder
            .expect("a folder");
        assert_eq!(evening.as_str(), "home", "{project}");
        assert_eq!(evening.is_home(), is_home, "{project}");
        assert_eq!(year.folders.len(), 1, "{project}");
        assert_eq!(year.folders[0].0.as_str(), "home", "{project}");
        assert_eq!(year.folders[0].0.is_home(), is_home, "{project}");
    }
}

#[test]
fn the_home_folder_and_a_folder_only_named_home_count_apart_in_an_evening() {
    let home = rooted("/srv/ada");
    let named = rooted("/srv/ada/home");
    let shed = rooted("/srv/shed");
    let prompts = |projects: &[&String]| -> Option<(String, bool)> {
        let lines: Vec<String> = projects
            .iter()
            .enumerate()
            .map(|(nth, project)| {
                claude(
                    &format!("2026-09-01T18:{nth:02}:00Z"),
                    "go",
                    project.as_str(),
                    "s1",
                )
            })
            .collect();
        Logs::new(&lines, &[])
            .read("2026-12-20")
            .busiest_evening
            .expect("an evening")
            .folder
            .map(|folder| (folder.as_str().to_owned(), folder.is_home()))
    };
    // One in a folder named `home` and six in the home folder: the home
    // folder holds six of seven.
    assert_eq!(
        prompts(&[&named, &home, &home, &home, &home, &home, &home]),
        Some(("home".to_owned(), true))
    );
    // Six in the home folder and one in a folder named `home`: the same.
    assert_eq!(
        prompts(&[&home, &home, &home, &home, &home, &home, &named]),
        Some(("home".to_owned(), true))
    );
    // Six in a folder named `home` and one in the home folder: the folder
    // only named `home`.
    assert_eq!(
        prompts(&[&named, &named, &named, &named, &named, &named, &home]),
        Some(("home".to_owned(), false))
    );
    // Neither the home folder nor a folder named `home` holds half: no small
    // line.
    assert_eq!(prompts(&[&home, &home, &named, &named, &shed]), None);
    // Half each: the folder only named `home` comes first by name.
    assert_eq!(
        prompts(&[&named, &home, &named, &home]),
        Some(("home".to_owned(), false))
    );
}

#[test]
fn the_year_s_ranking_counts_the_home_folder_and_a_named_home_together_by_name() {
    let home = rooted("/srv/ada");
    let named = rooted("/srv/ada/home");
    let attic = rooted("/srv/attic");
    let shed = rooted("/srv/shed");
    let at = |day: u32, nth: u32, project: &str| -> String {
        claude(
            &format!("2026-09-{day:02}T18:{nth:02}:00Z"),
            "go",
            project,
            "s1",
        )
    };
    let lines = [
        at(1, 0, &home),
        at(1, 1, &home),
        at(1, 2, &named),
        at(1, 3, &shed),
        at(2, 0, &named),
        at(2, 1, &attic),
    ];
    let year = Logs::new(&lines, &[]).read("2026-12-20");
    let folders: Vec<(&str, u64)> = year
        .folders
        .iter()
        .map(|(folder, prompts)| (folder.as_str(), *prompts))
        .collect();
    assert_eq!(folders, [("home", 4), ("attic", 1), ("shed", 1)]);
}

// ── what a whole process shows of a read ─────────────────────────────────────

/// The dir holding the logs a re-entered copy of this binary reads.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const READ_DIR: &str = "CLAUTH_TEST_PROMPT_LOG_DIR";

/// The number after `name` in one of this process's own `/proc` files.
#[cfg(target_os = "linux")]
fn own_figure(file: &str, name: &str) -> u64 {
    let figures = std::fs::read_to_string(format!("/proc/self/{file}")).expect("own figures");
    figures
        .lines()
        .find_map(|line| line.strip_prefix(name)?.split_whitespace().next())
        .expect("the figure")
        .parse()
        .expect("a number")
}

/// The re-entry target: passes at once in the normal run, and in a child reads
/// the logs in [`READ_DIR`], then prints what the caller got and, on linux, the
/// bytes the process wrote to any file or stream during the read and its peak
/// memory. Residual: a file made or renamed with no byte written to it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(
    clippy::use_debug,
    reason = "the parent looks for prompt text in everything a caller could print"
)]
#[test]
fn child_reads_the_logs_it_is_given() {
    let Some(dir) = std::env::var_os(READ_DIR).map(std::path::PathBuf::from) else {
        return;
    };
    #[cfg(target_os = "linux")]
    let written_before = own_figure("io", "wchar:");
    let codex_log = dir.join("codex.jsonl");
    let year = read_2026(
        &dir.join("claude.jsonl"),
        &[codex_log.as_path()],
        "2026-12-20",
    );
    #[cfg(target_os = "linux")]
    let (written, peak) = (
        own_figure("io", "wchar:") - written_before,
        own_figure("status", "VmHWM:"),
    );
    // The harness leaves its `test <name> ...` line open.
    println!();
    #[cfg(target_os = "linux")]
    println!("wrote {written}\npeak {peak}");
    for log in &year.unreadable {
        println!("{log}");
    }
    println!("total {}\n{year:?}", year.total);
}

/// Runs the read of `logs` in a process of its own and gives all it printed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_in_a_child(logs: &Logs) -> String {
    let target = "prompt_log::tests::child_reads_the_logs_it_is_given";
    let output = crate::testutil::reentry_command(target, &[])
        .arg("--nocapture")
        .env(READ_DIR, logs.0.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("run the child");
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "the child died: {}", output.status);
    printed
}

/// Fails when a child's read let a prompt's text out or, where it can be told,
/// wrote a byte anywhere.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_kept_to_itself(printed: &str) {
    assert!(!printed.contains(MARKER), "a prompt's text got out");
    assert!(
        !cfg!(target_os = "linux") || printed.contains("\nwrote 0\n"),
        "the read wrote something: {printed}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn no_prompt_text_leaves_the_reader() {
    let mut log: Vec<u8> = Vec::new();
    for (_, line) in bad_lines() {
        log.extend_from_slice(&line);
        log.push(b'\n');
    }
    let text = format!("please {MARKER} /{MARKER}");
    let good = [
        claude("2026-06-15T10:00:00Z", &text, "/srv/code/garden", MARKER),
        claude("2025-06-15T10:00:00Z", &text, "/srv/code/garden", "s1"),
        claude("2026-06-15T10:01:00Z", MARKER, "/srv/code/garden", MARKER),
        codex("2026-06-15T10:00:00Z", &text, MARKER),
        codex("2026-06-15T10:01:00Z", &text, MARKER),
    ];
    log.extend_from_slice(good.join("\n").as_bytes());
    let logs = Logs::empty();
    std::fs::write(logs.claude_log(), &log).expect("write Claude Code's log");
    std::fs::write(logs.codex_log(), &log).expect("write codex's log");

    let printed = read_in_a_child(&logs);
    assert!(
        printed.contains("\ntotal 4\n"),
        "the child read both logs: {printed}"
    );
    assert_kept_to_itself(&printed);

    // The same logs beside one that cannot be read.
    std::fs::remove_file(logs.codex_log()).expect("remove codex's log");
    std::fs::create_dir_all(logs.codex_log()).expect("a directory in its place");
    let printed = read_in_a_child(&logs);
    assert!(
        printed.contains("could not read codex's prompt log"),
        "the child named the log: {printed}"
    );
    assert_kept_to_itself(&printed);
}

/// 40 MB of prompts against 1 MB: the peak may move by noise, never by the
/// log's size.
#[cfg(target_os = "linux")]
#[test]
fn a_longer_log_takes_no_more_memory() {
    let peak_kb = |prompts: u32| {
        let text = "word ".repeat(800);
        let lines: Vec<String> = (0..prompts)
            .map(|n| {
                let utc = format!("2026-06-15T10:{:02}:{:02}Z", n / 60 % 60, n % 60);
                claude(&utc, &text, "/srv/code/garden", "s1")
            })
            .collect();
        let printed = read_in_a_child(&Logs::new(&lines, &[]));
        assert!(
            printed.contains(&format!("\ntotal {prompts}\n")),
            "the child read the log: {printed}"
        );
        let peak = printed.lines().find_map(|line| line.strip_prefix("peak "));
        let kb: u64 = peak
            .expect("the child's peak")
            .parse()
            .expect("a number of kB");
        kb
    };
    let (short, long) = (peak_kb(250), peak_kb(10_000));
    assert!(
        long < short + 8 * 1024,
        "{short} kB for 1 MB of log, {long} kB for 40 MB"
    );
}
