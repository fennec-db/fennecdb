//! The writer of a generation's objects: its `.start`, its histories, a
//! segment each put of the writes taken, a rollup of the segments put every
//! ten minutes, and images beside them
//! (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! Nothing is appended to an object: a segment is the writes of one put,
//! whole, so the bucket never holds a torn record. A segment and a rollup
//! are at most [`PLAIN_MOST`] of writes, one PUT judged by its sum: a
//! segment's bytes are kept until it lands and sent again as they were, so
//! a resend of one that had landed is read as ours. A single write larger
//! goes alone in parts, where the store keeps no sum: a key there before
//! the call is read back and judged by its bytes. An image's key carries a
//! time this writer never named before, so a second call writes a new key
//! and never meets one an earlier call may have written.

use super::names::{self, Name};
use super::records::{Id, Start};
use super::{damaged, fetch_small, Line, PLAIN_MOST, SINGLE_MOST};
use crate::archive::{self, Writes};
use crate::seal::{self, Role};
use fennec_core::history::History;
use fennec_http::objects::{Created, Objects};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A segment encoded, not yet known to be in the bucket.
struct Pending {
    name: Name,
    bytes: Vec<u8>,
    last: u64,
    latest: u64,
    /// Its writes as the spill keeps them: times, records.
    times: Vec<u64>,
    records: Vec<u8>,
    /// One write past [`PLAIN_MOST`], alone and put in parts.
    large: bool,
}

/// The segments put since the last rollup: their writes, plain.
#[derive(Default)]
struct Spill {
    first: u64,
    last: u64,
    times: Vec<u64>,
    records: Vec<u8>,
}

/// What the writer and its images share.
struct Shared {
    /// The latest time a write is put at: no image is named before it.
    latest: AtomicU64,
    /// The last time an image was named by.
    timed: AtomicU64,
    /// When the line took its first image, once read or made.
    began: Mutex<Option<u64>>,
}

/// A generation's writer of segments, rollups and histories.
pub struct LineWriter {
    line: Arc<Line>,
    gen: u64,
    /// The last change put, and the latest time.
    at: u64,
    checked: bool,
    pending: Option<Pending>,
    spill: Spill,
    rolled: Instant,
    histories: u64,
    shared: Arc<Shared>,
    on_put: Option<Box<dyn Fn(u64) + Send>>,
    /// Why begin's sweep of earlier generations' uploads failed, for the
    /// holder to say ([`Self::unswept`]).
    unswept: Option<io::Error>,
    /// Rollups put, and those let go after their put failed.
    pub rollups: u64,
    pub rollups_dropped: u64,
}

/// Uploads in parts a generation before `gen` left in progress in a line
/// -- a crash mid-image, a kill, an abort that failed -- aborted, every one
/// tried: how many, or an error naming those left
/// ([`Objects::abort_uploads`]). R2 keeps one seven days, and AWS until a
/// lifecycle rule ends it; on AWS without one it is billed until a sweep
/// takes it.
pub fn sweep(objects: &dyn Objects, gen: u64) -> io::Result<usize> {
    objects.abort_uploads("", &|k| {
        Name::parse(k)
            .and_then(|n| n.gen())
            .is_some_and(|g| g < gen)
    })
}

/// What a sweep of earlier generations' uploads did, said: nothing where it
/// found none, how many it aborted, or why some were left -- an upload left
/// being storage alone, never the holder's failure, and swept again at the
/// next sweep. Dropped unsaid until an outside review (20 December 2026).
pub fn say_swept(swept: io::Result<usize>, report: &(dyn Fn(&str) + Sync)) {
    match swept {
        Ok(0) => {}
        Ok(n) => report(&format!(
            "aborted {n} uploads in parts earlier generations left in progress"
        )),
        Err(e) => report(&format!(
            "the uploads in parts earlier generations left in progress were not all aborted: {e}"
        )),
    }
}

/// A line's second sweep of the uploads earlier generations left, once
/// `settle` after its holder began -- [`super::root::SETTLED`], when none
/// of their requests can still land: a begin that passed its fence before
/// the claim and landed after the begin's sweep left one no sweep would
/// see before the next generation's (an outside review, 20 December 2026).
/// Asked at each turn of the holder's thread that already waits on the
/// store beside its writes, the images' -- an archiver's (`follow`) and a
/// server's whose home is the line -- never the writes' own.
pub struct Resweep {
    at: Option<Instant>,
}

impl Resweep {
    pub fn after(settle: Duration) -> Resweep {
        Resweep {
            at: Some(Instant::now() + settle),
        }
    }

    /// Sweeps generation `gen`'s earlier generations' uploads once, when it
    /// is due, and says what it did ([`say_swept`]).
    pub fn when_due(&mut self, objects: &dyn Objects, gen: u64, report: &(dyn Fn(&str) + Sync)) {
        if self.at.is_some_and(|at| Instant::now() >= at) {
            self.at = None;
            say_swept(sweep(objects, gen), report);
        }
    }
}

/// What a put of `key` that met `theirs` means for bytes this call sent:
/// ours where it holds them, another's otherwise.
fn judged_by_bytes(line: &Line, key: &str, ours: &[u8]) -> io::Result<()> {
    let mut same = Same {
        ours,
        at: 0,
        equal: true,
    };
    let n = line.objects.get(key, ours.len() as u64, &mut same)?;
    match same.equal && n == ours.len() as u64 {
        true => Ok(()),
        false => Err(another(key)),
    }
}

fn another(key: &str) -> io::Error {
    io::Error::other(format!(
        "{key} was there with other bytes: another writer of this generation, or a hand in the bucket"
    ))
}

/// A writer comparing what it is handed with `ours`.
struct Same<'a> {
    ours: &'a [u8],
    at: usize,
    equal: bool,
}

impl Write for Same<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let end = self.at.saturating_add(b.len());
        self.equal &= self.ours.get(self.at..end) == Some(b);
        self.at = end;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `plain`, a record of generation `gen`, created at `name` sealed where
/// the line is; one there already is read back and judged by what it
/// says, sealed afresh as each call seals it.
pub fn put_record(line: &Line, name: Name, gen: u64, plain: &[u8]) -> io::Result<()> {
    let key = name.key();
    let bytes = line.sealed_record(gen, plain)?;
    match line.objects.create(&key, &bytes)? {
        Created::Created | Created::Ours => Ok(()),
        Created::Theirs => match line.read_record(name, gen)? {
            Some(p) if p == plain => Ok(()),
            _ => Err(another(&key)),
        },
    }
}

impl LineWriter {
    /// Generation `gen`'s writer, its writes beginning after `start.change`
    /// -- the line's end as the claim read it, never the file's own
    /// change -- none archived before `start.time`: its `.start` and its
    /// first history put. On a refusal nothing is taken; called again, a
    /// record that had landed is read as the same.
    pub fn begin(
        line: Arc<Line>,
        gen: u64,
        start: Start,
        history: &History,
    ) -> io::Result<LineWriter> {
        LineWriter::begin_as(line, gen, start, history, true)
    }

    /// [`Self::begin`] of a tenant's line under a root, whose holder
    /// aborted every earlier generation's uploads under the root once, in
    /// one listing, rather than one a line: its `.start` and first history,
    /// two PUTs.
    pub fn begin_in_root(
        line: Arc<Line>,
        gen: u64,
        start: Start,
        history: &History,
    ) -> io::Result<LineWriter> {
        LineWriter::begin_as(line, gen, start, history, false)
    }

    fn begin_as(
        line: Arc<Line>,
        gen: u64,
        start: Start,
        history: &History,
        abort: bool,
    ) -> io::Result<LineWriter> {
        put_record(&line, Name::Start(gen), gen, &start.encode())?;
        // Uploads in parts an earlier generation left in progress, a crash
        // mid-image: aborted, where R2 would keep them seven days and AWS
        // until a lifecycle rule. One that fails is said by the holder
        // ([`Self::unswept`]) and swept again once no request of an
        // earlier generation can land ([`Resweep`], at `root::SETTLED`).
        let unswept = match abort {
            true => sweep(&*line.objects, gen).err(),
            false => None,
        };
        let mut w = LineWriter {
            line,
            gen,
            at: start.change,
            checked: false,
            pending: None,
            spill: Spill {
                first: start.change.saturating_add(1),
                ..Spill::default()
            },
            rolled: Instant::now(),
            histories: 0,
            shared: Arc::new(Shared {
                latest: AtomicU64::new(start.time),
                timed: AtomicU64::new(0),
                began: Mutex::new(None),
            }),
            on_put: None,
            unswept,
            rollups: 0,
            rollups_dropped: 0,
        };
        w.history(history)?;
        Ok(w)
    }

    /// Why begin's sweep of the uploads earlier generations left failed,
    /// once: for the holder to say.
    pub fn unswept(&mut self) -> Option<io::Error> {
        self.unswept.take()
    }

    /// Called with the last change of each segment as it lands: the fence's
    /// lag ([`super::fence::Fence::note_put`]).
    pub fn on_put(&mut self, f: impl Fn(u64) + Send + 'static) {
        self.on_put = Some(Box::new(f));
    }

    /// The line holds an image of change `seq` past the last change put --
    /// the file a line's first writer found there, put as its first image
    /// -- and the stream goes on after it: the writer's place moves to it,
    /// the segments put before rolled up first, so that no rollup spans
    /// the changes the image holds and no segment does.
    pub fn imaged(&mut self, seq: u64) -> io::Result<()> {
        self.flush()?;
        if seq <= self.at {
            return Ok(());
        }
        self.roll()?;
        self.at = seq;
        self.spill.first = seq.saturating_add(1);
        if let Some(f) = &self.on_put {
            f(seq);
        }
        Ok(())
    }

    /// The last change in the bucket.
    pub fn at(&self) -> u64 {
        self.at
    }

    /// The latest time a write is put at.
    pub fn latest(&self) -> u64 {
        self.shared.latest.load(Ordering::SeqCst)
    }

    /// The generation's next history, `history.g<g>.<n>`: the newest of
    /// the generation is its history.
    pub fn history(&mut self, h: &History) -> io::Result<()> {
        let n = self.histories.saturating_add(1);
        if n > names::HISTORY_MOST {
            return Err(io::Error::other(
                "a generation's histories are past their count",
            ));
        }
        let name = Name::History { gen: self.gen, n };
        let key = name.key();
        let plain = h.encode();
        let bytes = match self.line.key() {
            Some(k) => seal::seal_whole(k, &self.line.binding(Role::History, 0, 0, 0), &plain)?,
            None => plain.clone(),
        };
        match self.line.objects.create(&key, &bytes)? {
            Created::Created | Created::Ours => {}
            // Sealed afresh by each call: the one there is opened and read.
            Created::Theirs => {
                let there = fetch_small(
                    &*self.line.objects,
                    &key,
                    (bytes.len() as u64).saturating_mul(2).saturating_add(1024),
                )?
                .ok_or_else(|| another(&key))?;
                let opened = match self.line.key() {
                    Some(k) => seal::open_whole(k, &there).ok().map(|o| o.0),
                    None => Some(there),
                };
                if opened.as_deref() != Some(&plain[..]) {
                    return Err(another(&key));
                }
            }
        }
        self.histories = n;
        Ok(())
    }

    /// A batch of writes from change `first` -- `times`, and their records
    /// one after another, as a primary's stream sends them -- put as
    /// segments of [`PLAIN_MOST`] at most, each one PUT; a write longer
    /// than that alone, in parts. A segment an earlier call could not put
    /// is put first, its bytes as they were. Each write is put at its time,
    /// or the latest before it where its clock stepped back, so the line's
    /// times run in order (crates/fennec-http/src/replication/CLAUDE.md).
    pub fn segment(&mut self, first: u64, times: &[u64], records: &[u8]) -> io::Result<()> {
        self.flush()?;
        if first != self.at.saturating_add(1) {
            return Err(io::Error::other(format!(
                "write {first} given, the line is at {}",
                self.at
            )));
        }
        let writes = archive::batch_writes(times, records)?;
        let mut latest = self.latest();
        let mut seq = first;
        let mut group: Vec<(u64, &[u8])> = Vec::new();
        let mut group_first = seq;
        let mut bytes = 0usize;
        for (time, record) in writes {
            let time = time.max(latest);
            latest = time;
            let n = fennec_core::engine::writes_in(record).unwrap_or(1).max(1);
            let len = record.len().saturating_add(16);
            if !group.is_empty() && (bytes.saturating_add(len) > PLAIN_MOST || len > PLAIN_MOST) {
                self.encode(group_first, &std::mem::take(&mut group))?;
                self.flush()?;
                bytes = 0;
                group_first = seq;
            }
            group.push((time, record));
            bytes = bytes.saturating_add(len);
            seq = seq.saturating_add(n);
            if len > PLAIN_MOST {
                self.encode(group_first, &std::mem::take(&mut group))?;
                self.flush()?;
                bytes = 0;
                group_first = seq;
            }
        }
        if !group.is_empty() {
            self.encode(group_first, &group)?;
            self.flush()?;
        }
        Ok(())
    }

    /// `writes` from `first` encoded as the segment to put next.
    fn encode(&mut self, first: u64, writes: &[(u64, &[u8])]) -> io::Result<()> {
        let binding = self.line.binding(Role::Segment, first, 0, 0);
        let seal = self.line.key().map(|k| (k, &binding));
        let mut checked = self.checked;
        let bytes = archive::segment_whole(seal, writes, &mut checked)?;
        let n: u64 = writes
            .iter()
            .map(|w| fennec_core::engine::writes_in(w.1).unwrap_or(1).max(1))
            .sum();
        let mut records = Vec::new();
        for w in writes {
            records.extend_from_slice(w.1);
        }
        let plain: usize = records
            .len()
            .saturating_add(writes.len().saturating_mul(16));
        self.checked = checked;
        self.pending = Some(Pending {
            name: Name::Segment {
                first,
                gen: self.gen,
            },
            bytes,
            last: first.saturating_add(n).saturating_sub(1),
            latest: writes.last().map_or(self.latest(), |w| w.0),
            times: writes.iter().map(|w| w.0).collect(),
            records,
            large: plain > PLAIN_MOST,
        });
        Ok(())
    }

    /// The segment an earlier call could not put, put: kept, its bytes as
    /// they were, until it lands. Once it has, the writes after [`Self::at`]
    /// are given again.
    pub fn flush(&mut self) -> io::Result<()> {
        let Some(p) = &self.pending else {
            return Ok(());
        };
        let key = p.name.key();
        let len = p.bytes.len() as u64;
        let created = match len > SINGLE_MOST {
            false => self.line.objects.create(&key, &p.bytes)?,
            true => {
                let bytes = &p.bytes;
                self.line
                    .objects
                    .create_with(&key, len, &mut |out| out.write_all(bytes))?
            }
        };
        match created {
            Created::Created | Created::Ours => {}
            // In parts the store keeps no sum: what is there is read back.
            Created::Theirs if p.large => judged_by_bytes(&self.line, &key, &p.bytes)?,
            Created::Theirs => return Err(another(&key)),
        }
        let p = self.pending.take().expect("looked at above");
        self.at = p.last;
        self.shared.latest.fetch_max(p.latest, Ordering::SeqCst);
        if let Some(f) = &self.on_put {
            f(p.last);
        }
        let first = match p.name {
            Name::Segment { first, .. } => first,
            _ => p.last,
        };
        if p.large {
            // Alone: never in a rollup, which holds what one PUT does.
            self.roll()?;
            self.spill.first = p.last.saturating_add(1);
            return Ok(());
        }
        let spilled = self.spill.records.len() + self.spill.times.len() * 16;
        if spilled + p.records.len() + p.times.len() * 16 > PLAIN_MOST {
            self.roll()?;
        }
        if self.spill.times.is_empty() {
            self.spill.first = first;
        }
        self.spill.last = p.last;
        self.spill.times.extend_from_slice(&p.times);
        self.spill.records.extend_from_slice(&p.records);
        Ok(())
    }

    /// The plain bytes of the segments put since the last rollup, which
    /// the writer keeps in memory until it rolls them up: a node's
    /// archiver holds their sum across tenants to a budget, rolling the
    /// largest up early.
    pub fn spilled(&self) -> usize {
        self.spill
            .records
            .len()
            .saturating_add(self.spill.times.len().saturating_mul(16))
    }

    /// The generation it writes.
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// The line it writes.
    pub fn line(&self) -> &Arc<Line> {
        &self.line
    }

    /// Whether a rollup is due: segments put since the last, and `every`
    /// passed since it.
    pub fn roll_due(&self, every: std::time::Duration) -> bool {
        !self.spill.times.is_empty() && self.rolled.elapsed() >= every
    }

    /// The segments put since the last rollup put again as one,
    /// `roll-<first>-<last>.g<g>.log`, sealed as a segment beginning at
    /// `first` is. One whose put fails is let go: the segments it would
    /// cover serve, and are never deleted before prune.
    pub fn roll(&mut self) -> io::Result<()> {
        self.rolled = Instant::now();
        if self.spill.times.is_empty() {
            return Ok(());
        }
        let spill = std::mem::take(&mut self.spill);
        self.spill.first = self.at.saturating_add(1);
        let (first, last) = (spill.first, spill.last);
        let writes = archive::batch_writes(&spill.times, &spill.records)?;
        let binding = self.line.binding(Role::Segment, first, 0, 0);
        let mut checked = false;
        let bytes = archive::segment_whole(
            self.line.key().map(|k| (k, &binding)),
            &writes,
            &mut checked,
        )?;
        let key = Name::Rollup {
            first,
            last,
            gen: self.gen,
        }
        .key();
        match self.line.objects.create(&key, &bytes) {
            Ok(Created::Created | Created::Ours) => self.rollups += 1,
            Ok(Created::Theirs) => return Err(another(&key)),
            Err(_) => self.rollups_dropped += 1,
        }
        Ok(())
    }

    /// What puts images beside the segments, on a thread of its own: an
    /// image's upload never holds the segments up.
    pub fn images(&self) -> Images {
        Images {
            line: Arc::clone(&self.line),
            gen: self.gen,
            shared: Arc::clone(&self.shared),
        }
    }
}

/// A generation's images.
#[derive(Clone)]
pub struct Images {
    line: Arc<Line>,
    gen: u64,
    shared: Arc<Shared>,
}

/// The bytes an image of `plain` bytes takes sealed after a head of
/// `head`: frames of a mebibyte, the last flagged, an empty one where it
/// holds none, each its length, nonce and tag beside it.
pub fn sealed_len(head: usize, plain: u64) -> u64 {
    let frames = plain.div_ceil(seal::FRAME as u64).max(1);
    (head as u64)
        .saturating_add(plain)
        .saturating_add(frames.saturating_mul(32))
}

impl Images {
    /// Images of generation `gen` put by one that holds no writer of it --
    /// `fennec backup` into a line -- none named before `latest`, the
    /// line's latest time as its end reads it.
    pub fn of(line: Arc<Line>, gen: u64, latest: u64) -> Images {
        Images {
            line,
            gen,
            shared: Arc::new(Shared {
                latest: AtomicU64::new(latest),
                timed: AtomicU64::new(0),
                began: Mutex::new(None),
            }),
        }
    }

    /// When the line took its first image: `began` read, or made with
    /// `time` where it is not there.
    fn began(&self, time: u64) -> io::Result<u64> {
        let mut held = self.shared.began.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = *held {
            return Ok(b);
        }
        let parse = |bytes: &[u8]| -> io::Result<u64> {
            std::str::from_utf8(bytes)
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .ok_or_else(|| damaged(names::BEGAN, "is not a time"))
        };
        let b = match fetch_small(&*self.line.objects, names::BEGAN, 64)? {
            Some(bytes) => parse(&bytes)?,
            None => match self
                .line
                .objects
                .create(names::BEGAN, format!("{time}\n").as_bytes())?
            {
                Created::Created | Created::Ours => time,
                Created::Theirs => parse(
                    &fetch_small(&*self.line.objects, names::BEGAN, 64)?
                        .ok_or_else(|| damaged(names::BEGAN, "was there, then was not"))?,
                )?,
            },
        };
        *held = Some(b);
        Ok(b)
    }

    /// A time no image of this writer was named by, the latest write's at
    /// least.
    fn time(&self) -> u64 {
        let want = now_ms().max(self.shared.latest.load(Ordering::SeqCst));
        let mut last = self.shared.timed.load(Ordering::SeqCst);
        loop {
            let time = want.max(last.saturating_add(1));
            match self
                .shared
                .timed
                .compare_exchange(last, time, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return time,
                Err(now) => last = now,
            }
        }
    }

    /// The database at `seq`, `len` bytes `write` writes as they come,
    /// put as `image-<seq>-<time>.g<g>.fennec` -- in parts above 16 MiB,
    /// sealed a frame at a time where the line is -- under a time this
    /// writer never named before: a call after one that failed, whose
    /// upload may have landed, writes a new key, never one a store would
    /// call another's for want of a sum. Its key.
    pub fn image(&self, seq: u64, len: u64, write: &mut Writes<'_>) -> io::Result<String> {
        let time = self.time();
        if time > names::TIME_MOST {
            return Err(io::Error::other(format!(
                "an image's time {time} is past its name's digits"
            )));
        }
        let began = self.began(time)?;
        let key = Name::Image {
            seq,
            time,
            gen: self.gen,
        }
        .key();
        let mut head = Vec::new();
        let mut frames = match self.line.key() {
            Some(k) => Some(seal::begin(
                k,
                &self.line.binding(Role::Image, seq, time, began),
                &mut head,
            )?),
            None => None,
        };
        let total = match frames {
            Some(_) => sealed_len(head.len(), len),
            None => len,
        };
        let created = self.line.objects.create_with(&key, total, &mut |out| {
            archive::written_into(&head, frames.take(), write, out)
        })?;
        match created {
            Created::Created | Created::Ours => Ok(key),
            Created::Theirs => Err(another(&key)),
        }
    }

    /// The generation it puts images of.
    pub fn gen(&self) -> u64 {
        self.gen
    }
}

/// A holder's id, made once a start: the system's randomness.
pub fn holder_id() -> io::Result<Id> {
    fennec_http::crypto::system_random(16)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| io::Error::other("no randomness from the system for a holder's id"))
}
