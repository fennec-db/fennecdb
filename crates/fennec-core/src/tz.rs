//! Time zones, for `bucket(at, 1d, 'Europe/Berlin')`: a fixed offset
//! written out (`'+03:00'`), or one of IANA's zones by its name, read from
//! a table of their rules since 2000 (`tz/zones.bin`, written by
//! `tools/tz/gen.py` out of the system's compiled tzdata).
//!
//! A zone is the offset it had at the start of 1999, the transitions since
//! that its current rule does not make, and that rule -- the POSIX TZ
//! string a TZif file ends with -- from the year it took over: 2026c's
//! 597 names are 196 tables, 30.6 KB, 10.1 KB gzip, 8.5 KB brotli. Native
//! builds carry it; the browser module is handed it as it is handed the
//! collation data (`add_chunk`), since a page that buckets by a zone is
//! rare and the table would have been 8.5 KB brotli of every page: a
//! statement naming a zone it has not got is refused with a note
//! (`take_missing`), and runs again once fetched.
//!
//! A zone with daylight saving makes a day of 23 or 25 hours, and so a
//! bucket in local time is defined by the zone's clock, not by a length:
//!
//! - a day, a week, a month or a year starts at the first instant whose
//!   clock reads its first moment or later -- local midnight, or where a
//!   clock skips midnight the instant it jumps past it;
//! - a shorter interval starts at the last instant, at or before the time,
//!   at which the clock read the interval's start or jumped past it: the
//!   hour a clock shows twice is two buckets, and one it skips is none.
//!
//! Each is a walk over the zone's pieces -- stretches of one offset --
//! near the time, a handful at most.

// Built whatever the features, so that a binding asks one name whether
// the module was handed the table; without `analytics` no `bucket` reads
// a zone, and the rest is code the compiler drops.
#![cfg_attr(not(feature = "analytics"), allow(dead_code))]
// The table is a reader's, the browser module's handed by the page
// (`add_chunk`), and the zone's clock is worked out from what it read:
// every sum is held to what the table was held to, or to a time's year.
#![deny(clippy::arithmetic_side_effects)]

use crate::error::{Error, Result};
use crate::query::Interval;
use crate::time::{civil_from_days, days_from_civil};
use crate::value::Value;

const DAY: i64 = 86_400_000;

/// What `bucket` reads local time by.
#[derive(Debug, Clone)]
pub enum Zone {
    /// A fixed offset east of UTC, in milliseconds.
    Fixed(i64),
    Rules(Rules),
}

/// A zone of the table: its transitions since the start of 1999, and the
/// rule after them.
#[derive(Debug, Clone)]
pub struct Rules {
    /// The first instant answered for: a time before it is refused rather
    /// than answered in rules the table does not hold.
    from: i64,
    /// The offset before the first transition.
    init: i64,
    /// Each transition's instant and the offset from it, ascending.
    trans: Vec<(i64, i64)>,
    rule: Option<Rule>,
    /// Where the rule takes over from the transitions.
    rule_from: i64,
    /// The piece a time was last asked of: rows bucketed in time order
    /// ask one piece for months of them. Worked out for each, a rule's
    /// three years of changes a time, a week's hourly counts by Berlin's
    /// clock off a million rows' index took 252 ms against 22 in UTC.
    last: std::cell::Cell<Piece>,
}

/// A POSIX TZ string's rule: standard and daylight offsets, and when
/// daylight time starts (in standard time) and ends (in daylight time).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rule {
    std: i64,
    dst: i64,
    start: When,
    end: When,
}

/// `Mm.w.d/t`: the `w`th (5 the last) weekday `d` (0 Sunday) of month `m`,
/// at `t` past its midnight -- milliseconds, which may pass the day.
#[derive(Debug, Clone, Copy, PartialEq)]
struct When {
    month: u32,
    week: u32,
    wday: i64,
    at: i64,
}

impl When {
    /// The instant it names in `year`, read in a clock `off` east of UTC,
    /// or [`PAST`] where it is past an end of an `i64` of milliseconds, the
    /// end `year` is near. `year` is a time's, ±292 million at most, or one
    /// either side of it; a month, a week and a weekday a byte each, `at`
    /// under 25 days either side and `off` under 23 (`Table::rule`,
    /// `offset`).
    fn instant(self, year: i64, off: i64) -> i64 {
        let first = days_from_civil(year, self.month, 1);
        // 1970-01-01 was a Thursday. `first` is under 2^37 days either side.
        #[allow(clippy::arithmetic_side_effects)]
        let wday = (first + 4).rem_euclid(7);
        // Bytes and a weekday.
        #[allow(clippy::arithmetic_side_effects)]
        let mut day = (self.wday - wday).rem_euclid(7) + 7 * (self.week as i64 - 1);
        // A time's year, and a month of a byte.
        #[allow(clippy::arithmetic_side_effects)]
        let (ny, nm) = match self.month {
            12 => (year + 1, 1),
            m => (year, m + 1),
        };
        // Days under 2^37 either side.
        #[allow(clippy::arithmetic_side_effects)]
        let len = days_from_civil(ny, nm, 1) - first;
        while day >= len {
            // A month is 28 days or more, whatever its byte: `day` stays
            // above 20.
            #[allow(clippy::arithmetic_side_effects)]
            {
                day -= 7;
            }
        }
        // `at` less `off`: under 48 days.
        #[allow(clippy::arithmetic_side_effects)]
        let rest = self.at - off;
        // Past an `i64` for the changes of a year at an end of time, a
        // time's year or the one after it: the last change of 292 278 994
        // is after `i64::MAX`. Within `YEARS` of year 0 every instant is
        // one, worked out as main did; past them `far` works it out. The
        // test is of the year, and `far` adds the day to the month's first
        // itself: a test of the days, or their sum handed to `far`, kept a
        // third count through the loop above, an instruction a turn.
        match (-YEARS..YEARS).contains(&year) {
            // Days within `NEAR` (below), and 48 days at most.
            #[allow(clippy::arithmetic_side_effects)]
            true => (first + day) * DAY + rest,
            false => far(first, day, rest),
        }
    }
}

/// The years either side of year 0 within which a rule's every change is
/// an `i64` of milliseconds: its days -- its month's first, 21 years on at
/// most for a month byte of 255, and a month's days more -- within `NEAR`.
/// A power of two, the test of a year is an add and a compare to one
/// constant: 292 million, it was two constants built in four
/// instructions on aarch64.
const YEARS: i64 = 1 << 28;

/// The days of 1970 either side within which every instant a rule names
/// is an `i64` of milliseconds, its `at` less its offset under 48 days.
const NEAR: i64 = i64::MAX / DAY - 48;

// `NEAR` days and 48 more are within an `i64` of milliseconds, and a
// year's days within `YEARS` are within `NEAR`: 365.25 days a year at
// most, from 1970 or to it, its month byte's 22 years and a month on.
const _: () = {
    assert!((NEAR as i128 + 48) * (DAY as i128) <= i64::MAX as i128);
    assert!((YEARS as i128 + 1970 + 22) * 36_525 / 100 + 40 <= NEAR as i128);
};

/// Day `day` of a month whose first is `first`, and `rest` milliseconds, as
/// an instant, or [`PAST`] past an end of an `i64`. Worked out in an
/// `i128` -- days under 2^38 times 86 400 000 -- it is `PAST` exactly
/// where it is past an end; checked a step at a time, the day's product was
/// past it for a change `rest` brought back inside. Main's test build
/// panicked at the sum; its release build wrapped a change past one end to
/// near the other, where it read as past every time too, by the wrap's
/// luck. Only the years past `YEARS` come here: worked out so for every
/// year, the product and the `i128`'s test after the loop, where main
/// folded the product into it, made Berlin's offset at a time in no order,
/// a piece worked out for nearly each, 5% dearer (229.5 ns against 217.7,
/// aarch64); with the year's test, 0.4% (218.0 against 217.1), within the
/// 1% a build's layout alone moves that benchmark.
#[cold]
#[inline(never)]
fn far(first: i64, day: i64, rest: i64) -> i64 {
    // Days under 2^37 and a month's, times 2^27, and 2^32.
    #[allow(clippy::arithmetic_side_effects)]
    let ms = (first as i128 + day as i128) * DAY as i128 + rest as i128;
    i64::try_from(ms).unwrap_or(PAST)
}

/// A rule's change past an end of time: `i64::MIN`, the mark of no change
/// `Rules::rule_changes` keeps, which no change is -- each is a whole
/// second, and `i64::MIN` is 192 milliseconds past one. Neither a last
/// change nor a next one, it needs no test of its own there, and
/// `Rule::offset_at` reads it as the change past either end is read: the
/// year's other change decides alone. As an `Option`, it took a test and a
/// branch where each change is read: `Rules::rule_changes` 23
/// instructions longer on x86_64 and aarch64, `Zone::piece` 15 and 14.
const PAST: i64 = i64::MIN;

impl Rule {
    /// This year's two changes, in UTC: daylight time's start and end,
    /// [`PAST`] past an end of time.
    fn changes(&self, year: i64) -> (i64, i64) {
        (
            self.start.instant(year, self.std),
            self.end.instant(year, self.dst),
        )
    }

    fn offset_at(&self, t: i64) -> i64 {
        let (on, off) = self.changes(civil_from_days(t.div_euclid(DAY)).0);
        // A change past an end of time is after every time, or before
        // every one at the other end, and either way the other change
        // decides alone: daylight time from it on, or until it. `PAST`, the
        // least `i64`, reads so in both arms: an end at it leaves `on <= t`,
        // a start at it `t < off`. A year whose changes are both past an
        // end, which no zone of the table has, reads as daylight time.
        let daylight = match on < off {
            true => on <= t && t < off,
            false => !(off <= t && t < on),
        };
        if daylight {
            self.dst
        } else {
            self.std
        }
    }
}

/// A stretch of time of one offset: from `start` to `end`, exclusive.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Piece {
    start: i64,
    end: i64,
    off: i64,
}

impl Zone {
    /// The offset east of UTC at `t`, in milliseconds.
    pub fn offset_at(&self, t: i64) -> i64 {
        match self {
            Zone::Fixed(o) => *o,
            Zone::Rules(_) => self.piece(t).off,
        }
    }

    /// The piece `t` is in.
    fn piece(&self, t: i64) -> Piece {
        match self {
            Zone::Fixed(o) => Piece {
                start: i64::MIN,
                end: i64::MAX,
                off: *o,
            },
            Zone::Rules(r) => {
                let held = r.last.get();
                if held.start <= t && t < held.end {
                    return held;
                }
                let p = Piece {
                    start: r.last_change(t),
                    end: r.next_change(t),
                    off: r.offset_at(t),
                };
                r.last.set(p);
                p
            }
        }
    }

    /// The start of the bucket of `interval` `t` falls in, by this zone's
    /// clock (the module's doc says how).
    pub fn bucket(&self, interval: Interval, t: i64) -> Result<i64> {
        if let Zone::Rules(r) = self {
            if t < r.from {
                return Err(Error::Query(format!(
                    "`bucket` knows a zone's rules from {} on: give an offset, such as '+03:00', \
                     for a time before",
                    crate::time::format_iso(r.from)
                )));
            }
        }
        let w = interval.start(t.saturating_add(self.offset_at(t)));
        Ok(match interval.whole_days() {
            true => self.first_at_or_after(w),
            false => self.last_arrival(w, t),
        })
    }

    /// The stretch of one offset `t` is in, for a schedule's slots
    /// (`engine/due.rs`): where it starts, where the next begins
    /// (`i64::MIN` and `i64::MAX` past the table's changes) and the offset.
    #[cfg(feature = "statements")]
    pub(crate) fn stretch(&self, t: i64) -> (i64, i64, i64) {
        let p = self.piece(t);
        (p.start, p.end, p.off)
    }

    /// The first instant whose clock reads `w` or later: where a slot
    /// named by the clock's time runs.
    #[cfg(feature = "statements")]
    pub(crate) fn first_reading(&self, w: i64) -> i64 {
        self.first_at_or_after(w)
    }

    /// The first instant whose clock reads `w` or later. Every offset is
    /// within a day of UTC, so the pieces from a day before `w` hold it:
    /// in the first of them that reaches `w`, where it does or where the
    /// piece starts.
    fn first_at_or_after(&self, w: i64) -> i64 {
        let mut p = self.piece(w.saturating_sub(DAY + DAY / 12));
        // A handful of pieces at most; bounded, should a table be bad.
        for _ in 0..16 {
            let at = p.start.max(w.saturating_sub(p.off));
            if at < p.end {
                return at;
            }
            p = self.piece(p.end);
        }
        w
    }

    /// The last instant at or before `t` at which the clock read `w`, or
    /// jumped past it. Going back a piece at a time from `t`'s: in a piece
    /// the clock reads `w` once, at `w - off`; where a piece's clock starts
    /// past `w`, the one before it either stayed below `w` -- the clock
    /// jumped past it where this one starts -- or read it.
    fn last_arrival(&self, w: i64, t: i64) -> i64 {
        let mut p = self.piece(t);
        for _ in 0..16 {
            let at = w.saturating_sub(p.off);
            if at >= p.start {
                return at;
            }
            // `p.start` past `at`, so above `i64::MIN`.
            #[allow(clippy::arithmetic_side_effects)]
            let q = self.piece(p.start - 1);
            // As above; the body only answers.
            #[allow(clippy::arithmetic_side_effects)]
            if (p.start - 1).saturating_add(q.off) < w {
                return p.start;
            }
            p = q;
        }
        w
    }
}

impl Rules {
    fn offset_at(&self, t: i64) -> i64 {
        let i = self.trans.partition_point(|&(u, _)| u <= t);
        match (&self.rule, i == self.trans.len() && t >= self.rule_from) {
            (Some(r), true) => r.offset_at(t),
            _ if i == 0 => self.init,
            // `i` is not 0, the arm before took it.
            #[allow(clippy::arithmetic_side_effects)]
            _ => self.trans[i - 1].1,
        }
    }

    /// The rule's changes near `t`: the years around it, those it answers.
    fn rule_changes(&self, t: i64) -> [i64; 6] {
        let mut out = [i64::MIN; 6];
        if let Some(r) = &self.rule {
            let y = civil_from_days(t.div_euclid(DAY)).0;
            // The rule's own from where it takes over -- its first change
            // is one -- and after the last transition kept.
            let last = self.trans.last().map_or(i64::MIN, |l| l.0);
            // A change past an end of time is `PAST`, this mark of none.
            let ours = |c: i64| match c >= self.rule_from && c > last {
                true => c,
                false => i64::MIN,
            };
            // A time's year: ±292 million at most.
            #[allow(clippy::arithmetic_side_effects)]
            let years = [y - 1, y, y + 1];
            for (k, year) in years.into_iter().enumerate() {
                let (a, b) = r.changes(year);
                // `k` under 3: the six slots of `out`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    (out[2 * k], out[2 * k + 1]) = (ours(a), ours(b));
                }
            }
        }
        out
    }

    /// The last change at or before `t`, `i64::MIN` where there is none.
    fn last_change(&self, t: i64) -> i64 {
        let i = self.trans.partition_point(|&(u, _)| u <= t);
        // `i` is not 0 in the `else`.
        #[allow(clippy::arithmetic_side_effects)]
        let mut last = if i == 0 {
            i64::MIN
        } else {
            self.trans[i - 1].0
        };
        if i == self.trans.len() {
            for c in self.rule_changes(t) {
                if c <= t && c > last {
                    last = c;
                }
            }
        }
        last
    }

    /// The first change after `t`, `i64::MAX` where there is none.
    fn next_change(&self, t: i64) -> i64 {
        let i = self.trans.partition_point(|&(u, _)| u <= t);
        if let Some(&(u, _)) = self.trans.get(i) {
            return u;
        }
        // Before the rule takes over its first change is the next, however
        // many years off: Egypt kept no daylight time from 2015 to 2022.
        if self.rule.is_some() && t < self.rule_from {
            return self.rule_from;
        }
        let mut next = i64::MAX;
        for c in self.rule_changes(t) {
            if c > t && c < next {
                next = c;
            }
        }
        next
    }
}

/// The zone `v` names: an offset -- `'+03:00'`, `'-0530'`, `'+03'`, `'Z'`,
/// `'UTC'` -- or an IANA name the table holds, any case.
pub fn zone_of(v: &Value) -> Result<Zone> {
    let Value::Text(name) = v else {
        return Err(refused(v.type_name()));
    };
    if let Some(off) = fixed(name) {
        return Ok(Zone::Fixed(off));
    }
    match table() {
        Some(t) => t.find(name).ok_or_else(|| refused(&format!("`{name}`"))),
        None => {
            MISSING.store(true, std::sync::atomic::Ordering::Relaxed);
            Err(Error::NotFound(
                "the time zone data zones: hand it to the module (`collation`) and run the \
                 statement again"
                    .into(),
            ))
        }
    }
}

/// The zone `name` names as a schedule's tree holds it
/// (`named::Schedule`), its meaning and never its spelling: `None` for UTC
/// however written -- `'UTC'`, `'utc'`, `'Z'`, `'+00:00'`, `'-00'` -- the
/// clock a schedule with no zone reads; another fixed offset as `+hh:mm`;
/// and a zone of the table by the table's spelling of its name,
/// `'europe/berlin'` as `Europe/Berlin`. A link is a name of its own:
/// which name one leads to moves with tzdata (`Europe/Kiev` became
/// `Europe/Kyiv`'s in 2022b), and what a definition's digest covers must not
/// move with a binary's table. Refused as [`zone_of`] refuses it.
#[cold]
pub fn spelled(name: &str) -> Result<Option<String>> {
    Ok(match zone_of(&Value::Text(name.into()))? {
        Zone::Fixed(0) => None,
        Zone::Fixed(off) => {
            let m = off.unsigned_abs() / 60_000;
            let sign = if off < 0 { '-' } else { '+' };
            Some(format!("{sign}{:02}:{:02}", m / 60, m % 60))
        }
        // `zone_of` found it in the table, so the table holds its name.
        Zone::Rules(_) => Some(match table().and_then(|t| t.entry(name)) {
            Some((n, _)) => String::from_utf8_lossy(n).into_owned(),
            None => name.to_owned(),
        }),
    })
}

thread_local! {
    /// The zone a call named last, by its name: `bucket(at, 1d, $3)` in a
    /// `where` names it once a row, and a lookup reads the names and an
    /// entry, some microseconds.
    static LAST: std::cell::RefCell<Option<(String, std::rc::Rc<Zone>)>> =
        const { std::cell::RefCell::new(None) };
}

/// [`zone_of`] for a call made a row: the zone the last call named kept.
pub fn cached(v: &Value) -> Result<std::rc::Rc<Zone>> {
    if let Value::Text(name) = v {
        let hit = LAST.with(|l| {
            (l.borrow().as_ref())
                .filter(|(n, _)| n == name)
                .map(|(_, z)| z.clone())
        });
        if let Some(z) = hit {
            return Ok(z);
        }
    }
    let z = std::rc::Rc::new(zone_of(v)?);
    if let Value::Text(name) = v {
        LAST.with(|l| *l.borrow_mut() = Some((name.clone(), z.clone())));
    }
    Ok(z)
}

#[cold]
fn refused(what: &str) -> Error {
    Error::Query(format!(
        "`bucket`'s zone is an IANA name, such as 'Europe/Istanbul', or an offset, such as \
         '+03:00'; found {what}"
    ))
}

/// `+03:00`, `-0530`, `+03`, `Z` or `UTC`: an offset in milliseconds.
fn fixed(s: &str) -> Option<i64> {
    if s == "Z" || s.eq_ignore_ascii_case("utc") {
        return Some(0);
    }
    let sign = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let rest = s.get(1..)?;
    let (h, m) = match rest.len() {
        2 => (rest, "00"),
        4 => (rest.get(..2)?, rest.get(2..)?),
        5 if rest.as_bytes()[2] == b':' => (rest.get(..2)?, rest.get(3..)?),
        _ => return None,
    };
    let two = |d: &str| -> Option<i64> {
        let b = d.as_bytes();
        match (b.first()?, b.get(1)?) {
            // Two digits, under the arm's pattern: at most 99.
            #[allow(clippy::arithmetic_side_effects)]
            (x @ b'0'..=b'9', y @ b'0'..=b'9') => Some(((x - b'0') * 10 + (y - b'0')) as i64),
            _ => None,
        }
    };
    let (h, m) = (two(h)?, two(m)?);
    if h > 18 || m > 59 {
        return None;
    }
    // 18 hours and 59 minutes at most, under the test.
    #[allow(clippy::arithmetic_side_effects)]
    let off = sign * (h * 3_600_000 + m * 60_000);
    Some(off)
}

// --------------------------------------------------------------- the table

/// "FNTZ", read little-endian.
const MAGIC: u32 = 0x5A54_4E46;

/// The table's bytes as the build has them.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
fn bytes() -> Option<&'static [u8]> {
    Some(include_bytes!("tz/zones.bin"))
}

#[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
static HANDED: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
#[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
fn bytes() -> Option<&'static [u8]> {
    HANDED.get().map(|b| b.as_slice())
}

static MISSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the build may lack the table: the browser module, handed it,
/// where a `bucket` reads a zone at all.
pub const PARTIAL: bool =
    cfg!(all(target_arch = "wasm32", feature = "analytics")) && !cfg!(feature = "statements");

/// Whether a statement since the last call named a zone the build had no
/// table for; clears the note.
pub fn take_missing() -> bool {
    MISSING.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Whether the build has the table.
pub fn loaded() -> bool {
    bytes().is_some()
}

/// Hands the browser module the table, the bytes of `zones.bin`: false
/// for bytes that are not one, another version's among them.
pub fn add_chunk(b: &[u8]) -> bool {
    let table = PARTIAL && Table::parse(b).is_some();
    #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
    {
        if table {
            let _ = HANDED.set(b.to_vec());
        }
    }
    table
}

/// The fuzzer's way in (`fennec-fuzz`'s `tz` target): `table` read as
/// [`add_chunk`] reads the bytes a page hands the browser module, the zone
/// named `name` found in it as [`zone_of`] finds one, and asked at each of
/// `times`, and at both ends of an `i64`, what `bucket` and a schedule ask
/// of a zone: its offset, the stretch of one offset around the time --
/// where it last changed and where it next changes -- the first instant
/// whose clock reads the time, and the start of a quarter hour's, an
/// hour's, a day's, a week's, a month's and a year's bucket. `None` where
/// the table holds no zone of that name; what each answers otherwise.
///
/// Built for the fuzzer alone (the `fuzz` feature): beside them it is a
/// second caller of what `zone_of` and `bucket` inline, each their one
/// caller -- `Table::find`, `Zone::first_at_or_after` -- and the compiler
/// made each a call of its own, natively and in the browser module (168
/// bytes); pinned inline, the helpers they inline moved out in turn.
#[cfg(feature = "fuzz")]
#[doc(hidden)]
pub fn asked(table: &[u8], name: &str, times: &[i64]) -> Option<Vec<i64>> {
    const MINUTE: i64 = 60_000;
    let zone = Table::parse(table)?.find(name)?;
    let intervals = [
        Interval::Ms(15 * MINUTE, 0),
        Interval::Ms(60 * MINUTE, 0),
        Interval::Ms(DAY, 0),
        // 1970-01-05 was a Monday, a week's start (`Interval::of`).
        Interval::Ms(7 * DAY, 4 * DAY),
        Interval::Months(1),
        Interval::Months(12),
    ];
    let mut out = Vec::new();
    for &t in times.iter().chain(&[i64::MIN, i64::MAX]) {
        let p = zone.piece(t);
        out.extend([zone.offset_at(t), p.start, p.end, p.off]);
        out.push(zone.first_at_or_after(t));
        for iv in intervals {
            out.push(zone.bucket(iv, t).unwrap_or(i64::MIN));
        }
    }
    Some(out)
}

static TABLE: std::sync::OnceLock<Option<Table<'static>>> = std::sync::OnceLock::new();

fn table() -> Option<&'static Table<'static>> {
    // Read once there are bytes: a statement asked before the module was
    // handed them keeps nothing that would outlast their coming.
    let b = bytes()?;
    TABLE.get_or_init(|| Table::parse(b)).as_ref()
}

/// The table's header: where each part of it starts. Offsets and rules are
/// records of a fixed size, each zone's entry found through an index, so a
/// lookup reads where the bytes lie and nothing is parsed into lists first.
struct Table<'a> {
    bytes: &'a [u8],
    from: i64,
    kept: i64,
    names: usize,
    offsets: usize,
    rules: usize,
    index: usize,
}

/// The `len` bytes at `at`, `None` past the end.
fn at(b: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    b.get(at..at.checked_add(len)?)
}

/// `b`, of 8 bytes at most, as a little-endian number.
fn le(b: &[u8]) -> i64 {
    let mut v = 0i64;
    for (i, x) in b.iter().enumerate() {
        // A byte's place among 8 at most.
        #[allow(clippy::arithmetic_side_effects)]
        {
            v |= (*x as i64) << (8 * i);
        }
    }
    v
}

/// A LEB128 number at `*p`, moving it past: from 0 to under 2^63.
fn varint(b: &[u8], p: &mut usize) -> Option<i64> {
    let mut v = 0i64;
    for shift in (0..63).step_by(7) {
        let x = *b.get(*p)?;
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *p += 1;
        }
        v |= ((x & 0x7F) as i64) << shift;
        if x & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

impl<'a> Table<'a> {
    fn parse(b: &'a [u8]) -> Option<Table<'a>> {
        if le(at(b, 0, 4)?) != MAGIC as i64 {
            return None;
        }
        // The header's places are counts of a byte each, laid end to end:
        // `h` under 261, `offsets` under 282, `rules` under 793 and
        // `index` under 4 875.
        #[allow(clippy::arithmetic_side_effects)]
        let h = 5 + *b.get(4)? as usize;
        #[allow(clippy::arithmetic_side_effects)]
        let offsets = h + 21;
        #[allow(clippy::arithmetic_side_effects)]
        let rules = offsets + 2 * *b.get(h + 20)? as usize + 1;
        #[allow(clippy::arithmetic_side_effects)]
        let index = rules + 16 * *b.get(rules - 1)? as usize + 2;
        #[allow(clippy::arithmetic_side_effects)]
        let (kept, names) = (h + 8, h + 16);
        Some(Table {
            bytes: b,
            from: le(at(b, h, 8)?),
            kept: le(at(b, kept, 8)?),
            names: le(at(b, names, 4)?) as usize,
            offsets,
            rules,
            index,
        })
    }

    /// Offset `k`, in milliseconds.
    fn offset(&self, k: u8) -> Option<i64> {
        // `offsets` under 282 and `k` a byte.
        #[allow(clippy::arithmetic_side_effects)]
        let m = le(at(self.bytes, self.offsets + 2 * k as usize, 2)?) as i16;
        // An `i16` of minutes: under 23 days either side.
        #[allow(clippy::arithmetic_side_effects)]
        let ms = m as i64 * 60_000;
        Some(ms)
    }

    /// Rule `k`: its offsets, and when daylight time starts and ends.
    fn rule(&self, k: u8) -> Option<Rule> {
        // `rules` under 793 and `k` a byte.
        #[allow(clippy::arithmetic_side_effects)]
        let r = at(self.bytes, self.rules + 16 * k as usize, 16)?;
        // An `i32` of seconds: under 25 days either side.
        #[allow(clippy::arithmetic_side_effects)]
        let when = |w: &[u8]| When {
            month: w[0] as u32,
            week: w[1] as u32,
            wday: w[2] as i64,
            at: le(&w[3..7]) as i32 as i64 * 1000,
        };
        Some(Rule {
            std: self.offset(r[0])?,
            dst: self.offset(r[1])?,
            start: when(&r[2..9]),
            end: when(&r[9..16]),
        })
    }

    /// The zone named `name`, in any case.
    fn find(&self, name: &str) -> Option<Zone> {
        self.zone(self.entry(name)?.1)
    }

    /// The name `name` is in any case, as the table spells it, and its
    /// entry.
    fn entry(&self, name: &str) -> Option<(&'a [u8], usize)> {
        let b = self.bytes;
        // The count read first: `names` read off the header is any `u32`,
        // and on wasm32 two past `u32::MAX` wrapped where the count's read
        // then refused it.
        let count = le(at(b, self.names, 2)?);
        // Past the count `at` found.
        #[allow(clippy::arithmetic_side_effects)]
        let mut p = self.names + 2;
        for _ in 0..count {
            let len = *b.get(p)? as usize;
            // Past the length `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            let spelled = at(b, p + 1, len)?;
            if spelled.eq_ignore_ascii_case(name.as_bytes()) {
                // Past the name `at` found.
                #[allow(clippy::arithmetic_side_effects)]
                return Some((spelled, le(at(b, p + 1 + len, 2)?) as usize));
            }
            // Two past the name `at` found: at most the table's length and
            // 2.
            #[allow(clippy::arithmetic_side_effects)]
            {
                p += len + 3;
            }
        }
        None
    }

    /// The zone of entry `entry`, `None` where the table cannot hold it:
    /// its rule's start or a transition past an `i64` of milliseconds.
    fn zone(&self, entry: usize) -> Option<Zone> {
        let b = self.bytes;
        // `index` under 4 875 and `entry` two bytes.
        #[allow(clippy::arithmetic_side_effects)]
        let mut p = le(at(b, self.index + 4 * entry, 4)?) as usize;
        let init = self.offset(*b.get(p)?)?;
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        let kind = *b.get(p + 1)?;
        // The seconds a varint holds, 0 to 2^63, and `kept`, any `i64` the
        // header holds: checked, a zone past an `i64` is no zone, as one
        // whose bytes run past the table is. The seconds held to what a
        // thousandth of an `i64` holds rather than multiplied checked: in
        // the browser module a `checked_mul` was a 128-bit product, 38
        // bytes more.
        let since = |kept: i64, secs: i64| match secs {
            // At most `i64::MAX` once multiplied, under the guard.
            #[allow(clippy::arithmetic_side_effects)]
            s if s <= i64::MAX / 1000 => (s * 1000).checked_add(kept),
            _ => None,
        };
        let (rule, rule_from) = match kind {
            255 => (None, i64::MAX),
            // Past the two bytes `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            k => (
                Some(self.rule(k)?),
                since(self.kept, varint(b, &mut { p + 2 })?)?,
            ),
        };
        // Past the two bytes `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            p += 2;
        }
        if rule.is_some() {
            varint(b, &mut p)?;
        }
        let mut trans = Vec::new();
        let mut t = self.kept;
        for _ in 0..varint(b, &mut p)? {
            t = since(t, varint(b, &mut p)?)?;
            trans.push((t, self.offset(*b.get(p)?)?));
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                p += 1;
            }
        }
        Some(Zone::Rules(Rules {
            from: self.from,
            init,
            trans,
            rule,
            rule_from,
            last: std::cell::Cell::new(Piece {
                start: 0,
                end: 0,
                off: 0,
            }),
        }))
    }
}

impl Interval {
    /// Whether it counts whole days: a day, a week, a month, a year --
    /// which a zone's clock starts at its midnight.
    pub fn whole_days(self) -> bool {
        match self {
            Interval::Ms(n, _) => n % DAY == 0,
            Interval::Months(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn varint(b: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            b.push(v as u8 | 0x80);
            v >>= 7;
        }
        b.push(v as u8);
    }

    /// A table's numbers are under 2^63, nine bytes at most: `i64::MAX`
    /// reads, and a tenth byte -- `u64::MAX`'s 1 among them, or a 2, whose
    /// bits past the 64th `codec::get_uvarint` refuses -- is no number of
    /// the table's, refused as one running off the end is.
    #[test]
    fn a_table_s_number_is_nine_bytes_at_most() {
        let mut b = Vec::new();
        varint(&mut b, i64::MAX as u64);
        assert_eq!(b.len(), 9);
        let mut p = 0;
        assert_eq!(super::varint(&b, &mut p), Some(i64::MAX));
        assert_eq!(p, 9);
        for last in [1, 2] {
            let mut ten = vec![0xff; 9];
            ten.push(last);
            assert_eq!(super::varint(&ten, &mut 0), None, "{last}");
        }
        assert_eq!(super::varint(&b[..8], &mut 0), None);
    }

    /// A table of one zone, `X`, laid out as `tools/tz/gen.py` lays one
    /// out: its offsets +1h and +2h, EU's rule -- daylight time from the
    /// last Sunday of March at 02:00 to the last of October at 03:00 --
    /// from `rule_from` seconds past `kept` where it has one, and a
    /// transition to +1h `trans`' seconds after each one before.
    fn table(from: i64, kept: i64, rule_from: Option<u64>, trans: &[u64]) -> Vec<u8> {
        months(from, kept, rule_from, trans, [3, 10])
    }

    /// `table`'s, its rule's daylight time from the last Sunday of month
    /// `on` to the last of month `off`: `[10, 3]` is a southern rule.
    fn months(
        from: i64,
        kept: i64,
        rule_from: Option<u64>,
        trans: &[u64],
        [on, off]: [u8; 2],
    ) -> Vec<u8> {
        let mut b = b"FNTZ".to_vec();
        b.push(0);
        b.extend(from.to_le_bytes());
        b.extend(kept.to_le_bytes());
        let names_at = b.len();
        b.extend([0; 4]);
        b.push(2);
        b.extend(60i16.to_le_bytes());
        b.extend(120i16.to_le_bytes());
        b.push(1);
        b.extend([0, 1, on, 5, 0]);
        b.extend(7_200i32.to_le_bytes());
        b.extend([off, 5, 0]);
        b.extend(10_800i32.to_le_bytes());
        b.extend([1, 0]);
        let index_at = b.len();
        b.extend([0; 4]);
        let zone_at = b.len() as u32;
        b.push(0);
        match rule_from {
            Some(s) => {
                b.push(0);
                varint(&mut b, s);
            }
            None => b.push(255),
        }
        varint(&mut b, trans.len() as u64);
        for &d in trans {
            varint(&mut b, d);
            b.push(0);
        }
        let names = b.len() as u32;
        b.extend(1u16.to_le_bytes());
        b.extend([1, b'X']);
        b.extend(0u16.to_le_bytes());
        b[names_at..][..4].copy_from_slice(&names.to_le_bytes());
        b[index_at..][..4].copy_from_slice(&zone_at.to_le_bytes());
        b
    }

    fn x(bytes: &[u8]) -> Option<Zone> {
        Table::parse(bytes)?.find("x")
    }

    /// The table `table` lays out reads as the zone it says: +2h in July
    /// and +1h in January from 2000, by the rule.
    #[test]
    fn a_table_laid_out_by_hand_is_read() {
        let y2000 = 946_684_800_000;
        let z = x(&table(y2000, y2000, Some(0), &[])).unwrap();
        assert_eq!(z.offset_at(1_782_864_000_000), 2 * HOUR); // 2026-07-01
        assert_eq!(z.offset_at(1_767_225_600_000), HOUR); // 2026-01-01
    }

    /// A rule's start or a transition past an `i64` of milliseconds is no
    /// zone, as one whose bytes run past the table is: the browser module
    /// is handed the table by the page. Main's test build panicked at each
    /// sum (`attempt to multiply with overflow`, `to add`), and its release
    /// build wrapped it -- a rule 2^62 seconds on from 1970 read as from 1970, a
    /// transition two of 9e15 seconds on 14 million years before it -- and
    /// read the zone's times by it.
    #[test]
    fn a_zone_whose_times_pass_an_i64_is_no_zone() {
        assert!(x(&table(0, 0, Some(1 << 62), &[])).is_none());
        assert!(x(&table(0, i64::MAX - 500, Some(1), &[])).is_none());
        assert!(x(&table(0, 0, None, &[1 << 61])).is_none());
        let far = 9_000_000_000_000_000;
        assert!(x(&table(0, 0, None, &[far, far])).is_none());
        assert!(x(&table(0, 0, None, &[far])).is_some());
    }

    /// An instant is `PAST` exactly where an `i64` of milliseconds ends:
    /// the last day's 07:12:55.807 is `i64::MAX`, the first's 16:47:04.192
    /// `i64::MIN`, and a change of a day past an end that its milliseconds
    /// bring back is an instant. Checked a step at a time, the day's product
    /// first, the last two are `PAST`; wrapped, the second and the fourth
    /// are times at the other end.
    #[test]
    fn an_instant_is_past_an_end_exactly_where_an_i64_ends() {
        const LAST: i64 = i64::MAX / DAY;
        const FIRST: i64 = i64::MIN / DAY - 1;
        assert_eq!(far(LAST, 0, 25_975_000), i64::MAX - 807);
        assert_eq!(far(LAST, 0, 25_976_000), PAST);
        assert_eq!(far(FIRST, 0, 60_425_000), i64::MIN + 808);
        assert_eq!(far(FIRST, 0, 60_424_000), PAST);
        assert_eq!(far(LAST, 1, -DAY), LAST * DAY);
        assert_eq!(far(FIRST, -1, DAY + 60_425_000), i64::MIN + 808);
    }

    /// The zone of `X` and the fixed offset it keeps at `t` answer alike.
    fn alike(z: &Zone, t: i64, off: i64) {
        let fixed = Zone::Fixed(off);
        assert_eq!(z.offset_at(t), off, "at {t}");
        for iv in [Interval::Ms(HOUR, 0), Interval::Ms(24 * HOUR, 0)] {
            assert_eq!(z.bucket(iv, t).ok(), fixed.bucket(iv, t).ok(), "at {t}");
        }
    }

    /// A rule's changes past an end of time are after every time at the
    /// end and before every time at the other: the last change of
    /// 292 278 994 is after `i64::MAX`, and the first of -292 275 055
    /// before `i64::MIN`. Each is `PAST`, and the year's other change
    /// decides alone, a northern rule's and a southern one's, the start
    /// past an end and the end. Main's test build panicked at the
    /// instant's sum for every time a year from either end.
    #[test]
    fn a_rule_s_changes_past_an_end_of_time_are_past_every_time() {
        let day = 24 * HOUR;
        let z = x(&table(i64::MIN, i64::MIN, Some(0), &[])).unwrap();
        // 292 278 994-08-16, its October change past the end: summer.
        alike(&z, i64::MAX - day, 2 * HOUR);
        // 292 278 994-01-29: winter, its October change past the end.
        alike(&z, i64::MAX - 200 * day, HOUR);
        // -292 275 055-05-17, its March change before the start: summer.
        alike(&z, i64::MIN + day, 2 * HOUR);
        // -292 275 055-11-30: winter.
        alike(&z, i64::MIN + 198 * day, HOUR);
        // Daylight time from October to March: at the end its October
        // start is past it, at the start its March end before it.
        let z = x(&months(i64::MIN, i64::MIN, Some(0), &[], [10, 3])).unwrap();
        alike(&z, i64::MAX - day, HOUR);
        alike(&z, i64::MAX - 200 * day, 2 * HOUR);
        alike(&z, i64::MIN + day, HOUR);
        alike(&z, i64::MIN + 198 * day, 2 * HOUR);
    }

    /// The same, with the table's zones: Berlin's northern rule, Sydney's
    /// southern one, its October start past the end of time.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_zone_of_the_table_answers_at_the_end_of_time() {
        let day = 24 * HOUR;
        let zone = |name: &str| zone_of(&Value::Text(name.into())).unwrap();
        let (berlin, sydney) = (zone("Europe/Berlin"), zone("Australia/Sydney"));
        alike(&berlin, i64::MAX - day, 2 * HOUR);
        alike(&berlin, i64::MAX - 200 * day, HOUR);
        alike(&sydney, i64::MAX - day, 10 * HOUR);
        alike(&sydney, i64::MAX - 200 * day, 11 * HOUR);
    }
}
