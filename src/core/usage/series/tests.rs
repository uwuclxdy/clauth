use super::*;
use crate::core::usage::tests::window;

/// 2026-12-29T00:00:00Z.
const NOW: i64 = 1_798_502_400_000;

/// The pace after one reading more: the readings before it by how long ago they were, its value,
/// and for a longer window how far away its end is.
fn rate(
    r#type: UsageType,
    length_s: Option<u64>,
    known: &[(i64, f64)],
    value: f64,
    ends_in: Option<i64>,
) -> Option<UsagePace> {
    let now = Time::from_millis(NOW)?;
    let mut usage = window("a", value, ends_in.map(|ends_in| (NOW + ends_in) / 1_000));
    (usage.length_s, usage.read_at) = (length_s, Some(now));
    if r#type == UsageType::Balance {
        (usage.left, usage.unit) = (usage.used.take(), Some("USD".to_owned()));
    }
    usage.r#type = r#type;
    let reading = Seen {
        source: "a".to_owned(),
        at: now,
        usage: usage.clone(),
    };
    let mut figure = KeptFigure {
        id: usage.id.clone(),
        answer: Some(reading.clone()),
        named_at: None,
        along: Vec::new(),
        series: None,
        alerts: Vec::new(),
        announced: None,
        ended: None,
        shown: Some(usage),
    };
    let mut recent = BTreeMap::new();
    let (zone, mut rows) = (TimeZone::UTC, Vec::new());
    follow(
        &mut figure,
        &reading,
        false,
        &mut recent,
        &mut 0,
        &zone,
        &mut rows,
    );
    let point = |(at, value): &(i64, f64)| {
        Some(Point {
            at: Time::from_millis(NOW + at)?,
            value: Number::new(*value)?,
            resets_at: None,
            source: "a".to_owned(),
            along: false,
        })
    };
    let mut readings: Vec<Point> = known.iter().filter_map(point).collect();
    readings.extend(recent.remove(&0)?);
    pace(&figure, &readings, now)
}

/// Protects a person who goes by "this lasts until": the digits are those of 0.20 on the same
/// series, taken from its own functions.
#[test]
fn a_rate_has_the_digits_of_0_20() {
    // The readings by how long ago they were, in minutes for a window and in hours for a balance,
    // the last value, and what it loses an hour.
    let table = "
        three-readings          window  40=10,20=14                      20  15.920812315531629
        two-readings            window  20=14                            20  -
        a-busy-hour             window  90=5,55=10,45=11,30=15.5,20=18,5=27 31 27.112920748532492
        an-idle-night           window  480=30,9=30,6=31,3=32            33  19.999999999999996
        an-unwritten-night      window  480=30,6=31,3=32                 33  20.00000000000006
        idle-until-now          window  50=10,40=20,30=30                30  -
        a-new-window            window  50=80,40=90,30=2,20=5,10=9       12  20.32296046989017
        topped-up               balance 20=100,10=80,8=150,7=145,6=140   135 1.5021310314938134
        read-every-8-h          balance 16=100,8=85                      70  1.875000000000009
        at-rest                 balance 12=60,10=55,7=50                 50  -
        only-rising             balance 3=10,2=20,1=30                   40  -
    ";
    let per_hour = |pace: Option<UsagePace>| pace?.per_hour.map(Number::get);
    for row in table.trim().lines() {
        let words: Vec<&str> = row.split_whitespace().collect();
        let (r#type, length_s, unit) = match words[1] {
            "window" => (UsageType::Window, Some(18_000), 60_000),
            _ => (UsageType::Balance, None, HOUR_MS),
        };
        let known = words[2].split(',').map(|reading| {
            let (ago, value) = reading.split_once('=').unwrap();
            let ago: i64 = ago.parse().unwrap();
            (-ago * unit, value.parse().unwrap())
        });
        let known: Vec<(i64, f64)> = known.collect();
        let value = words[3].parse().unwrap();
        let rate = per_hour(rate(r#type, length_s, &known, value, None));
        // A double is written with as many digits as it takes to read the same one again.
        let rate = rate.map_or_else(|| "-".to_owned(), |rate| rate.to_string());
        assert_eq!(rate, words[4], "{row}");
    }
    // A week needs no reading before this one. The last one here runs out in 59 % over 0.787 %/h.
    let week = |used, days: i64| {
        let ends_in = Some(days * DAY_MS);
        rate(UsageType::Window, Some(604_800), &[], used, ends_in)
    };
    assert_eq!(per_hour(week(12.0, 6)), Some(0.5));
    assert_eq!(per_hour(week(0.0, 7)), None, "a week that has not begun");
    let ahead = week(41.0, 5).unwrap();
    assert_eq!(ahead.runs_out_at, "2027-01-01T02:57:52.941Z".parse().ok());
    assert_eq!(per_hour(Some(ahead)), Some(0.787_037_037_037_037_1));
}
