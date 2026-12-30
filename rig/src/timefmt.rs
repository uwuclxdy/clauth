//! UTC stamps off epoch milliseconds, with no date crate: Claude Code and clauth
//! both spell time as ISO-8601 UTC (`…Z` in a transcript row, `+00:00` in clauth's
//! own JSON), and the ledger keys days as `YYYY-MM-DD`.

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`, a transcript row's `timestamp`.
pub fn iso_ms(ms: u64) -> String {
    let (y, mo, d, h, mi, s, ms_) = parts(ms);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms_:03}Z")
}

/// `YYYY-MM-DDTHH:MM:SSZ`, a usage cache's `resets_at`.
pub fn iso_secs(ms: u64) -> String {
    let (y, mo, d, h, mi, s, _) = parts(ms);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// `YYYY-MM-DDTHH:MM:SS+00:00`, clauth's own JSON stamp.
pub fn iso_clauth(ms: u64) -> String {
    let (y, mo, d, h, mi, s, _) = parts(ms);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00")
}

/// The day `ms` falls on, as the ledger keys one.
pub fn day(ms: u64) -> String {
    let (y, mo, d, ..) = parts(ms);
    format!("{y:04}-{mo:02}-{d:02}")
}

fn parts(ms: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let secs = ms / 1000;
    let milli = u32::try_from(ms % 1000).unwrap_or(0);
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
    let rem = u32::try_from(secs % 86_400).unwrap_or(0);
    let (y, mo, d) = civil_from_days(days);
    (y, mo, d, rem / 3600, (rem / 60) % 60, rem % 60, milli)
}

/// The civil date of a day count since 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(mp + if mp < 10 { 3 } else { -9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}
