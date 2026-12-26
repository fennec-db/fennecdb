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
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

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

/// What a generation's keys under `gen/` say, by the listing alone: its
/// records are fetched only when a reader asks for them ([`View::start`],
/// [`View::end`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gen {
    pub claimed: bool,
    pub wanted: bool,
    pub started: bool,
    pub ended: bool,
}

/// The `.start`s and `.end`s a view fetched, kept for every view of the
/// same listing ([`View::below`]): a record never changes once created.
#[derive(Default)]
struct Kept {
    starts: BTreeMap<u64, Start>,
    ends: BTreeMap<u64, End>,
}

/// The line's generations, as `gen/` lists them, and the chain their
/// `.start`s make: the newest `.start` heads it, each names the generation
/// whose range it ends (`after`), and a reader takes a generation's writes
/// after its own `.start` up to the `.start` of the generation above it on
/// the chain ([`Self::range`]). A `.start` off the chain -- an ended
/// generation's, landed after a later one read past it -- is passed over
/// with every object of its generation.
#[derive(Clone)]
pub struct View {
    pub gens: BTreeMap<u64, Gen>,
    line: Option<Line>,
    kept: Arc<Mutex<Kept>>,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View").field("gens", &self.gens).finish()
    }
}

impl View {
    /// `gen/` listed: one request, no record fetched. A key there that
    /// names nothing of a line is refused by name: no writer puts one.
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
                Name::Start(_) => e.started = true,
                Name::End(_) => e.ended = true,
                _ => return Err(damaged(&n.key(), "is no record of a generation")),
            }
        }
        Ok(View {
            gens,
            line: Some(line.clone()),
            kept: Arc::default(),
        })
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The newest generation listed.
    pub fn newest(&self) -> Option<u64> {
        self.gens.keys().next_back().copied()
    }

    /// The head of the chain: the newest generation whose `.start` is
    /// listed, by the listing alone.
    pub fn head(&self) -> Option<u64> {
        self.gens
            .iter()
            .rev()
            .find(|(_, n)| n.started)
            .map(|(g, _)| *g)
    }

    /// The view as it was before generation `g`: its generations below it,
    /// the records fetched shared.
    pub fn below(&self, g: u64) -> View {
        // Inserted one at a time: a collect sorts first, a copy of the
        // sort of its own in a server that links the line.
        let mut gens = BTreeMap::new();
        for (k, v) in self.gens.range(..g) {
            gens.insert(*k, v.clone());
        }
        View {
            gens,
            line: self.line.clone(),
            kept: Arc::clone(&self.kept),
        }
    }

    /// Generation `g`'s `.start`, fetched once: `None` where none is listed.
    pub fn start(&self, g: u64) -> io::Result<Option<Start>> {
        if !self.gens.get(&g).is_some_and(|n| n.started) {
            return Ok(None);
        }
        if let Some(s) = self.kept().starts.get(&g) {
            return Ok(Some(s.clone()));
        }
        let s = self.record(Name::Start(g), g, Start::parse)?;
        self.kept().starts.insert(g, s.clone());
        Ok(Some(s))
    }

    /// Generation `g`'s `.end`, fetched once: `None` where none is listed.
    pub fn end(&self, g: u64) -> io::Result<Option<End>> {
        if !self.ended(g) {
            return Ok(None);
        }
        if let Some(e) = self.kept().ends.get(&g) {
            return Ok(Some(e.clone()));
        }
        let e = self.record(Name::End(g), g, End::parse)?;
        self.kept().ends.insert(g, e.clone());
        Ok(Some(e))
    }

    fn record<T>(&self, n: Name, g: u64, parse: fn(&[u8]) -> Result<T, String>) -> io::Result<T> {
        let key = n.key();
        let line = self
            .line
            .as_ref()
            .ok_or_else(|| damaged(&key, "a view of no line"))?;
        let bytes = line
            .read_record(n, g)?
            .ok_or_else(|| damaged(&key, "was listed, then was not there"))?;
        parse(&bytes).map_err(|e| damaged(&key, e))
    }

    /// The head's `.start`, where one is listed.
    pub fn newest_start(&self) -> io::Result<Option<Start>> {
        match self.head() {
            Some(h) => self.start(h),
            None => Ok(None),
        }
    }

    /// The generations on the chain from the head down to `to` -- or to
    /// its foot where `to` is 0 -- each with its `.start`, the head first.
    /// An `after` naming a generation that holds no `.start`, or none below
    /// its own, is refused by name.
    fn walk(&self, to: u64) -> io::Result<Vec<(u64, Start)>> {
        let mut out = Vec::new();
        let Some(mut at) = self.head() else {
            return Ok(out);
        };
        loop {
            let s = self
                .start(at)?
                .ok_or_else(|| damaged(&Name::Start(at).key(), "was listed, then was not"))?;
            let next = s.after;
            out.push((at, s));
            if next == 0 || at <= to {
                return Ok(out);
            }
            let key = Name::Start(at).key();
            if next >= at {
                return Err(damaged(
                    &key,
                    format!("names generation {next} after it, not one below its own"),
                ));
            }
            if !self.gens.get(&next).is_some_and(|n| n.started) {
                return Err(damaged(
                    &key,
                    format!("names generation {next} after it, which holds no .start"),
                ));
            }
            at = next;
        }
    }

    /// The chain from the head to its foot, the head first.
    pub fn chain(&self) -> io::Result<Vec<u64>> {
        Ok(self.walk(0)?.into_iter().map(|(g, _)| g).collect())
    }

    /// Where generation `g`'s writes are read: after its start up to the
    /// start of the generation above it on the chain, unbounded at the
    /// head; `None` where `g` never began -- it took no write -- or its
    /// `.start` is off the chain. The records from the head down to `g`
    /// are fetched, once.
    pub fn range(&self, g: u64) -> io::Result<Option<(u64, Option<u64>)>> {
        if !self.gens.get(&g).is_some_and(|n| n.started) {
            return Ok(None);
        }
        let walked = self.walk(g)?;
        let Some(k) = walked.iter().position(|(at, _)| *at == g) else {
            return Ok(None);
        };
        let from = walked[k].1.change;
        let until = k
            .checked_sub(1)
            .and_then(|above| walked.get(above))
            .map(|(_, s)| s.change);
        Ok(Some((from, until)))
    }

    /// Whether `g`'s range holds the write `change`.
    pub fn holds(&self, g: u64, change: u64) -> io::Result<bool> {
        Ok(self
            .range(g)?
            .is_some_and(|(from, until)| change > from && until.is_none_or(|u| change <= u)))
    }

    /// Whether `g`'s range holds the database at `seq`: an image of it.
    pub fn holds_image(&self, g: u64, seq: u64) -> io::Result<bool> {
        Ok(self
            .range(g)?
            .is_some_and(|(from, until)| seq >= from && until.is_none_or(|u| seq <= u)))
    }

    /// Whether generation `g` is over by its own records: its `.end`,
    /// listed.
    pub fn ended(&self, g: u64) -> bool {
        self.gens.get(&g).is_some_and(|n| n.ended)
    }
}

/// Which objects a selection reads: a restore's, along the whole chain, or
/// a holder's read of the line's end, the head's own range alone -- every
/// write of an earlier generation is at or before the head's start, which
/// its claim read -- so a takeover's requests do not grow with the line's
/// generations.
#[derive(Clone, Copy)]
enum Scope {
    Chain,
    Head { gen: u64, from: u64 },
}

impl Scope {
    fn holds(self, view: &View, g: u64, change: u64) -> io::Result<bool> {
        match self {
            Scope::Chain => view.holds(g, change),
            Scope::Head { gen, from } => Ok(g == gen && change > from),
        }
    }

    fn holds_image(self, view: &View, g: u64, seq: u64) -> io::Result<bool> {
        match self {
            Scope::Chain => view.holds_image(g, seq),
            Scope::Head { gen, from } => Ok(g == gen && seq >= from),
        }
    }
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
    /// A segment whose writes may end before `last`: an image of that
    /// change stands there, which an archiver goes on from where its
    /// primary no longer held the writes since the segment's, the changes
    /// between in no object ([`Fetched::gaps`]). Held to `last` all the
    /// same, such a line verified no more and restored to no change of the
    /// segment, from the archiver's return on.
    pub short: bool,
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

/// The numbers listed objects are taken newest first by: an image's change
/// and time, a history's generation and number.
fn order(n: &Name) -> (u64, u64) {
    match *n {
        Name::Image { seq, time, .. } => (seq, time),
        Name::History { gen, n } => (gen, n),
        _ => (0, 0),
    }
}

/// `listed` newest first, as a stable sort by [`order`] descending would
/// leave it: a listing is ascending by its keys' bytes (`Objects::list`,
/// a store's other order refused before it is seen), and an image's and a
/// history's numbers are written in fixed widths, so the listing is
/// ascending by [`order`] already, and reversed is newest first -- each
/// run of equal numbers (images of one change and time, generations
/// apart) put back in its listed order, as the stable sort kept it. A sort
/// was a stable sort's copy of its own for the triples, 3.4 KB of a
/// server's arm64 `__text` (two, before they were one).
fn newest_first(listed: &mut [(Name, String, u64)]) {
    listed.reverse();
    for run in listed.chunk_by_mut(|a, b| order(&a.0) == order(&b.0)) {
        run.reverse();
    }
}

/// What a restore to `to` fetches from the line `view` reads: the newest
/// image at or before it whose generation's range holds its change, the
/// rollups lying wholly in their generation's range and the segments whose
/// generation's range holds their first change -- a passed-over holder's
/// late puts lie past it -- chained from the image's change unbroken, a
/// rollup where one covers the change wanted. A change missing with writes
/// kept after it is a gap, refused by the change -- but where an image ends
/// the gap, as an archiver leaves one that was away past what its primary
/// kept: a restore to a moment stops before it, or began at that image, and
/// only one to a change in it is refused. Past `to`'s change, the line's
/// end is said.
pub fn select(line: &Line, view: &View, to: Target) -> io::Result<Selected> {
    select_in(line, view, to, Scope::Chain)
}

fn select_in(line: &Line, view: &View, to: Target, scope: Scope) -> io::Result<Selected> {
    // Newest first, the first held taken: a generation's range is fetched
    // down the chain only as far as the image chosen.
    let mut images: Vec<(Name, String, u64)> = Vec::new();
    // Every image's change and generation, those past `to` too: where one
    // stands, a gap may end.
    let mut stands: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (n, key, size) in listed(line, names::IMAGES, "")? {
        let Name::Image { seq, time, gen } = n else {
            return Err(damaged(&key, "is no image"));
        };
        stands.entry(seq).or_default().push(gen);
        let fits = match to {
            Target::End => true,
            Target::Change(c) => seq <= c,
            Target::Time(t) => time <= t,
        };
        if fits {
            images.push((n, key, size));
        }
    }
    newest_first(&mut images);
    let mut image: Option<Pick> = None;
    for (n, key, size) in images {
        let Name::Image { seq, gen, .. } = n else {
            continue;
        };
        if scope.holds_image(view, gen, seq)? {
            image = Some(image_pick(n, key, size, seq));
            break;
        }
    }
    let imaged = |change: u64| -> io::Result<bool> {
        for &gen in stands.get(&change).into_iter().flatten() {
            if scope.holds_image(view, gen, change)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    // Where the chain starts: after the image, or where the chain's foot
    // began on a line with no image yet -- the head's start, for a holder.
    let base = match (&image, scope) {
        (Some(i), _) => i.first,
        (None, Scope::Head { from, .. }) => from,
        (None, Scope::Chain) => match view.chain()?.last() {
            Some(&foot) => view.start(foot)?.map_or(0, |s| s.change),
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
        if scope.holds(view, gen, first)? && scope.holds(view, gen, last)? {
            let p = Pick {
                name: n,
                key,
                size,
                first,
                last: Some(last),
                short: false,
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
    // A holder reads the head's segments alone, each after its start.
    let after = match scope {
        Scope::Head { from, .. } => after.max(from),
        Scope::Chain => after,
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
        if scope.holds(view, gen, first)? {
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
                short: false,
            });
        }
    }
    // Listed in key order, which is the first change's, the generation's
    // after it: no sort.
    for k in 0..segments.len().saturating_sub(1) {
        let next = segments[k.saturating_add(1)].first;
        let last = next.saturating_sub(1);
        segments[k].last = Some(last);
        segments[k].short = imaged(last)?;
    }
    let mut writes: Vec<Pick> = Vec::new();
    // The change wanted next: none once an open segment or the counter's
    // end is reached.
    let mut next = Some(want);
    while let Some(want) = next.filter(|&w| w <= stop) {
        // The image may fall inside the first segment; one that begins
        // inside what was picked before it was rolled up in that, whole. The
        // last segment listed, open, was picked beside a rollup of itself
        // alone, the two of one name in the directory they are fetched to.
        let at_the_image = writes.is_empty();
        let held = covering(&rollups, want).or_else(|| {
            segments
                .iter()
                .rev()
                .find(|s| s.first <= want && s.last.is_none_or(|l| l >= want))
                .filter(|s| at_the_image || s.first == want)
        });
        if let Some(pick) = held {
            next = pick.last.and_then(|l| l.checked_add(1));
            writes.push(pick.clone());
            continue;
        }
        let after = rollups
            .keys()
            .chain(segments.iter().map(|s| &s.first))
            .copied()
            .filter(|&f| f > want)
            .min();
        match after {
            // A gap an image ends, on the way to a moment or the end: the
            // writes past it are gone on with, as a directory's are.
            Some(first) if stop == u64::MAX && imaged(first.saturating_sub(1))? => {
                next = Some(first);
            }
            Some(_) => return Err(lacks(want)),
            None => break,
        }
    }
    // A change asked for within a segment that may end short of it: known
    // only as the segment is read, and refused here, before a restore
    // begins its file, as a gap no segment reaches into is.
    if let (Target::Change(change), Some(last)) = (to, writes.last().filter(|p| p.short)) {
        let (end, _) = ends_at(line, last)?;
        if end < change {
            return Err(lacks(end.saturating_add(1)));
        }
    }
    if let Scope::Head { .. } = scope {
        // A holder's read of the end takes the writes alone.
        return Ok(Selected {
            image,
            writes,
            history: None,
            began: None,
        });
    }
    // The newest history of a generation on the chain, and `began`.
    let mut histories = listed(line, names::HISTORIES, "")?;
    newest_first(&mut histories);
    let mut history = None;
    for (name, key, size) in histories {
        if view.range(name.gen().unwrap_or(0))?.is_some() {
            history = Some(Pick {
                name,
                key,
                size,
                first: 0,
                last: None,
                short: false,
            });
            break;
        }
    }
    let began = listed(line, names::BEGAN, "")?
        .into_iter()
        .find(|(n, _, _)| *n == Name::Began)
        .map(|(name, key, size)| Pick {
            name,
            key,
            size,
            first: 0,
            last: None,
            short: false,
        });
    Ok(Selected {
        image,
        writes,
        history,
        began,
    })
}

/// The refusal of a change no object holds, with writes kept after it.
fn lacks(want: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "the line lacks change {want}: writes after it are kept, none holds it (a restore \
             can reach the change before it on purpose, with --to-change {})",
            want.saturating_sub(1)
        ),
    )
}

/// The image named `name`, of change `seq`.
fn image_pick(name: Name, key: String, size: u64, seq: u64) -> Pick {
    Pick {
        name,
        key,
        size,
        first: seq,
        last: Some(seq),
        short: false,
    }
}

/// The images of `line` a restore may start from, oldest first: each one
/// whose generation's range holds its change, read down the line's chain.
pub fn images(line: &Line, view: &View) -> io::Result<Vec<Pick>> {
    let mut held = Vec::new();
    for (n, key, size) in listed(line, names::IMAGES, "")? {
        if let Name::Image { seq, gen, .. } = n {
            if view.holds_image(gen, seq)? {
                held.push(image_pick(n, key, size, seq));
            }
        }
    }
    Ok(held)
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
/// key or the next object kept says, or one before it where it may
/// ([`Pick::short`]). Its last change and that write's time. A bucket's
/// bytes: fuzzed (`bucket_records`).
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
        if last > said || last < said && !pick.short {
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
/// Over a `dyn Write`, its check in one place ([`Self::judge`]): one copy
/// for the fetch's file and `line_end`'s bytes alike.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub end: u64,
    pub time: u64,
    /// The changes among them in no object, each run's first and last: an
    /// image of its last stands in the line, and ends it ([`Pick::short`]).
    pub gaps: Vec<(u64, u64)>,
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
    let mut gaps = Vec::new();
    let mut at = image_at(sel);
    for (k, (last, time)) in spans.into_inner().unwrap_or_else(|e| e.into_inner()) {
        let first = picks.get(k).map_or(0, |p| p.first);
        let want = at.map_or(first, |a| a.0.saturating_add(1));
        if first > want {
            gaps.push((want, first.saturating_sub(1)));
        }
        // A segment from before the image, read for no write past it.
        if at.is_none_or(|a| last >= a.0) {
            at = Some((last, time));
        }
    }
    let (end, time) = at.unwrap_or_default();
    Ok(Fetched {
        end,
        time,
        gaps,
        objects: picks.len(),
    })
}

/// The change and the time of the image `sel` starts from.
fn image_at(sel: &Selected) -> Option<(u64, u64)> {
    match sel.image.as_ref()?.name {
        Name::Image { seq, time, .. } => Some((seq, time)),
        _ => None,
    }
}

/// What a verify of `line` reads, fetched into `dir`: the objects a restore
/// from its oldest image to its end takes, and the image each gap among the
/// writes ends at, which the directory's verify names the gap by -- with
/// `newest`, the image a restore to the end starts from too. The objects
/// fetched; a line with no image refused.
pub fn fetch_whole(line: &Line, dir: &Path, newest: bool) -> io::Result<usize> {
    let view = View::read(line)?;
    let images = images(line, &view)?;
    let oldest = images.first().map(|p| p.name);
    let Some(Name::Image { time, .. }) = oldest else {
        return Err(io::Error::other("the line holds no image to start from"));
    };
    let sel = select(line, &view, Target::Time(time))?;
    let got = fetch(line, &sel, dir)?;
    let mut objects = got.objects;
    let last = images.last().filter(|_| newest);
    for image in &images {
        let ends_a_gap = got.gaps.iter().any(|g| g.1 == image.first);
        if sel.image.as_ref() == Some(image) || !(ends_a_gap || last == Some(image)) {
            continue;
        }
        let alone = Selected {
            image: Some(image.clone()),
            writes: Vec::new(),
            history: None,
            began: None,
        };
        objects = objects.saturating_add(fetch(line, &alone, dir)?.objects);
    }
    Ok(objects)
}

/// The line's end, of the generations `view` holds: the head's `.end`
/// where it has one, else the last change its own objects hold unbroken
/// from its start, or an image of it past them, and the time of it: the
/// change a new generation starts at and the time no write of it is
/// archived before. Read after the claim, so a holder passed over
/// puts nothing before it. Only the head's range is read: every write of
/// an earlier generation is at or before the head's start, which its own
/// claim read, so the requests are the same at one generation or a
/// thousand.
pub fn line_end(line: &Line, view: &View) -> io::Result<(u64, u64)> {
    let Some(head) = view.head() else {
        return Ok((0, 0));
    };
    if let Some(e) = view.end(head)? {
        return Ok((e.change, e.time));
    }
    let start = view
        .start(head)?
        .ok_or_else(|| damaged(&Name::Start(head).key(), "was listed, then was not"))?;
    let floor = (start.change, start.time);
    let scope = Scope::Head {
        gen: head,
        from: start.change,
    };
    let sel = select_in(line, view, Target::End, scope)?;
    let image = image_at(&sel);
    let Some(last) = sel.writes.last() else {
        let at = image.unwrap_or(floor);
        return Ok(if at.0 >= floor.0 { at } else { floor });
    };
    let (end, time) = ends_at(line, last)?;
    // The newest segment is one from before the newest image where an
    // archiver took that image for a gap and ended before a write.
    let at = image.filter(|i| i.0 > end).unwrap_or((end, time));
    Ok((at.0, at.1.max(floor.1)))
}

/// Where `pick`'s writes end and when the last was appended, read off the
/// object, in memory: one PUT's writes, or one write's alone.
fn ends_at(line: &Line, pick: &Pick) -> io::Result<(u64, u64)> {
    sized(pick)?;
    let mut bytes = Vec::new();
    let n = match past_a_put(pick) {
        true => {
            let mut out = HeadFirst::new(line, pick, &mut bytes);
            let n = line.objects.get(&pick.key, pick.size, &mut out)?;
            out.finish()?;
            n
        }
        false => line.objects.get(&pick.key, pick.size, &mut bytes)?,
    };
    if n != pick.size {
        return Err(damaged(
            &pick.key,
            format!("{n} bytes, where its listing said {}", pick.size),
        ));
    }
    checked(line, pick, bytes)
}

/// The directory archive the objects of `line` fetched into `dir` are: a
/// tenant's line's sealed objects name their tenant, and are held to it.
pub fn scratch_archive(line: &Line, dir: &Path) -> io::Result<Archive> {
    match line.tenant() {
        Some(t) => Archive::of_tenant(dir, line.key().cloned(), t),
        None => Archive::with_key(dir, line.key().cloned()),
    }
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
        let a = scratch_archive(line, scratch)?;
        let plan = a.plan(to)?;
        a.restore_begun(out, plan, true)?.finish()
    })();
    let _ = fs::remove_dir_all(scratch);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing in key order taken newest first as the stable sort by
    /// [`order`] descending took it: images of one change and time from
    /// two generations among them, each run of equal numbers in its listed
    /// order. Mutations: the runs not put back (the tie's generations
    /// swapped); the listing taken as it came.
    #[test]
    fn newest_first_is_the_stable_sort_of_a_listing() {
        let image = |seq, time, gen| Name::Image { seq, time, gen };
        let history = |gen, n| Name::History { gen, n };
        for names in [
            vec![
                image(5, 100, 1),
                image(5, 100, 3),
                image(7, 90, 2),
                image(7, 120, 2),
                image(9, 1, 4),
            ],
            vec![history(1, 1), history(1, 2), history(3, 1), history(4, 9)],
            vec![],
            vec![image(1, 1, 1)],
        ] {
            let mut listed: Vec<(Name, String, u64)> =
                names.iter().map(|n| (*n, n.key(), 0)).collect();
            listed.sort_by(|a, b| a.1.cmp(&b.1));
            let mut sorted = listed.clone();
            sorted.sort_by_key(|(n, _, _)| std::cmp::Reverse(order(n)));
            newest_first(&mut listed);
            assert_eq!(listed, sorted);
        }
    }
}
