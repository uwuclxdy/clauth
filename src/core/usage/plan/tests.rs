use super::*;
use crate::types::{
    common::{Harness, OpenEnum},
    profile::ProfileId,
};

/// Protects a person whose card is charged, or whose plan stops, on another day than clauth says: a
/// 31st in a short month, a year, a plan that was taken up again, one that the vendor calls
/// canceled, and a day that begins earlier than the one in UTC.
#[test]
fn a_plan_ends_and_bills_on_the_day_that_was_meant() {
    let day = |text: &str| text.parse::<Date>().ok();
    // It is 01:30 on the day after in this zone when it is 23:30 in UTC.
    let zone = TimeZone::fixed(jiff::tz::offset(2));
    let table = "
        ends       renews     period state    today      | ends       bills      before-the-week-ends
        -          2026-01-31 month  active   2026-02-01 | -          2026-02-28 no
        -          2026-01-31 month  active   2026-03-01 | -          2026-03-31 no
        -          2027-12-31 month  active   2028-02-01 | -          2028-02-29 no
        -          2025-12-15 year   active   2027-01-10 | -          2027-12-15 no
        -          2024-02-29 year   active   2025-01-10 | -          2025-02-28 no
        -          2026-04-10 month  active   2026-04-10 | -          2026-04-10 yes
        2026-04-12 2026-04-11 month  active   2026-04-10 | 2026-04-12 -          yes
        2026-04-13 -          month  active   2026-04-10 | 2026-04-13 -          no
        2026-09-02 2026-10-20 month  active   2026-11-14 | -          2026-11-20 no
        2026-09-02 2026-03-15 month  active   2026-11-14 | 2026-09-02 -          yes
        -          -          month  active   2026-04-10 | -          -          -
        -          2026-04-11 month  canceled 2026-04-10 | -          -          -
        2026-04-11 2026-05-01 month  canceled 2026-04-10 | 2026-04-11 -          -
    ";
    for row in table.trim().lines().skip(1) {
        let words: Vec<&str> = row.split_whitespace().collect();
        let entry = ProfileEntry {
            id: ProfileId::new("a").unwrap(),
            name: "a".to_owned(),
            harness: Harness::Claude,
            note: None,
            disabled: false,
            alert_at: None,
            plan_ends: day(words[0]),
            plan_renews: day(words[1]),
            renews_yearly: words[2] == "year",
            keys: std::collections::BTreeMap::new(),
        };
        let facts = AccountFacts {
            plan: Some("Max".to_owned()),
            state: Some(ProfileAccountPlanState::read(words[3])),
            ..AccountFacts::default()
        };
        let now = day(words[4])
            .unwrap()
            .0
            .yesterday()
            .unwrap()
            .at(23, 30, 0, 0);
        let now: Time = TimeZone::UTC.to_timestamp(now).unwrap().into();
        // The week ends two days later, before the third begins here.
        let week_ends = Time::from_millis(now.as_millis() + 2 * 86_400_000);
        let plan = plan(&entry, &facts, week_ends, now, &zone).unwrap();
        let before = match words[8] {
            "-" => None,
            "yes" => Some(true),
            _ => Some(false),
        };
        assert_eq!(
            (plan.ends_at, plan.bills_at, plan.before_weekly_reset),
            (day(words[6]), day(words[7]), before),
            "{row}"
        );
        let plan = super::plan(&entry, &facts, None, now, &zone).unwrap();
        assert_eq!(plan.before_weekly_reset, None, "{row}, no weekly window");
    }
}
