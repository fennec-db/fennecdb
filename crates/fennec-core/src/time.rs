//! Time: epoch milliseconds <-> calendar.
//!
//! `timestamp` values are stored as **UTC epoch milliseconds** (i64).
//! Milliseconds because that is the browser side's natural unit
//! (`Date.now()`), and an i64 spans +-2.9e8 years -- no sub-unit overflow.
//!
//! The calendar conversion is the method from Howard Hinnant's
//! "chrono-Compatible Low-Level Date Algorithms": integer arithmetic,
//! leap-year and century rules included, no tables and no dependencies.

use crate::error::{Error, Result};

/// Day count (1970-01-01 = 0) -> (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) -> day count (1970-01-01 = 0).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Epoch ms -> (day, ms within the day). Correct for negative times too:
/// Rust's `%` can leave a negative remainder, which is corrected here.
fn split(ms: i64) -> (i64, i64) {
    let day = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    (day, rem)
}

fn parts(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let (day, rem) = split(ms);
    let (y, mo, d) = civil_from_days(day);
    (
        y,
        mo,
        d,
        (rem / 3_600_000) as u32,
        (rem / 60_000 % 60) as u32,
        (rem / 1000 % 60) as u32,
        (rem % 1000) as u32,
    )
}

/// ISO-8601, UTC: `2026-09-19T12:34:56.789Z`. Milliseconds omitted when zero.
pub fn format_iso(ms: i64) -> String {
    let (y, mo, d, h, mi, s, milli) = parts(ms);
    if milli == 0 {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
    } else {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
    }
}

/// PostgreSQL's `DateStyle = ISO` output format: `2026-09-19 12:34:56.789+00`.
///
/// This is the format used on the wire, not ISO-8601: the psycopg and pgjdbc
/// parsers assume input in the server's own format and may reject text that
/// uses `T` and `Z`.
pub fn format_pg(ms: i64) -> String {
    let (y, mo, d, h, mi, s, milli) = parts(ms);
    if milli == 0 {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}+00")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{milli:03}+00")
    }
}

/// One part of a time: `least` to `most` digits and nothing beside them, no
/// sign and no space.
fn digits(s: &str, least: usize, most: usize) -> Option<i64> {
    let digits = (least..=most).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    match digits {
        true => crate::num::parse_i64(s),
        false => None,
    }
}

/// Whether `name`, a word after a time's offset, names its zone: an
/// abbreviation or a name, `UTC`, `ChST`, `Europe/Istanbul`, or, where the
/// zone has none, its offset again, `+03` or `+0545`. PHP's `+10 days` there
/// is a time ten days on, and no name.
fn names_zone(name: &str) -> bool {
    let [first, rest @ ..] = name.as_bytes() else {
        return false;
    };
    let again = matches!(first, b'+' | b'-');
    let of_one = |b: &u8| {
        b.is_ascii_digit()
            || !again && (b.is_ascii_alphabetic() || matches!(b, b'/' | b'_' | b'+' | b'-'))
    };
    (again || first.is_ascii_uppercase()) && rest.len() > 1 && rest.iter().all(of_one)
}

/// Epoch ms from text. Accepted forms:
/// `2026-09-19`, `2026-09-19T12:34:56`, `... 12:34:56.789`, trailing `Z`,
/// `+03:00`, `+0300` or `+03`. UTC is assumed when no time zone is given; a
/// month, a day and a part of the time may be of one digit, a space stand
/// for the `T`, and digits past the milliseconds are passed over. The zone's
/// name may follow the offset, which has said the time already: RFC 9557's
/// `[Europe/Istanbul]`, as Java's `ZonedDateTime` and JavaScript's `Temporal`
/// write one, or after a space Go's `UTC`, `MSK` and `+03` and Elixir's `+03
/// Europe/Istanbul`. A name with no offset is a clock this reads no zone's
/// table for, and none.
///
/// Every other text is refused, never read as the nearest of them: a wrong
/// time is stored and not seen again. `+99:00` was four days off, `+garbage03`
/// was `+03`, `28-02-26` the year 28 and `10:-5:00` five to ten. The refusal
/// shows the form by a time of it, the least that says it: 32 bytes of the
/// browser module, none of them once it is compressed.
pub fn parse(text: &str) -> Result<i64> {
    parse_told(text, true)
}

/// [`parse`], a refusal's words left out where no one is `told` them: a
/// filter that compares each row's text with a time (`Value::cmp_read`)
/// wrote a refusal for each that names none, and dropped it, 1 172
/// instructions a comparison where 506 do. An `Option` in its place was 314
/// bytes more of the browser module, this 59.
pub(crate) fn parse_told(text: &str, told: bool) -> Result<i64> {
    read(text.trim()).ok_or_else(|| {
        Error::Type(match told {
            true => format!("invalid timestamp: `{text}`, not like `2026-12-25T07:00:00Z`"),
            false => String::new(),
        })
    })
}

fn read(t: &str) -> Option<i64> {
    // `[Europe/Istanbul][u-ca=gregory]`, to the end and with no space in it.
    let tagged = t.ends_with(']');
    let t = match tagged {
        true => {
            let (t, tags) = t.split_once('[')?;
            if tags.len() < 2 || tags.contains(' ') {
                return None;
            }
            t
        }
        false => t,
    };
    // Time zone suffix.
    let (body, offset_min) = if let Some(rest) = t.strip_suffix('Z').or(t.strip_suffix('z')) {
        (rest, 0i64)
    } else {
        // Only characters past the 10th are scanned, so the `-` inside the
        // date part is not mistaken for a sign.
        let sign = t
            .char_indices()
            .skip(10)
            .find(|(_, c)| *c == '+' || *c == '-');
        match sign {
            Some((i, c)) => {
                // No slice that can panic: its formatting of a `char` kept
                // tables in the browser module that nothing else used.
                let (b, off) = t.split_at_checked(i)?;
                let mut off = off.get(1..)?;
                if let Some((o, name)) = off.split_once(' ') {
                    if !name.split(' ').all(names_zone) {
                        return None;
                    }
                    off = o;
                }
                let (hours, minutes) = match off.len() {
                    2 => (off, "00"),
                    4 => off.split_at_checked(2)?,
                    _ => off.split_once(':')?,
                };
                let (hours, minutes) = (digits(hours, 2, 2)?, digits(minutes, 2, 2)?);
                if hours > 23 || minutes > 59 {
                    return None;
                }
                let m = hours * 60 + minutes;
                (b, if c == '-' { -m } else { m })
            }
            // A zone's clock, and no offset to read it by.
            None if tagged => return None,
            None => (t, 0),
        }
    };

    let body = body.trim();
    let (date, time) = match body.split_once(['T', 't', ' ']) {
        Some((d, t)) => (d, t.trim()),
        None => (body, ""),
    };

    // A year past nine digits is past every `i64` of milliseconds, and a `+`
    // before one is how JavaScript's `toISOString` writes one past 9999.
    let mut dp = date.split('-');
    let y = dp.next()?;
    let y = digits(y.strip_prefix('+').unwrap_or(y), 4, 9)?;
    let mo = digits(dp.next()?, 1, 2)? as u32;
    let d = digits(dp.next()?, 1, 2)? as u32;
    if dp.next().is_some() || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }

    let (mut h, mut mi, mut s, mut milli) = (0i64, 0i64, 0i64, 0i64);
    if !time.is_empty() {
        let mut tp = time.split(':');
        h = digits(tp.next()?, 1, 2)?;
        if let Some(v) = tp.next() {
            mi = digits(v, 1, 2)?;
        }
        if let Some(v) = tp.next() {
            let sec = match v.split_once('.') {
                Some((sec, frac)) => {
                    // Digits all, of which three are milliseconds.
                    if !frac.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    let f = frac.get(..3).unwrap_or(frac);
                    milli = digits(f, 1, 3)? * 10i64.pow(3 - f.len() as u32);
                    sec
                }
                None => v,
            };
            s = digits(sec, 1, 2)?;
        }
        if tp.next().is_some() || h > 23 || mi > 59 || s > 60 {
            return None;
        }
    }

    let day = days_from_civil(y, mo, d);
    // A day that is not on the calendar (like Feb 31) round-trips differently.
    if civil_from_days(day) != (y, mo, d) {
        return None;
    }
    let ms = h * 3_600_000 + mi * 60_000 + s * 1000 + milli - offset_min * 60_000;
    day.checked_mul(86_400_000)?.checked_add(ms)
}

/// Current time (epoch ms).
///
/// There is no clock on `wasm32-unknown-unknown` -- `SystemTime::now()` panics.
/// On that target `now()` returns an error: the browser module reads the time
/// it is handed with each statement (`fennec_query`'s last argument,
/// `Date.now()` in `fennec.js`, through `Database::set_clock`), and only a
/// statement handed none reaches this.
///
/// A simulation's build (`--cfg fennec_sim`) reads the wall clock its
/// scheduler handed this thread (`sim::set`), where it handed one.
#[cfg(not(target_arch = "wasm32"))]
pub fn now_ms() -> Result<i64> {
    use std::time::{SystemTime, UNIX_EPOCH};
    #[cfg(fennec_sim)]
    if let Some(ms) = sim::wall_ms() {
        return Ok(ms);
    }
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => Ok(d.as_millis() as i64),
        Err(e) => Ok(-(e.duration().as_millis() as i64)),
    }
}

/// Monotonic time, as `Instant::now()` reads it: what a wait or a rate is
/// measured by. A simulation's build (`--cfg fennec_sim`) reads the
/// monotonic clock its scheduler handed this thread (`sim::set`), where
/// it handed one. None on wasm32, where `Instant::now()` panics.
#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub fn instant() -> std::time::Instant {
    #[cfg(fennec_sim)]
    if let Some(at) = sim::instant() {
        return at;
    }
    std::time::Instant::now()
}

#[cfg(target_arch = "wasm32")]
pub fn now_ms() -> Result<i64> {
    Err(Error::Query(
        "now() is unavailable on this target: the statement was handed no time".into(),
    ))
}

/// A deterministic simulation's clocks (`--cfg fennec_sim`, which no
/// release is built with: every crate that ships refuses it). Its scheduler
/// steps every node of a run on one thread, and before it steps one hands
/// the thread that node's clocks ([`set`]), which `now_ms` and `instant`
/// read in place of the system's. Per thread, so a thread the run did not
/// mean to start reads the system's clock -- and the run's two passes
/// differ, which the simulation catches -- rather than borrowing a node's.
#[cfg(fennec_sim)]
pub mod sim {
    use std::cell::Cell;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    thread_local! {
        /// The wall clock of the node this thread steps, in epoch
        /// milliseconds.
        static WALL: Cell<Option<i64>> = const { Cell::new(None) };
        /// Its monotonic clock, in milliseconds since the run's start.
        static MONOTONIC: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// The run's start, taken at its first [`set`]: what every node's
    /// monotonic milliseconds count from. A run is a process of its own.
    static START: OnceLock<Instant> = OnceLock::new();

    /// Hands this thread the clocks of the node stepped next: its wall
    /// clock, in epoch milliseconds, and its monotonic one, in milliseconds
    /// since the run's start. They stand until the next `set` or [`clear`].
    pub fn set(wall_ms: i64, monotonic_ms: u64) {
        START.get_or_init(Instant::now);
        WALL.set(Some(wall_ms));
        MONOTONIC.set(Some(monotonic_ms));
    }

    /// Gives this thread back the system's clocks.
    pub fn clear() {
        WALL.set(None);
        MONOTONIC.set(None);
    }

    /// The wall clock this thread was handed, if one: what `now_ms` reads.
    pub fn wall_ms() -> Option<i64> {
        WALL.get()
    }

    /// The instant this thread's monotonic clock stands at, if it was
    /// handed one: the run's start plus its milliseconds. What `instant`
    /// reads.
    pub fn instant() -> Option<Instant> {
        let ms = MONOTONIC.get()?;
        Some(*START.get()? + Duration::from_millis(ms))
    }

    /// What a blocking wait calls, under the cfg, just before it would wait.
    /// A simulation runs on one thread, so nothing could end the wait: the
    /// scheduler's seams keep what it runs off every one, and reaching one
    /// is a bug of a seam. The panic names the wait (`what`, as
    /// `"Feed::wait_sent"`) and, by `track_caller`, where it is.
    #[track_caller]
    pub fn never_blocks(what: &str) -> ! {
        panic!("a simulation reached a blocking wait, {what}: nothing on its one thread can end it")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_roundtrip_covers_leap_rules() {
        // 1600 (leap), 1700/1800/1900 (not), 2000 (leap), 2400 (leap)
        for (y, m, d) in [
            (1600, 2, 29),
            (1900, 2, 28),
            (2000, 2, 29),
            (2024, 2, 29),
            (2026, 9, 19),
            (1969, 12, 31),
            (1970, 1, 1),
            (2400, 2, 29),
        ] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d), "{y}-{m}-{d}");
        }
        // Consecutive days must be consecutive numbers.
        let mut prev = days_from_civil(1999, 12, 31);
        for (y, m, d) in [(2000, 1, 1), (2000, 1, 2)] {
            let cur = days_from_civil(y, m, d);
            assert_eq!(cur, prev + 1);
            prev = cur;
        }
    }

    #[test]
    fn parse_and_format_roundtrip() {
        for s in [
            "1970-01-01T00:00:00Z",
            "2026-09-19T12:34:56Z",
            "2026-09-19T12:34:56.789Z",
            "1969-07-20T20:17:40Z",
        ] {
            assert_eq!(format_iso(parse(s).unwrap()), s);
        }
        // Equivalent spellings land on the same instant.
        let t = parse("2026-09-19T12:34:56Z").unwrap();
        assert_eq!(parse("2026-09-19 12:34:56").unwrap(), t);
        assert_eq!(parse("2026-09-19T15:34:56+03:00").unwrap(), t);
        assert_eq!(parse("2026-09-19T15:34:56+0300").unwrap(), t);
        assert_eq!(parse("2026-09-19T09:34:56-03").unwrap(), t);
        assert_eq!(
            parse("2026-09-19").unwrap(),
            t - 12 * 3_600_000 - 34 * 60_000 - 56_000
        );
        // Fractional seconds are aligned to 3 digits.
        assert_eq!(parse("2026-09-19T00:00:00.5Z").unwrap() % 1000, 500);
        assert_eq!(parse("2026-09-19T00:00:00.123456Z").unwrap() % 1000, 123);
    }

    #[test]
    fn invalid_timestamps_are_rejected() {
        for s in [
            "2026-02-31T00:00:00Z", // not on the calendar
            "2026-13-01",
            "2026-09-19T25:00:00Z",
            "yesterday",
            "2026/09/19",
            "2026-09-19T12:34:56+9",
        ] {
            assert!(parse(s).is_err(), "`{s}` was accepted");
        }
    }

    /// A text that is no time as written is none: each of these was read as
    /// the nearest one it held, and stored. Beside each kind the nearest
    /// that is a time, which stays one.
    #[test]
    fn a_time_is_read_as_written_or_refused() {
        for s in [
            // An offset is `Z`, `+hh`, `+hhmm` or `+hh:mm`, of a clock's
            // hours and minutes.
            "2026-05-03T10:00:00+99:00",
            "2026-05-03T10:00:00+24:00",
            "2026-05-03T10:00:00+03:99",
            "2026-05-03T10:00:00+0060",
            "2026-05-03T10:00:00+garbage03",
            "2026-05-03T10:00:00+03 garbage",
            "2026-05-03T10:00:00+0300 +3",
            "2026-05-03T10:00:00+0300 +1 day",
            "2026-05-03T10:00:00+0300 +10 days",
            "2026-05-03T10:00:00+0300 CEST next week",
            "2026-05-03T10:00:00+0300 -garbage",
            "2026-05-03T10:00:00+0300  UTC",
            "0044-03-15T10:00:00+0300 BC",
            "2026-05-03T10:00:00+0300 UTC m=+0.000012",
            "2026-05-03T10:00:00+0300 Z",
            // A zone's name with no offset is its clock's time, not UTC's.
            "2026-05-03T10:00:00 UTC",
            "2026-05-03T10:00:00[Europe/Istanbul]",
            "2026-05-03[u-ca=gregory]",
            // Its brackets hold it.
            "2026-05-03T10:00:00+03:00[]",
            "2026-05-03T10:00:00+03:00]",
            "2026-05-03T10:00:00+03:00[Europe/Istanbul",
            "2026-05-03T10:00:00+03:00[Europe/Istanbul]junk",
            "2026-05-03T10:00:00+03:00[Europe [Istanbul]",
            "2026-05-03T10:00:00+03:00[Europe/Istanbul]Z",
            "2026-05-03T10:00:00+99:00[Europe/Istanbul]",
            "2026-05-03T10:00:00-0300junk",
            "2026-05-03T10:00:00-2026-05",
            "2026-05-03T10:00:00+0:300",
            "2026-05-03T10:00:00+3:00",
            "2026-05-03T10:00:00+",
            "2026-05-03T10:00:00++03",
            "2026-05-03T10:00:00+03+03",
            // No sign, and no space, inside the clock's parts.
            "2026-05-03T-1:00:00Z",
            "2026-05-03T10:-5:00Z",
            "2026-05-03T10:00:-5Z",
            "2026-05-03T10:00:00.-5Z",
            "2026-05-03T10:00:00.5-5Z",
            "2026-05-03T+1:00:00Z",
            "2026-05-03T10: 5:00Z",
            "2026-05-03T010:00:00Z",
            "2026-05-03T10:00:00.Z",
            "2026-05-03T10:00:00.123abc",
            "2026-05-03T10:00:00.1234x67Z",
            // A year of four digits, a month and a day of one or two.
            "28-02-26",
            "03-04-26",
            "226-05-03",
            "2026-005-03",
            "2026-02-4294967297",
            "2026-05-+3",
            "++012026-05-03",
            "-000001-05-03",
            "9999999999-01-01",
            // Past every `i64` of milliseconds.
            "300000000-1-1",
        ] {
            let e = parse(s).expect_err(s).to_string();
            assert!(
                e.starts_with(&format!("type error: invalid timestamp: `{s}`, ")),
                "{e}"
            );
        }
        for (s, same) in [
            ("2026-05-03T10:00:00+23:59", "2026-05-02T10:01:00Z"),
            ("2026-05-03T10:00:00-0300", "2026-05-03T13:00:00Z"),
            ("2026-05-03T10:00:00 +03", "2026-05-03T07:00:00Z"),
            ("2026-05-03+03:00", "2026-05-02T21:00:00Z"),
            ("2026-05-03Z", "2026-05-03T00:00:00Z"),
            ("2026-5-3 1:2:3", "2026-05-03T01:02:03Z"),
            ("2026-05-03T10:00", "2026-05-03T10:00:00Z"),
            ("2026-05-03T10", "2026-05-03T10:00:00Z"),
            ("2026-05-03t10:00:00z", "2026-05-03T10:00:00Z"),
            ("2026-05-03T10:00:00.9999999", "2026-05-03T10:00:00.999Z"),
            ("2026-05-03T23:59:60Z", "2026-05-04T00:00:00Z"),
            ("0001-01-01", "0001-01-01T00:00:00Z"),
            ("12026-05-03", "12026-05-03T00:00:00Z"),
            ("+275760-09-13T00:00:00.000Z", "275760-09-13T00:00:00Z"),
        ] {
            assert_eq!(format_iso(parse(s).expect(s)), same, "{s}");
        }
    }

    /// A refusal shows the form by a time of it, one this reads:
    /// ``invalid timestamp: `yesterday` `` alone left whoever met it to guess
    /// what is taken.
    #[test]
    fn a_refusal_shows_a_time_that_is_read() {
        let e = parse("yesterday").unwrap_err().to_string();
        let shown = "2026-12-25T07:00:00Z";
        assert_eq!(
            e,
            format!("type error: invalid timestamp: `yesterday`, not like `{shown}`")
        );
        assert_eq!(format_iso(parse(shown).unwrap()), shown);
        // To a comparison, which drops it, no word of it is written.
        let dropped = parse_told("yesterday", false).unwrap_err();
        assert!(matches!(dropped, Error::Type(m) if m.capacity() == 0));
    }

    /// What names the zone after the offset takes nothing from the time, and
    /// is how these print one unless told otherwise: read right before the
    /// others were refused, a file of Go's stopped an import at its first row,
    /// and `at < '2026-05-03 10:00:00 +0000 UTC'` was below every time.
    #[test]
    fn a_zones_name_after_its_offset_leaves_the_time_as_it_is() {
        for s in [
            // Go's `time.Time.String()`, a zone of no abbreviation its offset
            // again, and one `time.Parse` made.
            "2026-05-03 10:00:00 +0000 UTC",
            "2026-05-03 10:00:00.000456789 +0000 UTC",
            "2026-05-03 13:00:00 +0300 MSK",
            "2026-05-03 13:00:00 +0300 +03",
            "2026-05-03 13:00:00 +0300 +0300",
            "2026-05-03 07:30:00 -0230 NDT",
            "2026-05-03 15:45:00 +0545 +0545",
            "2026-05-03 20:00:00 +1000 ChST",
            // Java's `ZonedDateTime` and JavaScript's `Temporal`, with a
            // calendar and marked critical (RFC 9557).
            "2026-05-03T13:00+03:00[Europe/Istanbul]",
            "2026-05-03T10:00Z[UTC]",
            "2026-05-03T13:00:00+03:00[Europe/Istanbul]",
            "2026-05-03T13:00:00+03:00[!Europe/Istanbul][u-ca=gregory]",
            "2026-05-03T06:00:00-04:00[America/Port-au-Prince]",
            "2026-05-03T07:00:00-03:00[Etc/GMT+3]",
            "2026-05-03T13:00:00+03:00[+03:00]",
            // Elixir's `DateTime.to_string`.
            "2026-05-03 06:00:00-04:00 AMT America/Manaus",
            "2026-05-03 13:00:00+03:00 +03 Europe/Istanbul",
        ] {
            let ms = parse(s).expect(s);
            assert_eq!(format_iso(ms), "2026-05-03T10:00:00Z", "{s}");
        }
    }

    #[test]
    fn negative_epoch_formats_correctly() {
        // 1969-12-31T23:59:59.999Z -> -1 ms
        assert_eq!(parse("1969-12-31T23:59:59.999Z").unwrap(), -1);
        assert_eq!(format_iso(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(format_pg(0), "1970-01-01 00:00:00+00");
    }

    /// With no simulation's clock -- any build without the cfg, or a thread
    /// handed none -- `instant` is the system's, and moves forward.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn instant_moves_forward() {
        use std::time::{Duration, Instant};
        let a = instant();
        let bound = Instant::now() + Duration::from_secs(10);
        loop {
            let b = instant();
            assert!(b >= a);
            if b > a {
                break;
            }
            assert!(Instant::now() < bound, "instant() stood still for 10 s");
            std::hint::spin_loop();
        }
    }

    /// `now_ms` and `instant` read the clocks the scheduler handed this
    /// thread, node after node, each standing until it is set again; a
    /// thread handed none, and this one once they are cleared, read the
    /// system's.
    #[cfg(fennec_sim)]
    #[test]
    fn a_simulation_reads_the_clocks_it_set() {
        use std::time::Duration;
        /// The clocks given back however the test ends: a thread may run
        /// another test after this one.
        struct Cleared;
        impl Drop for Cleared {
            fn drop(&mut self) {
                sim::clear();
            }
        }
        let _cleared = Cleared;
        let system = |ms: i64| ms > parse("2026-01-01").unwrap();
        let hour = 3_600_000;

        sim::set(1_000_000_000_000, hour);
        assert_eq!(now_ms().unwrap(), 1_000_000_000_000);
        let a = instant();
        assert_eq!(instant(), a);
        // Another node, its clocks behind the first's.
        sim::set(-86_400_000, hour - 3_750);
        assert_eq!(now_ms().unwrap(), -86_400_000);
        assert_eq!(a - instant(), Duration::from_millis(3_750));
        sim::set(1_000_000_000_250, hour + 250);
        assert_eq!(now_ms().unwrap(), 1_000_000_000_250);
        assert_eq!(instant() - a, Duration::from_millis(250));

        let elsewhere = std::thread::spawn(|| now_ms().unwrap()).join().unwrap();
        assert!(system(elsewhere), "{elsewhere}");
        sim::clear();
        assert!(system(now_ms().unwrap()));
        // The run's start plus an hour is no system's instant yet.
        assert!(instant() < a);
    }

    /// A blocking wait a simulation reaches panics, naming the wait.
    #[cfg(fennec_sim)]
    #[test]
    #[should_panic(expected = "Feed::wait_sent")]
    fn a_blocking_wait_panics_in_a_simulation() {
        sim::never_blocks("Feed::wait_sent");
    }
}
