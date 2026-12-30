use super::*;

const HOUR: i64 = 3_600;
/// 2026-12-29T00:00:00Z, in seconds.
const NOW: i64 = 1_798_502_400;

fn at(seconds: i64) -> Time {
    Time::from_millis(seconds * 1_000).unwrap()
}

fn reading(used: f64, resets_at: i64) -> Reading {
    Reading {
        v: Reading::V,
        session: "s".to_owned(),
        chat: String::new(),
        five_hour: Some(SeenWindow { used, resets_at }),
        seven_day: None,
    }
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
        let mut usage = Vec::new();
        let known = reading(40.0, reset);
        assert!(fold(&mut usage, &known, at(NOW - 60), at(NOW)), "{name}");
        fold(
            &mut usage,
            &reading(used, resets_at),
            at(NOW + read),
            at(NOW),
        );
        let window = &usage[0];
        assert_eq!(
            (window.used, window.resets_at, window.read_at),
            (
                Number::new(want_used),
                Some(at(want_reset)),
                Some(at(NOW + want_read))
            ),
            "{name}"
        );
    }
}
