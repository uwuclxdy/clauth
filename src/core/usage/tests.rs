use std::collections::BTreeSet;

use super::*;
use crate::{
    core::{Entered, Event as Any, host::Revs, step},
    types::{
        common::{Harness, Number},
        host::HostId,
        private::{Config, Kept, Read, Row, Source},
        usage::UsageFrom,
    },
    wire::{Reply, anthropic},
};

const HOUR: i64 = 3_600;
/// 2026-12-29T00:00:00Z, in seconds.
const NOW: i64 = 1_798_502_400;

fn at(seconds: i64) -> Time {
    Time::from_millis(seconds * 1_000).unwrap()
}

const fn source(name: &'static str, says: Says) -> Source {
    Source {
        name,
        vendor: "prov_anthropic",
        says,
    }
}

const ROUTE: Source = source("route", Says::Everything);
const PROBE: Source = source("probe", Says::ItsPart);
const HEADERS: Source = source("headers", Says::Along);
const LINE: Source = source("line", Says::Along);

/// A window with the share that is used and its end, in seconds.
pub(super) fn window(id: &str, used: f64, resets_at: Option<i64>) -> Usage {
    let is_short = id == "5h";
    Usage {
        id: Id::new(id).unwrap(),
        r#type: UsageType::Window,
        name: id.to_owned(),
        unit: Some("percent".to_owned()),
        used: Number::new(used),
        left: None,
        of: None,
        length_s: Some(if is_short { 18_000 } else { 604_800 }),
        resets_at: resets_at.map(at),
        expires_at: None,
        model: None,
        read_at: None,
        from: Some(UsageFrom::Usage),
        state: UsageState::Live,
        guessed: None,
        pace: None,
        text: None,
        extra: Extra::default(),
    }
}

fn landed(source: Source, read_at: i64, figures: Vec<Usage>) -> Landed {
    Landed {
        on: None,
        source,
        at: at(read_at),
        read: Read {
            figures,
            ..Read::default()
        },
        file: None,
    }
}

/// What is shown after these readings came in this order: id, share, end, time.
type Shown = Vec<(String, Option<f64>, Option<i64>, i64)>;

fn shown(readings: &[&Landed], now: i64) -> Shown {
    let mut account = KeptAccount::default();
    for landed in readings {
        account::land(&mut account, landed, landed.at, at(NOW));
    }
    account::look(&mut account, at(now), STALE_MS);
    let mut shown: Shown = account
        .figures
        .iter()
        .filter_map(|figure| figure.shown.as_ref())
        .map(|usage| {
            let seconds = |time: Time| time.as_millis() / 1_000;
            (
                usage.id.as_str().to_owned(),
                usage.used.map(Number::get),
                usage.resets_at.map(seconds),
                usage.read_at.map_or(0, seconds),
            )
        })
        .collect();
    shown.sort_by(|one, other| one.0.cmp(&other.0));
    shown
}

/// Protects a person from figures that go back: a status line paints old ones again, sessions read
/// at different times, and only a newer window may show less.
#[test]
fn a_reading_never_takes_a_window_back() {
    let reset = NOW + HOUR;
    // Known: 40 %, read a minute ago.
    let table = [
        // used, reset, read at -> used, reset, read at
        ("the same", 40.0, reset, -60, 40.0, reset, -60),
        ("lower", 30.0, reset, -10, 40.0, reset, -60),
        ("older", 55.0, reset, -90, 40.0, reset, -60),
        ("higher", 55.0, reset, -10, 55.0, reset, -10),
        (
            "reset off by 600 s",
            55.0,
            reset + 600,
            -10,
            55.0,
            reset,
            -10,
        ),
        (
            "the next window",
            2.0,
            reset + 601,
            -10,
            2.0,
            reset + 601,
            -10,
        ),
        ("the last window", 99.0, reset - 601, -10, 40.0, reset, -60),
        ("a window that passed", 99.0, NOW, -10, 40.0, reset, -60),
        ("no share", f64::NAN, reset, -10, 40.0, reset, -60),
    ];
    for (name, used, resets_at, read, want_used, want_reset, want_read) in table {
        let known = landed(ROUTE, NOW - 60, vec![window("5h", 40.0, Some(reset))]);
        let next = landed(LINE, NOW + read, vec![window("5h", used, Some(resets_at))]);
        let want = (
            "5h".to_owned(),
            Some(want_used),
            Some(want_reset),
            NOW + want_read,
        );
        assert_eq!(shown(&[&known, &next], NOW), [want], "{name}");
    }
}

/// Every order of these.
fn orders<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for at in 0..items.len() {
        let mut rest = items.to_vec();
        let first = rest.remove(at);
        for mut order in orders(&rest) {
            order.insert(0, first.clone());
            all.push(order);
        }
    }
    all
}

/// Readings as a text: who, how many seconds ago, and each figure as `id=share@end`, the end in
/// seconds from now.
fn readings(text: &str) -> Vec<Landed> {
    let reading = |text: &str| {
        let mut words = text.split_whitespace();
        let source = match words.next().unwrap() {
            "route" => ROUTE,
            "probe" => PROBE,
            "headers" => HEADERS,
            _ => LINE,
        };
        let ago: i64 = words.next().unwrap().parse().unwrap();
        let figure = |word: &str| {
            let (id, rest) = word.split_once('=').unwrap();
            let (used, end) = rest.split_once('@').unwrap();
            let end = end.parse::<i64>().ok().map(|end| NOW + end);
            window(id, used.parse().unwrap(), end)
        };
        landed(source, NOW - ago, words.map(figure).collect())
    };
    text.split(';').map(reading).collect()
}

/// Protects the same person where four sources tell of one window: replies overtake each other, and
/// what stands afterwards is the same whichever came first.
#[test]
fn every_order_of_the_same_readings_shows_the_same() {
    // The readings, then what is shown: id, share, end, and how long ago it was read.
    let table = [
        // A session saw more than the vendor said.
        (
            "route 600 5h=40@7200; line 500 5h=47@7201; headers 550 5h=45@7200; \
             line 700 5h=90@7200; probe 650 5h=39@7200",
            ("5h", 47.0, 7_200, 500),
        ),
        // Of two answers the later one counts, whoever asked.
        (
            "route 600 5h=40@7200; probe 650 5h=52@7200",
            ("5h", 40.0, 7_200, 600),
        ),
        // A banked reset gave the same window back, and a day old line is painted again.
        (
            "route 600 5h=100@7200; line 590 5h=100@7200; route 300 5h=0@7200; \
             line 200 5h=3@7200; line 86400 5h=80@-79200",
            ("5h", 3.0, 7_200, 200),
        ),
        // An answer from between two sessions leaves the later one alone.
        (
            "line 400 5h=60@7200; line 100 5h=12@7200; route 300 5h=10@7200",
            ("5h", 12.0, 7_200, 100),
        ),
        // A new window began, and the vendor still told of the old one.
        (
            "route 600 5h=98@-60; line 30 5h=1@17940; route 20 5h=98@-60",
            ("5h", 1.0, 17_940, 30),
        ),
        // Nobody had opened the window, then a session did.
        (
            "route 600 5h=0@-; headers 60 5h=2@7200",
            ("5h", 2.0, 7_200, 60),
        ),
        // What the last answer does not name is gone, a session's figure from before it too.
        (
            "route 600 7d=50@259200 7d:opus=70@259200; line 550 5h=5@7200; \
             route 300 7d=51@259200; headers 250 7d=20@259200",
            ("7d", 51.0, 259_200, 300),
        ),
    ];
    for (text, (id, used, end, ago)) in table {
        let want = (id.to_owned(), Some(used), Some(NOW + end), NOW - ago);
        for order in orders(&readings(text).iter().collect::<Vec<_>>()) {
            assert_eq!(shown(&order, NOW), std::slice::from_ref(&want), "{text}");
        }
    }
    // It ends, and nobody looks: the old share is shown no more, and no new one is made up.
    let after = shown(&[&readings("route 60 5h=97@7200")[0]], NOW + 7_200);
    let want = ("5h".to_owned(), None, Some(NOW + 7_200), NOW - 60);
    assert_eq!(after, [want]);
}

fn profile(id: &str) -> ProfileId {
    ProfileId::new(id).unwrap()
}

/// A world with these profiles, each with the percent at which it rings, as an engine makes it.
fn world(profiles: &[(&str, Option<u32>)]) -> World {
    let entry = |(id, alert_at): &(&str, Option<u32>)| ProfileEntry {
        id: profile(id),
        name: (*id).to_owned(),
        harness: Harness::Claude,
        note: None,
        disabled: false,
        alert_at: alert_at.map(Number::from),
        plan_ends: None,
        plan_renews: None,
        renews_yearly: false,
        keys: BTreeMap::new(),
    };
    let started = host::Started {
        new_id: HostId::new("host_a").unwrap(),
        name: "a".to_owned(),
        version: "1.0.0".to_owned(),
        since: at(NOW),
        stays: false,
        kept: Kept::default(),
        config: Config {
            profiles: profiles.iter().map(entry).collect(),
            ..Config::default()
        },
        look: 0,
        logins: BTreeMap::new(),
        managed: Vec::new(),
        revs: Revs::default(),
        zone: TimeZone::UTC,
        under_way: BTreeSet::new(),
    };
    let mut world = World::default();
    let event = host::Event::Started(Box::new(started));
    step(&mut world, Any::Host(entered(event, NOW)));
    world
}

fn entered<E>(event: E, now: i64) -> Entered<E> {
    Entered {
        wall: at(now),
        boot: std::time::Duration::ZERO,
        event,
    }
}

/// This lands on a profile.
fn land_on(world: &mut World, who: &str, mut landed: Landed, now: i64) -> Step {
    landed.on = Some(profile(who));
    let landed = Event::Landed(Box::new(landed));
    step(world, Any::Usage(entered(landed, now)))
}

/// Protects a person who decides by a rate, and the history: replies overtake each other, and what
/// was used up in the hour and how fast is the same whichever came first.
#[test]
fn readings_in_any_order_give_one_sum_and_one_pace() {
    // 40, 50, 45 because the vendor says so, 60, 70: 10, 15 and 10 were used up. The rate begins
    // with the 45, the last one that fell.
    let readings = readings(
        "route 240 5h=40@7200; headers 180 5h=50@7200; route 120 5h=45@7200; \
         line 60 5h=60@7200; line 30 5h=70@7200",
    );
    for order in orders(&readings) {
        let mut world = world(&[("one", None)]);
        let mut hour = None;
        for landed in order.iter().cloned() {
            for row in land_on(&mut world, "one", landed, NOW).rows {
                if let Row::Usage(UsageRow::Hour(_, _, sum)) = row {
                    hour = Some([sum.first, sum.last, sum.highest, sum.spent].map(Number::get));
                }
            }
        }
        let pace = world.profile.shown[&profile("one")].usage[0].pace.clone();
        let pace = pace.map(|pace| (pace.per_hour.map(Number::get), pace.runs_out_at));
        assert_eq!(hour, Some([40.0, 70.0, 70.0, 35.0]), "{order:?}");
        let runs_out_at = "2026-12-29T00:02:24.444Z".parse().ok();
        let want = (Some(747.689_509_456_647_2), runs_out_at);
        assert_eq!(pace, Some(want), "{order:?}");
    }
}

/// Protects a person from a share that the vendor names no more, or in a way that nobody can read:
/// the old one stands no longer as if it had just been read.
#[test]
fn a_figure_that_an_answer_lacks_stands_no_more() {
    // The second answer, what it names and nobody can read, what stands then, and what is said.
    let table = [
        ("route 30", None, &[][..], None),
        (
            "route 30 7d=25@259200",
            Some("5h"),
            &[("7d", 25.0)][..],
            Some("can't read usage"),
        ),
        ("route 30", Some("5h"), &[][..], Some("can't read usage")),
    ];
    for (text, unread, want, say) in table {
        let mut world = world(&[("one", None)]);
        let mut every = readings(&format!("route 60 5h=30@7200 7d=20@259200; {text}"));
        every[1].read.unread.extend(unread.map(ToOwned::to_owned));
        every[1].read.verdict = unread.map(|_| Verdict::Failed);
        for landed in every {
            land_on(&mut world, "one", landed, NOW);
        }
        let profile = &world.profile.shown[&profile("one")];
        let share = |it: &Usage| (it.id.as_str().to_owned(), it.used.map(Number::get));
        let shown: Vec<_> = profile.usage.iter().map(share).collect();
        let want = want
            .iter()
            .map(|(id, used)| ((*id).to_owned(), Some(*used)));
        assert_eq!(shown, want.collect::<Vec<_>>(), "{text} {unread:?}");
        let said = profile.reading.as_ref().and_then(|it| it.say.as_deref());
        assert_eq!(said, say, "{text} {unread:?}");
    }
}

/// Protects the person behind two profiles of one account from hearing of a thing twice, and the
/// history from beginning anew, when the vendor says late whose login it is.
#[test]
fn a_profile_that_joins_an_account_brings_what_was_told_and_remembered() {
    let mut world = world(&[("one", None), ("two", Some(95))]);
    let told = |step: &Step| -> Vec<&str> { step.events.iter().map(|it| it.event).collect() };
    // Whose login the reply says it is, and on which plan.
    let mut every = readings("probe 60; route 30 5h=96@100 7d=50@-15; route 0 5h=97@100");
    let facts = [
        (Some("acct"), Some("Max")),
        (None, Some("Pro")),
        (Some("acct"), None),
    ];
    for (landed, (id, plan)) in every.iter_mut().zip(facts) {
        landed.read.account.id = id.map(ToOwned::to_owned);
        landed.read.account.plan = plan.map(ToOwned::to_owned);
    }
    let [first, own, last] = every.try_into().unwrap();
    land_on(&mut world, "one", first, NOW - 60);
    let rang = land_on(&mut world, "two", own, NOW - 30);
    assert_eq!(told(&rang), ["usage.threshold_crossed"]);
    let tick = Any::Host(entered(host::Event::Tick, NOW - 10));
    assert_eq!(
        told(&step(&mut world, tick)),
        ["usage.expiring", "usage.reset"]
    );

    let joined = land_on(&mut world, "two", last, NOW);
    assert_eq!(told(&joined), [] as [&str; 0]);
    assert_eq!(joined.effects.len(), 0, "{:?}", joined.effects);
    let account = &world.usage.accounts["prov_anthropic/acct"];
    assert_eq!(account.facts.plan.as_deref(), Some("Pro"));
    let numbers = account
        .figures
        .iter()
        .map(|it| Some(it.series.as_ref()?.number));
    assert_eq!(numbers.collect::<Vec<_>>(), [Some(0), Some(1)]);
}

/// Protects two profiles on one account from being counted twice and asked for twice, and each from
/// showing the figures of an account that is not its own.
#[test]
fn profiles_of_one_account_share_its_figures_and_leave_it_alone() {
    type Seen<'a> = [&'a [f64]; 2];
    let mut world = world(&[("one", None), ("two", None)]);
    let shown = |world: &World, who: &str| -> Vec<f64> {
        let usage = &world.profile.shown[&profile(who)].usage;
        usage.iter().filter_map(|it| Some(it.used?.get())).collect()
    };
    let signs_in = |who: &str| Event::NewLogin {
        profile: profile(who),
        vendor: "prov_anthropic".to_owned(),
        account: None,
    };
    // Who does what after so many seconds, then what each sees and who is asked for the account.
    // `reads 30`: its week is at 30 %. `is acct`: the vendor names its account.
    let table: [(&str, &str, i64, Seen<'_>, Option<&str>); 11] = [
        // The figures come before anybody knows whose they are.
        ("one", "reads 30", 0, [&[30.0], &[]], None),
        ("two", "reads 31", 1, [&[30.0], &[31.0]], None),
        ("one", "is acct", 2, [&[30.0], &[31.0]], Some("one")),
        ("two", "is acct", 3, [&[31.0], &[31.0]], Some("one")),
        // One login is refused: the other is asked, and both still see the account.
        ("one", "is refused", 90, [&[31.0], &[31.0]], Some("two")),
        // It signs in elsewhere, and a late reply to the old login changes nothing.
        ("one", "signs in", 200, [&[], &[31.0]], Some("two")),
        ("one", "reads 34", 199, [&[], &[31.0]], Some("two")),
        ("two", "reads 33", 210, [&[], &[33.0]], Some("two")),
        // The last login of the account is refused: nobody can read these figures any more.
        ("two", "is refused", 270, [&[], &[]], None),
        // The new login is the old account after all: what it read since stands there.
        ("one", "reads 36", 290, [&[36.0], &[]], None),
        ("one", "is acct", 291, [&[36.0], &[36.0]], Some("one")),
    ];
    for (who, what, after, [one, two], asked) in table {
        let now = NOW + after;
        let (verb, rest) = what.split_once(' ').unwrap();
        let source = if rest == "acct" { PROBE } else { ROUTE };
        let mut landed = landed(source, now, Vec::new());
        landed.on = Some(profile(who));
        match rest {
            "acct" => landed.read.account.id = Some(rest.to_owned()),
            "refused" => landed.read.verdict = Some(Verdict::Rejected),
            used => landed.read.figures.extend(
                used.parse()
                    .map(|used| window("7d", used, Some(NOW + 72 * HOUR))),
            ),
        }
        let event = match verb {
            "signs" => signs_in(who),
            _ => Event::Landed(Box::new(landed)),
        };
        step(
            &mut world,
            Any::Usage(entered(event, now.max(NOW + 201 * i64::from(after == 199)))),
        );
        assert_eq!(
            [shown(&world, "one"), shown(&world, "two")],
            [one, two],
            "{who} {what}"
        );
        let askers = world.usage.askers();
        let asker = askers.get("prov_anthropic/acct").map(ToString::to_string);
        assert_eq!(asker.as_deref(), asked, "{who} {what}");
    }
}

/// Protects a person whose own plan and team seat share one email: each profile keeps its own
/// figures and its own login is asked.
#[test]
fn two_plans_of_one_person_stay_their_own() {
    let mut w = world(&[("private", None), ("work", None)]);
    let about = |org: &str| {
        let q = format!(r#"{{"account":{{"uuid":"p"}},"organization":{{"uuid":"{org}"}}}}"#);
        (anthropic::PROFILE.read)(&[Reply::good(q)], at(NOW))
    };
    let usage = |used: f64| {
        let q = format!(r#"{{"five_hour":{{"utilization":{used}}}}}"#);
        (anthropic::USAGE.read)(&[Reply::good(q)], at(NOW))
    };
    let put = |w: &mut World, who: &str, source: Source, read: Read, now: i64| {
        let mut one = landed(source, now, Vec::new());
        one.read = read;
        land_on(w, who, one, now);
    };
    let (p, u) = (anthropic::PROFILE.source, anthropic::USAGE.source);
    put(&mut w, "private", p, about("max"), NOW);
    put(&mut w, "private", u, usage(97.0), NOW);
    put(&mut w, "work", u, usage(4.0), NOW + 5);
    put(&mut w, "work", p, about("team"), NOW + 6);
    for (who, id, used) in [("private", "p:max", 97.0), ("work", "p:team", 4.0)] {
        let shown = &w.profile.shown[&profile(who)];
        let id2 = shown.account.as_ref().and_then(|a| a.id.as_deref());
        assert_eq!(id2, Some(id));
        assert_eq!(shown.usage[0].used.map(Number::get), Some(used));
    }
    let askers = w.usage.askers();
    let asker = |k: &str| askers.get(k).map(ToString::to_string);
    assert_eq!(asker("prov_anthropic/p:max").as_deref(), Some("private"));
    assert_eq!(asker("prov_anthropic/p:team").as_deref(), Some("work"));
}
