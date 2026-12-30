//! What clauth remembers of a figure for years.

#![expect(
    clippy::disallowed_methods,
    reason = "a test copies the database that it made"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};

use clauth::{
    core::{Entered, Event, World, host, step, usage},
    platform::Home,
    store::{self, Batch, Database, Span},
    types::{
        common::Time,
        host::HostId,
        private::{Config, Kept, Landed, Row},
        profile::ProfileId,
    },
    wire::{Reply, anthropic::USAGE},
};
use jiff::tz::TimeZone;
use redb::{ReadableDatabase, ReadableTable, TableDefinition};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// 2026-10-20T22:00:00Z, which is midnight in the zone of this test.
const BEGIN: i64 = 1_792_533_600_000;

fn at(millis: i64) -> Time {
    Time::from_millis(millis).unwrap()
}

fn begin(kept: Kept, now: i64) -> World {
    let mut world = World::default();
    let started = host::Started {
        new_id: HostId::new("host_a").unwrap(),
        name: "a".to_owned(),
        version: "1.0.0".to_owned(),
        since: at(now),
        stays: false,
        kept,
        config: Config::default(),
        look: 0,
        logins: BTreeMap::new(),
        managed: Vec::new(),
        revs: host::Revs::default(),
        zone: TimeZone::fixed(jiff::tz::offset(2)),
        under_way: BTreeSet::new(),
    };
    let started = Event::Host(entered(now, host::Event::Started(Box::new(started))));
    drop(step(&mut world, started));
    world
}

fn entered<E>(now: i64, event: E) -> Entered<E> {
    Entered {
        wall: at(now),
        boot: Duration::ZERO,
        event,
    }
}

/// What the engine writes for one reading.
fn read(world: &mut World, now: i64, used: f64, resets_at: i64) -> Vec<Row> {
    let window = serde_json::json!({ "utilization": used, "resets_at": at(resets_at) });
    let reply = Reply::good(format!("{{\"five_hour\":{window}}}"));
    let landed = Landed {
        on: ProfileId::new("prf_a").ok(),
        source: USAGE.source,
        at: at(now),
        read: (USAGE.read)(&[reply], at(now)),
        file: None,
    };
    let landed = usage::Event::Landed(Box::new(landed));
    step(world, Event::Usage(entered(now, landed))).rows
}

fn commit(database: &Database, rows: Vec<Row>) {
    let batch = Batch {
        rows,
        ..Batch::default()
    };
    database.commit(&batch).unwrap();
}

fn open(home: &Home, now: i64) -> (Database, Kept) {
    let probed = store::probe(home).unwrap();
    let opened = Database::open(home, probed, at(now)).unwrap();
    assert_eq!(opened.recovered, None);
    (opened.database, opened.kept)
}

/// What the rows of this span say was used up, and how many there are.
fn spent(database: &Database, span: Span) -> (f64, usize) {
    let every = database.history(ProfileId::new("prf_a").ok().as_ref(), span);
    let every = every.unwrap();
    let sums = every.iter().flat_map(|it| &it.sums);
    let spent: Vec<f64> = sums.map(|(_, sum)| sum.spent.get()).collect();
    (spent.iter().sum(), spent.len())
}

/// Protects what a person used over the years: old rows go in pieces, the process can die between
/// two of them, and no day and no hour that stays loses anything. It takes about a second, because
/// ninety days have to pass before the first hour may go.
#[test]
fn thinning_that_dies_halfway_loses_no_sum() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("thinning");
    if fs::exists(&folder).unwrap() {
        fs::remove_dir_all(&folder).unwrap();
    }
    let homes = ["one", "two"].map(|name| Home::at(folder.join(name)));
    for home in &homes {
        fs::create_dir_all(home.state()).unwrap();
    }
    let (database, kept) = open(&homes[0], BEGIN);
    let mut world = begin(kept, BEGIN);
    // 100 days of a window of 5 hours that is read every hour: it goes up by 1 to 4 percent,
    // and stands still in every seventh hour. What is added is written down beside it.
    let days = 100;
    let mut used = 0.0;
    let mut by_hour = vec![0.0; 100 * 24];
    let mut rows = Vec::new();
    for number in 1..days * 24 {
        let now = BEGIN + number * HOUR;
        let window = (now - 1).div_euclid(5 * HOUR);
        if (now - HOUR - 1).div_euclid(5 * HOUR) != window {
            used = 0.0;
        }
        let hour = usize::try_from(number).unwrap();
        if hour % 7 != 3 {
            let more = f64::from(u32::try_from(number * number % 4).unwrap() + 1);
            used += more;
            // Nobody knows how the very first one came about.
            if number > 1 {
                by_hour[hour] += more;
            }
        }
        rows.extend(read(&mut world, now, used, (window + 1) * 5 * HOUR + 1));
    }
    commit(&database, rows);
    let end = BEGIN + days * DAY;
    let day = |text: &str| text.parse().unwrap();
    let all = Span::Days(day("2026-10-21"), day("2027-01-28"));
    let whole: f64 = by_hour.iter().sum();
    assert_eq!(spent(&database, all), (whole, 100));

    // One piece, and then the process is gone: what it leaves is the file as it is.
    let (raw, hours) = (at(end - 7 * DAY), at(end - 90 * DAY));
    assert!(database.thin(raw, hours).unwrap(), "there is more");
    drop(database);
    fs::copy(homes[0].database(), homes[1].database()).unwrap();
    let (database, kept) = open(&homes[1], end);
    assert_eq!(spent(&database, all).0.to_bits(), whole.to_bits());
    while database.thin(raw, hours).unwrap() {}
    let kept_hours: f64 = by_hour[10 * 24..].iter().sum();
    let every_hour = Span::Hours(at(0), at(end));
    assert_eq!(spent(&database, all), (whole, 100));
    assert_eq!(
        spent(&database, every_hour).0.to_bits(),
        kept_hours.to_bits()
    );

    // The next engine goes on where the last one stood.
    let rows = read(&mut begin(kept, end), end + 1, 50.0, end + 5 * HOUR);
    commit(&database, rows);
    let later = Span::Hours(at(end), at(end + HOUR));
    assert_eq!(spent(&database, later), (50.0, 1));
    drop(database);
    fs::remove_dir_all(&folder).unwrap();
}

/// Protects a person who goes back to an earlier 1.x: a verdict word this build does not know
/// counts as `Failed`, and the days already written stay.
#[test]
fn a_verdict_of_a_later_version_keeps_the_days() {
    const ACCOUNTS: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("usage.accounts");
    let home = Home::at(Path::new(env!("CARGO_TARGET_TMPDIR")).join("later-verdict"));
    drop(fs::remove_dir_all(home.root()));
    fs::create_dir_all(home.state()).unwrap();
    let (database, kept) = open(&home, BEGIN);
    let mut world = begin(kept, BEGIN);
    for (day, used) in [(0, 1.0), (1, 2.0), (2, 3.0)] {
        let now = BEGIN + day * DAY;
        let rows = read(&mut world, now, used, BEGIN + 20 * DAY);
        commit(&database, rows);
    }
    let all = Span::Days("2026-10-01".parse().unwrap(), "2027-01-28".parse().unwrap());
    drop(database);
    let file = redb::Database::open(home.database()).unwrap();
    let (key, newer) = {
        let table = file.begin_read().unwrap().open_table(ACCOUNTS).unwrap();
        let (key, body) = table.iter().unwrap().next().unwrap().unwrap();
        let body = String::from_utf8(body.value().to_vec()).unwrap();
        let newer = body.replace("\"verdict\":null", "\"verdict\":\"overloaded\"");
        (key.value().to_owned(), newer)
    };
    assert!(newer.contains("overloaded"), "a later version's word");
    let write = file.begin_write().unwrap();
    let mut accounts = write.open_table(ACCOUNTS).unwrap();
    accounts.insert(key.as_str(), newer.as_bytes()).unwrap();
    drop(accounts);
    write.commit().unwrap();
    drop(file);
    let now = BEGIN + 4 * DAY;
    let (database, kept) = open(&home, now);
    let rows = read(&mut begin(kept, now), now, 4.0, BEGIN + 20 * DAY);
    commit(&database, rows);
    assert_eq!(spent(&database, all), (3.0, 4), "a fourth day follows");
    drop(database);
    fs::remove_dir_all(home.root()).unwrap();
}
