//! How a reader finds a line's objects: the generations and where each
//! began, the newest image a restore may start from, the rollups and
//! segments after it -- each generation's read only up to where the next
//! began -- fetched into a scratch directory under their directory names,
//! each held to its range, and the directory code run on it
//! (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! Every number here came from a bucket's keys or bytes: its arithmetic is
//! checked.

#![deny(clippy::arithmetic_side_effects)]

use super::names::{self, Name};
use super::records::{End, Start};
use super::{damaged, Line, PLAIN_MOST, SINGLE_MOST};
use crate::archive::{self, Archive, Restored, Target};
use crate::seal::{self, Role};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read as _, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

/// How many objects a restore fetches at once.
pub const FETCHING: usize = 32;

/// The most bytes the checks of fetched segments and rollups hold at once
/// -- an object read whole, and its plain copy where the line is sealed --
/// one past it checked alone ([`Budget`]): the fetches go on to disk 32 at
/// a time, and the memory beside them is this, or one write's segment
/// twice, as the directory's restore after them holds it.
pub const CHECKING: u64 = 64 << 20;

/// The most a segment that holds one write alone may be: a write of 4 GiB.
const ONE_WRITE_MOST: u64 = sealed_most(SINGLE_MOST).saturating_mul(1 << 8);

/// The first bytes of a segment past [`PLAIN_MOST`] held to
/// [`one_write`] before the rest is read: its seal's head, the magic's
/// frame and the first frame of its write, whole.
const HEAD_READ: u64 = sealed_most(2 * seal::FRAME as u64);

/// The most `began` may be: a time's digits.
const BEGAN_MOST: u64 = 32;

/// What a generation's keys under `gen/` say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gen {
    pub claimed: bool,
    pub wanted: bool,
    pub start: Option<Start>,
    pub end: Option<End>,
}

/// The line's generations, as `gen/` lists them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub gens: BTreeMap<u64, Gen>,
}

impl View {
    /// `gen/` listed, each `.start` and `.end` read. A key there that names
    /// nothing of a line is refused by name: no writer puts one.
    pub fn read(line: &Line) -> io::Result<View> {
        let mut keys = Vec::new();
        let mut bad = None;
        line.objects
            .list(names::GENS, "", &mut |k, _| match Name::parse(k) {
                Some(n) => {
                    keys.push(n);
                    true
                }
                None => {
                    bad = Some(k.to_string());
                    false
                }
            })?;
        if let Some(k) = bad {
            return Err(damaged(&k, "names nothing of a line"));
        }
        let mut gens: BTreeMap<u64, Gen> = BTreeMap::new();
        for n in keys {
            let g = n.gen().unwrap_or(0);
            let e = gens.entry(g).or_default();
            match n {
                Name::Claim(_) => e.claimed = true,
                Name::Want(_) => e.wanted = true,
                Name::Start(_) => e.start = Some(record(line, n, g, Start::parse)?),
                Name::End(_) => e.end = Some(record(line, n, g, End::parse)?),
                _ => return Err(damaged(&n.key(), "is no record of a generation")),
            }
        }
        Ok(View { gens })
    }

    /// The newest generation listed.
    pub fn newest(&self) -> Option<u64> {
        self.gens.keys().next_back().copied()
    }

    /// The view as it was before generation `g`: its generations below it.
    pub fn below(&self, g: u64) -> View {
        // Inserted one at a time: a collect sorts first, a copy of the
        // sort of its own in a server that links the line.
        let mut gens = BTreeMap::new();
        for (k, v) in self.gens.range(..g) {
            gens.insert(*k, v.clone());
        }
        View { gens }
    }

    /// Where generation `g`'s writes are read: after its start up to the
    /// start of the next generation that began, unbounded where none did;
    /// `None` where `g` never began -- it took no write.
    pub fn range(&self, g: u64) -> Option<(u64, Option<u64>)> {
        let from = self.gens.get(&g)?.start.as_ref()?.change;
        let until = self
            .gens
            .range(g.saturating_add(1)..)
            .find_map(|(_, n)| n.start.as_ref().map(|s| s.change));
        Some((from, until))
    }

    /// Whether `g`'s range holds the write `change`.
    fn holds(&self, g: u64, change: u64) -> bool {
        self.range(g)
            .is_some_and(|(from, until)| change > from && until.is_none_or(|u| change <= u))
    }

    /// Whether `g`'s range holds the database at `seq`: an image of it.
    fn holds_image(&self, g: u64, seq: u64) -> bool {
        self.range(g)
            .is_some_and(|(from, until)| seq >= from && until.is_none_or(|u| seq <= u))
    }

    /// Whether generation `g` is over by its own records: its `.end`.
    pub fn ended(&self, g: u64) -> bool {
        self.gens.get(&g).is_some_and(|n| n.end.is_some())
    }
}

fn record<T>(line: &Line, n: Name, g: u64, parse: fn(&[u8]) -> Result<T, String>) -> io::Result<T> {
    let key = n.key();
    let bytes = line
        .read_record(n, g)?
        .ok_or_else(|| damaged(&key, "was listed, then was not there"))?;
    parse(&bytes).map_err(|e| damaged(&key, e))
}

/// An object a restore fetches: what it names, its key and the size its
/// listing said, and for writes their first change and the last its key
/// or the next object kept says (`None` for the last segment, read off it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub name: Name,
    pub key: String,
    pub size: u64,
    pub first: u64,
    pub last: Option<u64>,
}

/// What a restore fetches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    /// The image it starts from; `None` on a line that took none yet.
    pub image: Option<Pick>,
    /// The rollups and segments after it, in order, none overlapping.
    pub writes: Vec<Pick>,
    pub history: Option<Pick>,
    pub began: Option<Pick>,
}

/// Every key under `prefix`, each parsed, with its size: a key that names
/// nothing of a line refused by name.
fn listed(line: &Line, prefix: &str, after: &str) -> io::Result<Vec<(Name, String, u64)>> {
    let mut out = Vec::new();
    let mut bad = None;
    line.objects
        .list(prefix, after, &mut |k, size| match Name::parse(k) {
            Some(n) => {
                out.push((n, k.to_string(), size));
                true
            }
            None => {
                bad = Some(k.to_string());
                false
            }
        })?;
    match bad {
        Some(k) => Err(damaged(&k, "names nothing of a line")),
        None => Ok(out),
    }
}

/// What a restore to `to` fetches from the line `view` reads: the newest
/// image at or before it whose generation's range holds its change, the
/// rollups lying wholly in their generation's range and the segments whose
/// generation's range holds their first change -- a passed-over holder's
/// late puts lie past it -- chained from the image's change unbroken, a
/// rollup where one covers the change wanted. A change missing with writes
/// kept after it is a gap, refused by the change; past `to`'s change, the
/// line's end is said.
pub fn select(line: &Line, view: &View, to: Target) -> io::Result<Selected> {
    let mut image: Option<Pick> = None;
    for (n, key, size) in listed(line, names::IMAGES, "")? {
        let Name::Image { seq, time, gen } = n else {
            return Err(damaged(&key, "is no image"));
        };
        let fits = match to {
            Target::End => true,
            Target::Change(c) => seq <= c,
            Target::Time(t) => time <= t,
        };
        let newer = image.as_ref().is_none_or(
            |i| matches!(i.name, Name::Image { seq: s, time: t, .. } if (seq, time) > (s, t)),
        );
        if fits && newer && view.holds_image(gen, seq) {
            image = Some(Pick {
                name: n,
                key,
                size,
                first: seq,
                last: Some(seq),
            });
        }
    }
    // Where the chain starts: after the image, or where the oldest
    // generation that began did on a line with no image yet.
    let base = match &image {
        Some(i) => i.first,
        None => match view.gens.iter().find_map(|(_, g)| g.start.as_ref()) {
            Some(s) => s.change,
            None => {
                return Ok(Selected {
                    image: None,
                    writes: Vec::new(),
                    history: None,
                    began: None,
                })
            }
        },
    };
    let stop = match to {
        Target::Change(c) => c,
        _ => u64::MAX,
    };
    let mut rollups = BTreeMap::new();
    for (n, key, size) in listed(line, names::ROLLUPS, "")? {
        let Name::Rollup { first, last, gen } = n else {
            return Err(damaged(&key, "is no rollup"));
        };
        // Wholly in its generation's range: one crossing the next start
        // was put by a holder passed over, its segments serving instead.
        if view.holds(gen, first) && view.holds(gen, last) {
            let p = Pick {
                name: n,
                key,
                size,
                first,
                last: Some(last),
            };
            let e = rollups.entry(first).or_insert(p.clone());
            if p.last > e.last {
                *e = p;
            }
        }
    }
    // The segments after the rollups' chain, or after the last rollup
    // ending before the image: a day of one-second segments is listed
    // from its last ten minutes, not whole.
    let want = base.saturating_add(1);
    // A rollup ending at the counter's end ends the chain: nothing after.
    let mut walked = Some(want);
    while let Some(r) = walked.and_then(|w| covering(&rollups, w)) {
        walked = r.last.and_then(|l| l.checked_add(1));
    }
    let after = match walked {
        Some(w) if w == want => rollups
            .values()
            .filter_map(|r| r.last)
            .filter(|&l| l <= base)
            .max()
            .unwrap_or(0),
        w => w.map_or(u64::MAX, |w| w.saturating_sub(1)),
    };
    let after = match after {
        0 => String::new(),
        a => format!("{}{a:020}~", names::SEGMENTS),
    };
    let mut segments: Vec<Pick> = Vec::new();
    for (n, key, size) in listed(line, names::SEGMENTS, &after)? {
        let Name::Segment { first, gen } = n else {
            return Err(damaged(&key, "is no segment"));
        };
        if view.holds(gen, first) {
            if segments.last().is_some_and(|s| s.first >= first) {
                return Err(damaged(
                    &key,
                    "begins at or before another segment kept listed before it",
                ));
            }
            segments.push(Pick {
                name: n,
                key,
                size,
                first,
                last: None,
            });
        }
    }
    // Listed in key order, which is the first change's, the generation's
    // after it: no sort.
    for k in 0..segments.len().saturating_sub(1) {
        let next = segments[k.saturating_add(1)].first;
        segments[k].last = next.checked_sub(1);
    }
    let mut writes = Vec::new();
    // The change wanted next: none once an open segment or the counter's
    // end is reached.
    let mut next = Some(want);
    while let Some(want) = next.filter(|&w| w <= stop) {
        let pick = match covering(&rollups, want) {
            Some(r) => r.clone(),
            None => match segments
                .iter()
                .rev()
                .find(|s| s.first <= want && s.last.is_none_or(|l| l >= want))
            {
                Some(s) => s.clone(),
                None => break,
            },
        };
        next = pick.last.and_then(|l| l.checked_add(1));
        writes.push(pick);
    }
    if let Some(want) = next.filter(|&w| w <= stop) {
        let beyond = rollups
            .keys()
            .chain(segments.iter().map(|s| &s.first))
            .any(|&f| f > want);
        if beyond {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the line lacks change {want}: writes after it are kept, none holds it \
                     (a restore can reach the change before it on purpose, with --to-change {})",
                    want.saturating_sub(1)
                ),
            ));
        }
    }
    // The newest history of a generation that began, and `began`.
    let history = listed(line, names::HISTORIES, "")?
        .into_iter()
        .filter(|(n, _, _)| n.gen().is_some_and(|g| view.range(g).is_some()))
        .max_by_key(|(n, _, _)| *n)
        .map(|(name, key, size)| Pick {
            name,
            key,
            size,
            first: 0,
            last: None,
        });
    let began = listed(line, names::BEGAN, "")?
        .into_iter()
        .find(|(n, _, _)| *n == Name::Began)
        .map(|(name, key, size)| Pick {
            name,
            key,
            size,
            first: 0,
            last: None,
        });
    Ok(Selected {
        image,
        writes,
        history,
        began,
    })
}

/// The rollup kept that holds `want` and reaches furthest.
fn covering(rollups: &BTreeMap<u64, Pick>, want: u64) -> Option<&Pick> {
    rollups
        .range(..=want)
        .map(|(_, r)| r)
        .filter(|r| r.last.is_some_and(|l| l >= want))
        .max_by_key(|r| r.last)
}

/// The most a segment's or rollup's object may be beyond its plain bytes:
/// its seal's head and a tag and a length a frame.
const fn sealed_most(plain: u64) -> u64 {
    let frames = plain.div_ceil(seal::FRAME as u64).saturating_add(2);
    plain
        .saturating_add(frames.saturating_mul(32))
        .saturating_add(seal::HEAD_MAX as u64)
}

/// What a fetched segment's or rollup's bytes hold, held to its pick: its
/// seal opened and bound to the line and its first change, every record
/// whole and summed, its first change its key's and its last the one its
/// key or the next object kept says. Its last change and that write's time.
/// A bucket's bytes: fuzzed (`bucket_records`).
pub fn checked(line: &Line, pick: &Pick, bytes: Vec<u8>) -> io::Result<(u64, u64)> {
    let key = &pick.key;
    let plain = match line.key() {
        None => bytes,
        Some(k) => {
            let a = seal::open_appended(k, &bytes).map_err(|e| damaged(key, e))?;
            if a.end != bytes.len() {
                return Err(damaged(key, "its last frame is cut short"));
            }
            let want = line.binding(Role::Segment, pick.first, 0, 0);
            if a.binding.as_ref() != Some(&want) {
                return Err(damaged(
                    key,
                    "is sealed as another line's object, or another segment's",
                ));
            }
            a.plain
        }
    };
    let (span, end, records) =
        archive::segment_span(&plain, pick.first).map_err(|e| damaged(key, e))?;
    if end != plain.len() {
        return Err(damaged(
            key,
            "its last record is cut short: an object put whole never is",
        ));
    }
    if plain.len() > super::PLAIN_MOST && records != 1 {
        return Err(damaged(
            key,
            "is past a segment's size, and holds more than one write",
        ));
    }
    let Some((last, time)) = span else {
        return Err(damaged(key, "holds no write"));
    };
    if let Some(said) = pick.last {
        if last != said {
            return Err(damaged(
                key,
                format!("its writes end at change {last}, where the line says {said}"),
            ));
        }
    }
    Ok((last, time))
}

/// A segment past what one PUT of writes holds and its seal's overhead is
/// one write's alone, as the writer puts one: `head`, its first bytes
/// ([`HEAD_READ`], or all of it), opened and bound to the line where the
/// line is sealed, holds the head of a first write whose bytes account for
/// the whole object. Asked before the object is read whole, as it comes
/// ([`HeadFirst`]): a listing's size takes no more memory than one write
/// does, never a run of writes a hostile bucket named one object, and a
/// sealed line's head cannot be forged. A bucket's bytes: fuzzed
/// (`bucket_records`).
pub fn one_write(line: &Line, pick: &Pick, head: &[u8]) -> io::Result<()> {
    let key = &pick.key;
    let opened;
    let plain = match line.key() {
        None => head,
        Some(k) => {
            let a = seal::open_appended(k, head).map_err(|e| damaged(key, e))?;
            let want = line.binding(Role::Segment, pick.first, 0, 0);
            if a.binding.as_ref() != Some(&want) {
                return Err(damaged(
                    key,
                    "is sealed as another line's object, or another segment's",
                ));
            }
            opened = a.plain;
            &opened[..]
        }
    };
    let one = archive::one_write_len(plain).map_err(|e| damaged(key, e))?;
    if pick.size < one || pick.size > sealed_most(one) {
        return Err(damaged(
            key,
            format!(
                "is {} bytes, where its first write takes {one}: a segment past what one \
                 PUT of writes holds is one write's alone",
                pick.size
            ),
        ));
    }
    Ok(())
}

/// An object's bytes on their way to `out`, its first [`HEAD_READ`] held to
/// [`one_write`] as they come: refused there, nothing past them is written.
/// Over a `dyn Write`, its check in one place ([`Self::judge`]): generic
/// over the two writers it is given, with the check where it fills and
/// where it ends, the fix that added it grew a server linking the line by
/// 16 560 bytes.
struct HeadFirst<'a> {
    line: &'a Line,
    pick: &'a Pick,
    out: &'a mut dyn Write,
    head: Vec<u8>,
    judged: bool,
}

impl<'a> HeadFirst<'a> {
    fn new(line: &'a Line, pick: &'a Pick, out: &'a mut dyn Write) -> Self {
        HeadFirst {
            line,
            pick,
            out,
            head: Vec::new(),
            judged: false,
        }
    }

    fn judge(&mut self) -> io::Result<()> {
        one_write(self.line, self.pick, &self.head)?;
        self.judged = true;
        self.head = Vec::new();
        Ok(())
    }

    /// Judged where the object ended before [`HEAD_READ`] bytes.
    fn finish(mut self) -> io::Result<()> {
        if !self.judged {
            self.judge()?;
        }
        self.out.flush()
    }
}

impl Write for HeadFirst<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.judged {
            let room = usize::try_from(HEAD_READ)
                .unwrap_or(usize::MAX)
                .saturating_sub(self.head.len());
            let took = buf.get(..room.min(buf.len())).unwrap_or(buf);
            self.head.extend_from_slice(took);
            if took.len() == room {
                self.judge()?;
            }
        }
        self.out.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// The bytes the checks of fetched objects hold, [`CHECKING`] at most
/// together, one past it alone.
#[derive(Default)]
struct Budget {
    held: Mutex<u64>,
    freed: Condvar,
}

/// A check's share of the [`Budget`], given back as it drops.
struct Share<'a>(&'a Budget, u64);

impl Budget {
    fn held(&self) -> MutexGuard<'_, u64> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take(&self, n: u64) -> Share<'_> {
        let mut held = self.held();
        while *held > 0 && held.saturating_add(n) > CHECKING {
            held = self.freed.wait(held).unwrap_or_else(|e| e.into_inner());
        }
        *held = held.saturating_add(n);
        Share(self, n)
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        let mut held = self.0.held();
        *held = held.saturating_sub(self.1);
        self.0.freed.notify_all();
    }
}

/// What was fetched: where the writes end and when the last was appended
/// -- the image's where none came after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub end: u64,
    pub time: u64,
    /// Objects fetched.
    pub objects: usize,
}

/// A segment's or rollup's listed size held to what one holds, before a
/// byte of it is read: a rollup what one PUT of writes does -- the writer
/// rolls no write past it up -- and a segment past that one write's alone,
/// its head asked as it comes ([`HeadFirst`]).
fn sized(pick: &Pick) -> io::Result<()> {
    let most = match pick.name {
        Name::Rollup { .. } => sealed_most(u64::try_from(PLAIN_MOST).unwrap_or(u64::MAX)),
        _ => ONE_WRITE_MOST,
    };
    match pick.size > most {
        true => Err(damaged(
            &pick.key,
            format!("says it holds {} bytes", pick.size),
        )),
        false => Ok(()),
    }
}

/// Whether `pick` is a segment past what one PUT of writes holds and its
/// seal's overhead: one write's alone ([`one_write`]).
fn past_a_put(pick: &Pick) -> bool {
    matches!(pick.name, Name::Segment { .. })
        && pick.size > sealed_most(u64::try_from(PLAIN_MOST).unwrap_or(u64::MAX))
}

/// One object's bytes into `tmp`, held to the size its listing said, and
/// to [`one_write`] as they come where it is past a PUT's.
fn fetch_to(line: &Line, pick: &Pick, tmp: &Path) -> io::Result<()> {
    let mut f = fennec_core::fs::create_private(tmp)?;
    let got = (|| -> io::Result<u64> {
        let mut out = io::BufWriter::new(&mut f);
        let n = match past_a_put(pick) {
            true => {
                let mut head = HeadFirst::new(line, pick, &mut out);
                let n = line.objects.get(&pick.key, pick.size, &mut head)?;
                head.finish()?;
                n
            }
            false => line.objects.get(&pick.key, pick.size, &mut out)?,
        };
        out.flush()?;
        Ok(n)
    })();
    let n = match got {
        Ok(n) => n,
        Err(e) => {
            drop(f);
            let _ = fs::remove_file(tmp);
            return Err(e);
        }
    };
    if n != pick.size {
        drop(f);
        let _ = fs::remove_file(tmp);
        return Err(damaged(
            &pick.key,
            format!("{n} bytes, where its listing said {}", pick.size),
        ));
    }
    f.sync_all()
}

/// `sel` fetched into `dir`, [`FETCHING`] at a time, each object under the
/// name its numbers make ([`Name::local`]) and held to its size and its
/// range before it is placed: nothing a key says reaches a path outside
/// `dir`. Each streams to disk; a segment or rollup is read back whole to
/// be checked within [`CHECKING`] of memory, one write's segment past it
/// alone and only once its head said so ([`one_write`]).
pub fn fetch(line: &Line, sel: &Selected, dir: &Path) -> io::Result<Fetched> {
    fennec_core::fs::create_dir_private(dir)?;
    let mut picks: Vec<&Pick> = sel.image.iter().collect();
    picks.extend(&sel.writes);
    picks.extend(&sel.history);
    picks.extend(&sel.began);
    // Sizes before any byte; `began` is a time's digits.
    for p in &sel.writes {
        sized(p)?;
    }
    if let Some(b) = sel.began.as_ref().filter(|b| b.size > BEGAN_MOST) {
        return Err(damaged(&b.key, "is not a time"));
    }
    let budget = Budget::default();
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<io::Error>> = Mutex::new(None);
    let spans: Mutex<BTreeMap<usize, (u64, u64)>> = Mutex::new(BTreeMap::new());
    std::thread::scope(|s| {
        for _ in 0..FETCHING.min(picks.len()) {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::SeqCst);
                let Some(p) = picks.get(k) else { return };
                if failed.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                    return;
                }
                let done = (|| -> io::Result<()> {
                    let local = p
                        .name
                        .local()
                        .ok_or_else(|| damaged(&p.key, "has no place in a directory"))?;
                    let path = dir.join(local);
                    let tmp = path.with_extension("part");
                    fetch_to(line, p, &tmp)?;
                    if matches!(p.name, Name::Segment { .. } | Name::Rollup { .. }) {
                        // Read whole within the budget: the object, and its
                        // plain copy where the line is sealed.
                        let copies: u64 = if line.key().is_some() { 2 } else { 1 };
                        let _share = budget.take(p.size.saturating_mul(copies));
                        let mut bytes =
                            Vec::with_capacity(usize::try_from(p.size).unwrap_or_default());
                        File::open(&tmp)?.read_to_end(&mut bytes)?;
                        let span = checked(line, p, bytes)?;
                        spans
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(k, span);
                    }
                    if p.name == Name::Began {
                        let t = fs::read_to_string(&tmp)?;
                        if t.trim().parse::<u64>().is_err() {
                            return Err(damaged(&p.key, "is not a time"));
                        }
                    }
                    fs::rename(&tmp, &path)
                })();
                if let Err(e) = done {
                    failed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_or_insert(e);
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    let spans = spans.into_inner().unwrap_or_else(|e| e.into_inner());
    let (end, time) = match spans.values().next_back() {
        Some(&(last, time)) => (last, time),
        None => match &sel.image {
            Some(Pick {
                name: Name::Image { seq, time, .. },
                ..
            }) => (*seq, *time),
            _ => (0, 0),
        },
    };
    Ok(Fetched {
        end,
        time,
        objects: picks.len(),
    })
}

/// The line's end as a restore reads it, of the generations `view` holds:
/// the newest that began's `.end` where it has one, else the last change
/// its objects hold unbroken from the newest image, and the time of it --
/// the change a new generation starts at and the time no write of it is
/// archived before. Read after the claim, so a holder passed over puts
/// nothing before it.
pub fn line_end(line: &Line, view: &View) -> io::Result<(u64, u64)> {
    let Some((_, newest)) = view.gens.iter().rev().find(|(_, g)| g.start.is_some()) else {
        return Ok((0, 0));
    };
    if let Some(e) = &newest.end {
        return Ok((e.change, e.time));
    }
    let floor = newest.start.as_ref().map_or((0, 0), |s| (s.change, s.time));
    let sel = select(line, view, Target::End)?;
    let Some(last) = sel.writes.last() else {
        let at = match &sel.image {
            Some(Pick {
                name: Name::Image { seq, time, .. },
                ..
            }) => (*seq, *time),
            _ => floor,
        };
        return Ok(if at.0 >= floor.0 { at } else { floor });
    };
    sized(last)?;
    let mut bytes = Vec::new();
    let n = match past_a_put(last) {
        true => {
            let mut out = HeadFirst::new(line, last, &mut bytes);
            let n = line.objects.get(&last.key, last.size, &mut out)?;
            out.finish()?;
            n
        }
        false => line.objects.get(&last.key, last.size, &mut bytes)?,
    };
    if n != last.size {
        return Err(damaged(
            &last.key,
            format!("{n} bytes, where its listing said {}", last.size),
        ));
    }
    let (end, time) = checked(line, last, bytes)?;
    Ok((end, time.max(floor.1)))
}

/// The line restored into `out` as it stood at `to`: the objects it needs
/// fetched into `scratch` -- made, and removed after -- and the directory
/// code run there, each object let go of once applied. A file at `out` is
/// replaced only as `Archive::restore` replaces one.
pub fn restore(line: &Line, out: &Path, to: Target, scratch: &Path) -> io::Result<Restored> {
    let view = View::read(line)?;
    let sel = select(line, &view, to)?;
    if sel.image.is_none() {
        return Err(io::Error::other("the line holds no image to start from"));
    }
    let _ = fs::remove_dir_all(scratch);
    let done = (|| {
        fetch(line, &sel, scratch)?;
        let a = Archive::with_key(scratch, line.key().cloned())?;
        let plan = a.plan(to)?;
        a.restore_begun(out, plan, true)?.finish()
    })();
    let _ = fs::remove_dir_all(scratch);
    done
}
