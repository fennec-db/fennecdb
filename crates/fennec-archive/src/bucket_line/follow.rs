//! A line followed from a primary's stream, and a backup's image put into
//! one: `fennec archive <primary> s3://…` and `fennec backup <primary>
//! s3://…` (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! The archiver is a **standby generation**: it claims the line once the
//! newest generation is over -- its `.end`, or a slot taken for the next --
//! or its holder was silent 1.1 leases, and it never asks a holder to hand
//! over ([`Fence::ask`] is never called here): two archivers restarted by
//! their supervisors, each asking as it starts, would hand the line back
//! and forth. Holding, it puts `.start` at the line's end as its claim read
//! it, follows the primary from there, puts what came as a segment every
//! [`Archiving::put_every`] -- never a write before the lease is seen held
//! -- rolls the segments up every ten minutes, and takes an image of the
//! primary on a stream beside it every [`Archiving::image_every`], letting
//! go after each of what [`Archiving::keep`] no longer needs. Asked to hand
//! over -- a server starting from the line -- it puts its last segment and
//! its `.end`, and waits again; stopped, it does the same, so the next
//! claim waits out no lease.

use super::fence::{Fence, Options, Status};
use super::names::{self, Name};
use super::read::{line_end, View};
use super::records::{End, Kind, Start};
use super::root::SETTLED;
use super::writer::{self, Images, LineWriter};
use super::{damaged, fetch_small, Line, Timings, PLAIN_MOST};
use crate::archive;
use crate::seal::{self, Role};
use fennec_core::history::History;
use fennec_http::replication::{Message, Upstream};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// How often the writes put are rolled up.
pub const ROLL_EVERY: Duration = Duration::from_secs(600);
/// The most a generation's `.end` is given to be put.
const ENDING: Duration = Duration::from_secs(10);
/// The most a history object may be.
const HISTORY_MOST: u64 = 1 << 20;
/// How often a wait the store's errors hold up is said, as a server's
/// start says its own.
const SAY_EVERY: Duration = Duration::from_secs(10);

/// How an archiver follows its line.
#[derive(Clone, Debug)]
pub struct Archiving {
    /// The fence's timings: [`Timings::SERVER`] but in a test.
    pub timings: Timings,
    /// How long the writes received wait before they are put as a segment.
    pub put_every: Duration,
    /// How often an image of the primary is put beside the segments.
    pub image_every: Duration,
    /// What no restore within it needs let go of, after each image.
    pub keep: Option<Duration>,
    /// Who claims, as a generation's claim says it.
    pub host: String,
    pub version: String,
}

/// What the stream follows, for the images beside it: the line's
/// history's id, and the latest change received on it.
type Followed = Mutex<(u64, u64)>;

fn note(followed: &Followed, history: &History, at: u64) {
    *followed.lock().unwrap_or_else(|e| e.into_inner()) = (history.current(), at);
}

/// How a generation held by the archiver ended.
enum Held {
    Stopped,
    HandedOver,
    Lost(u64),
}

/// The history the line's objects are on: its newest history object of a
/// generation that began, the history a restore takes; none on a line
/// that took no write.
pub fn line_history(line: &Line, view: &View) -> io::Result<History> {
    let mut all: Vec<(Name, String)> = Vec::new();
    let mut bad = None;
    line.objects.list(names::HISTORIES, "", &mut |k, _| {
        match Name::parse(k) {
            Some(n @ Name::History { .. }) => all.push((n, k.to_string())),
            _ => bad = Some(k.to_string()),
        }
        bad.is_none()
    })?;
    if let Some(k) = bad {
        return Err(damaged(&k, "names nothing of a line"));
    }
    // Newest first, the first of a generation on the chain taken: the
    // chain is fetched only as far down as that generation.
    all.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut newest = None;
    for (n, key) in all {
        if view.range(n.gen().unwrap_or(0))?.is_some() {
            newest = Some(key);
            break;
        }
    }
    let Some(key) = newest else {
        return Ok(History::default());
    };
    let bytes = fetch_small(&*line.objects, &key, HISTORY_MOST)?
        .ok_or_else(|| damaged(&key, "was listed, then was not there"))?;
    let plain = match line.key() {
        Some(k) => {
            let (plain, bound) = seal::open_whole(k, &bytes).map_err(|e| damaged(&key, e))?;
            if bound != Some(line.binding(Role::History, 0, 0, 0)) {
                return Err(damaged(&key, "sealed as another line's or file's"));
            }
            plain
        }
        None => bytes,
    };
    History::decode(&plain).map_err(|e| damaged(&key, e))
}

/// Follows `upstream` into `line` until `stop` is set, as a standby
/// generation: waiting while another holds the line, holding it once that
/// one is over or silent, and waiting again once handed over or lost.
pub fn follow(
    line: Arc<Line>,
    upstream: &Upstream,
    a: &Archiving,
    stop: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<()> {
    let upstream = upstream.clone().archiving();
    let options = Options {
        kind: Kind::Archiver,
        host: a.host.clone(),
        version: a.version.clone(),
    };
    let mut fence = Fence::start(Arc::clone(&line), a.timings, options.clone())?;
    let mut said = None;
    // When a wait's error was said last: at once the first time, then
    // every [`SAY_EVERY`] while the store goes on failing the fence.
    let mut failed_said: Option<Instant> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            fence.stop();
            return Ok(());
        }
        match fence.wait(a.timings.poll(), |s| {
            matches!(s, Status::Holding { .. } | Status::Lost { .. })
        }) {
            Status::Holding {
                gen,
                end,
                time,
                after,
                ..
            } => {
                said = None;
                let at = (gen, end, time, after);
                match hold(&line, &fence, at, &upstream, a, stop, report)? {
                    Held::Stopped => return Ok(()),
                    // The same fence watches the next claim, and takes the
                    // line back where none comes.
                    Held::HandedOver => report(&format!(
                        "handed generation {gen} over: waiting as a standby"
                    )),
                    Held::Lost(by) => {
                        report(&format!(
                            "generation {by} holds the line: waiting as a standby"
                        ));
                        fence = Fence::start(Arc::clone(&line), a.timings, options.clone())?;
                    }
                }
            }
            Status::Lost { by } => {
                report(&format!(
                    "generation {by} holds the line: waiting as a standby"
                ));
                fence = Fence::start(Arc::clone(&line), a.timings, options.clone())?;
            }
            Status::Waiting { gen, .. } if said != Some(gen) => {
                said = Some(gen);
                report(&format!(
                    "generation {gen} holds the line: waiting as a standby, asking nothing"
                ));
            }
            waiting => {
                if failed_said.is_none_or(|s| s.elapsed() >= SAY_EVERY) {
                    if let Some(e) = fence.failing(SAY_EVERY) {
                        report(&format!("{}; the last try failed: {e}", waits_on(&waiting)));
                        failed_said = Some(Instant::now());
                    }
                }
            }
        }
    }
}

/// What a fence in `status` is doing while the store fails it, in the
/// words of a log.
fn waits_on(status: &Status) -> String {
    match status {
        Status::Starting => "reading the line's generations".to_string(),
        Status::Waiting { gen, .. } => format!("generation {gen} holds the line: waiting"),
        Status::Claimed { gen } => format!("claimed generation {gen}: reading the line's end"),
        Status::Holding { gen, .. } => format!("holding generation {gen}"),
        Status::Wanted { gen } => format!("handing generation {gen} over"),
        Status::HandedOver { gen } => {
            format!("handed generation {gen} over: watching for the next claim")
        }
        Status::Lost { by } => format!("generation {by} holds the line"),
        Status::Ended => "ending".to_string(),
    }
}

/// The writes received and not yet put: from `first`, the next due at
/// `next`, since `since`.
struct Waiting {
    first: u64,
    next: u64,
    times: Vec<u64>,
    records: Vec<u8>,
    since: Instant,
}

impl Waiting {
    fn new(at: u64) -> Waiting {
        Waiting {
            first: at.saturating_add(1),
            next: at.saturating_add(1),
            times: Vec::new(),
            records: Vec::new(),
            since: Instant::now(),
        }
    }
}

/// The writes waiting cut to those after `at`: a segment an earlier put
/// could not put landed since, and the writer goes on after it.
fn trim(waiting: &mut Waiting, at: u64) -> io::Result<()> {
    if at < waiting.first {
        return Ok(());
    }
    let (mut seq, mut times, mut bytes) = (waiting.first, 0usize, 0usize);
    for (_, record) in archive::batch_writes(&waiting.times, &waiting.records)? {
        if seq > at {
            break;
        }
        seq = seq.saturating_add(fennec_core::engine::writes_in(record).unwrap_or(1).max(1));
        times += 1;
        bytes += record.len();
    }
    waiting.times.drain(..times);
    waiting.records.drain(..bytes);
    waiting.first = seq;
    Ok(())
}

/// Whether the fence's lease holds, waited for while a renewal is late, a
/// lease and a tenth at most: past that, or the line lost, the archiver
/// puts nothing more. Asked to hand over, the last segment is put while
/// the lease lasts.
fn leased(fence: &Fence, t: &Timings, stop: &AtomicBool) -> Result<(), Held> {
    let began = Instant::now();
    loop {
        match fence.status() {
            Status::Lost { by } => return Err(Held::Lost(by)),
            Status::Wanted { .. } if !fence.lease_left().is_zero() => return Ok(()),
            _ if fence.reads_open() => return Ok(()),
            _ if began.elapsed() > t.wait() || stop.load(Ordering::SeqCst) => {
                return Err(Held::Lost(0))
            }
            _ => std::thread::sleep(t.poll().min(Duration::from_millis(100))),
        }
    }
}

/// The writes waiting put, once the lease is seen held.
fn put(
    w: &mut LineWriter,
    waiting: &mut Waiting,
    fence: &Fence,
    t: &Timings,
    stop: &AtomicBool,
) -> Result<(), Result<Held, io::Error>> {
    if waiting.times.is_empty() {
        return Ok(());
    }
    leased(fence, t, stop).map_err(Ok)?;
    w.flush().map_err(Err)?;
    trim(waiting, w.at()).map_err(Err)?;
    if waiting.times.is_empty() {
        return Ok(());
    }
    w.segment(waiting.first, &waiting.times, &waiting.records)
        .map_err(Err)?;
    *waiting = Waiting::new(w.at());
    if w.roll_due(ROLL_EVERY) {
        w.roll().map_err(Err)?;
    }
    Ok(())
}

/// Generation `gen` held from the line's end `end` at `time`, its `.start`
/// after the head `after` the same read found: the primary followed into
/// it until stopped, handed over or lost.
fn hold(
    line: &Arc<Line>,
    fence: &Fence,
    (gen, end, time, after): (u64, u64, u64, u64),
    upstream: &Upstream,
    a: &Archiving,
    stop: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<Held> {
    let view = View::read(line)?;
    let mut history = line_history(line, &view.below(gen))?;
    let start = Start {
        change: end,
        time,
        history: history.current(),
        after,
    };
    let mut w = LineWriter::begin(Arc::clone(line), gen, start, &history)?;
    if let Some(e) = w.unswept() {
        writer::say_swept(Err(e), report);
    }
    w.on_put(fence.putting());
    let images = w.images();
    let imaged = line.objects.first(names::IMAGES)?.is_some();
    report(&format!(
        "holding generation {gen} of the line from change {end}"
    ));
    let beside = AtomicBool::new(false);
    let followed: Followed = Mutex::new((history.current(), w.at()));
    let held = std::thread::scope(|s| {
        s.spawn(|| {
            images_beside(
                line, &images, &followed, fence, upstream, a, stop, &beside, report,
            )
        });
        let held = stream(
            &mut w,
            &mut history,
            &followed,
            !imaged,
            fence,
            upstream,
            a,
            stop,
            report,
        );
        beside.store(true, Ordering::SeqCst);
        held
    });
    match held {
        Ok(Held::Stopped) => {
            let end = End {
                change: w.at(),
                time: w.latest(),
            };
            fence.end(end, ENDING)?;
            report(&format!("generation {gen} ended at change {}", w.at()));
            Ok(Held::Stopped)
        }
        Ok(Held::HandedOver) => {
            let end = End {
                change: w.at(),
                time: w.latest(),
            };
            fence.hand_over(end, ENDING)?;
            Ok(Held::HandedOver)
        }
        Ok(lost) => Ok(lost),
        // What the archiver cannot go on with ends the generation where it
        // stands, so a next start takes the line at once.
        Err(e) => {
            let end = End {
                change: w.at(),
                time: w.latest(),
            };
            let _ = fence.end(end, ENDING);
            Err(e)
        }
    }
}

/// The primary's streams into `w`, one after another until stopped,
/// handed over or lost; a stream that ends is opened again.
#[allow(clippy::too_many_arguments)]
fn stream(
    w: &mut LineWriter,
    history: &mut History,
    followed: &Followed,
    mut image: bool,
    fence: &Fence,
    upstream: &Upstream,
    a: &Archiving,
    stop: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<Held> {
    let mut pause = Duration::from_millis(100);
    let mut waiting = Waiting::new(w.at());
    loop {
        let session = session(
            w,
            history,
            followed,
            &mut image,
            &mut waiting,
            fence,
            upstream,
            a,
            stop,
        );
        let failed = match session {
            Ok(held) => {
                // Put before the generation ends or is handed over.
                if matches!(held, Held::Stopped | Held::HandedOver) {
                    match put(w, &mut waiting, fence, &a.timings, stop) {
                        Err(Err(e)) => return Err(e),
                        Err(Ok(h)) => return Ok(h),
                        Ok(()) => {}
                    }
                }
                return Ok(held);
            }
            Err(e) => e,
        };
        if failed.kind() == io::ErrorKind::InvalidData {
            return Err(failed);
        }
        if stop.load(Ordering::SeqCst) {
            return match put(w, &mut waiting, fence, &a.timings, stop) {
                Err(Err(e)) => Err(e),
                Err(Ok(h)) => Ok(h),
                Ok(()) => Ok(Held::Stopped),
            };
        }
        report(&format!("{failed}; connecting again"));
        // What came before the stream ended is put meanwhile.
        match put(w, &mut waiting, fence, &a.timings, stop) {
            Err(Err(e)) => return Err(e),
            Err(Ok(h)) => return Ok(h),
            Ok(()) => {}
        }
        let until = Instant::now() + pause;
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        pause = (pause * 2).min(Duration::from_secs(5));
    }
}

/// One stream of the primary's: its hello -- an image put where it brings
/// one, refused where it is of a history that does not lead from the
/// line's end -- then its writes, put every [`Archiving::put_every`].
#[allow(clippy::too_many_arguments)]
fn session(
    w: &mut LineWriter,
    history: &mut History,
    followed: &Followed,
    image: &mut bool,
    waiting: &mut Waiting,
    fence: &Fence,
    upstream: &Upstream,
    a: &Archiving,
    stop: &AtomicBool,
) -> io::Result<Held> {
    // A restart takes what waits first: the stream goes on after it.
    match put(w, waiting, fence, &a.timings, stop) {
        Err(Err(e)) => return Err(e),
        Err(Ok(h)) => return Ok(h),
        Ok(()) => {}
    }
    let mut rx = upstream.open(w.at(), history.current(), *image)?;
    let Message::Hello {
        image: brings,
        seq,
        lineage,
        ..
    } = rx.receive()?
    else {
        return Err(io::Error::other("the primary did not say hello"));
    };
    let theirs = History {
        lineage,
        following: false,
    };
    if brings {
        let Message::Image(len) = rx.receive()? else {
            return Err(io::Error::other("the primary promised an image"));
        };
        let at = w.at();
        if at > 0 && seq <= at && !theirs.continues(history.current(), at, seq) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the primary is at change {seq} on a history that does not lead from the \
                     line's change {at}: it was restored to an earlier moment, or is another \
                     database. Its writes would land among those the line holds; archive it \
                     under a prefix of its own"
                ),
            ));
        }
        if seq < at {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the primary is at change {seq}, behind the line's change {at}"),
            ));
        }
        if let Err(h) = leased(fence, &a.timings, stop) {
            return Ok(h);
        }
        w.images()
            .image(seq, len, &mut |out| rx.take_image(len, out))?;
        if theirs.lineage != history.lineage {
            w.history(&theirs)?;
            *history = theirs;
        }
        w.imaged(seq)?;
        *waiting = Waiting::new(w.at());
        *image = false;
    } else {
        if seq != w.at() {
            return Err(io::Error::other("the primary started somewhere else"));
        }
        if theirs.lineage != history.lineage {
            w.history(&theirs)?;
            *history = theirs;
        }
    }
    note(followed, history, w.at());
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(Held::Stopped);
        }
        match fence.status() {
            Status::Wanted { .. } => return Ok(Held::HandedOver),
            Status::Lost { by } => return Ok(Held::Lost(by)),
            _ => {}
        }
        match rx.receive()? {
            Message::Writes {
                first,
                times,
                records,
            } => {
                if first != waiting.next {
                    return Err(io::Error::other(format!(
                        "the primary sent change {first} where {} was next",
                        waiting.next
                    )));
                }
                let mut n = 0u64;
                for (_, record) in archive::batch_writes(&times, &records)? {
                    n = n
                        .saturating_add(fennec_core::engine::writes_in(record).unwrap_or(1).max(1));
                }
                waiting.next = first.saturating_add(n);
                if waiting.times.is_empty() {
                    waiting.since = Instant::now();
                }
                waiting.times.extend_from_slice(&times);
                waiting.records.extend_from_slice(&records);
                fence.note_landed(waiting.next.saturating_sub(1));
                note(followed, history, waiting.next.saturating_sub(1));
            }
            Message::Alive { .. } => {}
            Message::End(why) => return Err(io::Error::other(why)),
            _ => return Err(io::Error::other("the primary sent a message it should not")),
        }
        if waiting.since.elapsed() >= a.put_every || waiting.records.len() >= PLAIN_MOST {
            match put(w, waiting, fence, &a.timings, stop) {
                Err(Err(e)) => return Err(e),
                Err(Ok(h)) => return Ok(h),
                Ok(()) => {}
            }
        }
    }
}

/// An image of the primary put every [`Archiving::image_every`] while the
/// generation is held, each on a stream of its own that brings the image
/// alone, and what `keep` no longer needs let go of after it. An image is
/// put only where its history leads from what the stream `followed`, as
/// read before it was asked for: a connection of its own, it may reach
/// another database at the primary's address, or one restored to an
/// earlier moment, while the stream stays on the one the line holds --
/// put, that image was the newest a restore to the end starts from.
#[allow(clippy::too_many_arguments)]
fn images_beside(
    line: &Line,
    images: &Images,
    followed: &Followed,
    fence: &Fence,
    upstream: &Upstream,
    a: &Archiving,
    stop: &AtomicBool,
    ended: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) {
    let mut due = Instant::now() + a.image_every;
    // The uploads earlier generations left swept again once none of their
    // requests can land, `SETTLED` after the claim -- counted from here,
    // later: a begin that passed its fence before the claim and landed
    // after the writer's first sweep left one no sweep would see before the
    // next generation's (an outside review, 20 December 2026).
    let mut sweep = Some(Instant::now() + SETTLED);
    while !stop.load(Ordering::SeqCst) && !ended.load(Ordering::SeqCst) {
        if sweep.is_some_and(|at| Instant::now() >= at) {
            sweep = None;
            writer::say_swept(writer::sweep(&*line.objects, images.gen()), report);
        }
        if Instant::now() < due {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if !fence.reads_open() {
            due = Instant::now() + a.timings.poll();
            continue;
        }
        let took = (|| -> io::Result<u64> {
            // Read first: a write received after the image was taken is
            // one the image need not hold.
            let (id, at) = *followed.lock().unwrap_or_else(|e| e.into_inner());
            let mut rx = upstream.open(0, 0, true)?;
            let Message::Hello {
                image: true,
                seq,
                lineage,
                ..
            } = rx.receive()?
            else {
                return Err(io::Error::other("the primary sent no image"));
            };
            let theirs = History {
                lineage,
                following: false,
            };
            if !theirs.continues(id, at, seq) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "the primary is at change {seq} on a history that does not lead from \
                         the line's change {at}, which the stream follows: another database, \
                         or one restored to an earlier moment, answered at its address, and \
                         its image is not put"
                    ),
                ));
            }
            let Message::Image(len) = rx.receive()? else {
                return Err(io::Error::other("the primary promised an image"));
            };
            images.image(seq, len, &mut |out| rx.take_image(len, out))?;
            Ok(seq)
        })();
        match took {
            Ok(seq) => {
                report(&format!("image at change {seq}"));
                due = Instant::now() + a.image_every;
                if let Some(keep) = a.keep {
                    let keep = u64::try_from(keep.as_millis()).unwrap_or(u64::MAX);
                    match super::prune::prune(line, keep, now_ms()) {
                        Ok(p) => report(&format!(
                            "let go of {} images and {} segments",
                            p.images, p.writes
                        )),
                        Err(e) => report(&format!("prune: {e}")),
                    }
                }
            }
            Err(e) => {
                report(&format!("image: {e}; trying again in a minute"));
                due = Instant::now() + Duration::from_secs(60);
            }
        }
    }
}

/// What [`backup_image`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backed {
    pub gen: u64,
    pub key: String,
}

/// A backup's image at `seq` of history `lineage`, `len` bytes `write`
/// writes as they come, put into the line as a base image a restore may
/// start from: under the newest generation that began, where its range
/// holds `seq` and the image's history leads from the line's end; on a
/// line no generation began, under a generation of its own claimed for
/// it and ended at `seq` at once, so the next claim takes the line there.
pub fn backup_image(
    line: Arc<Line>,
    seq: u64,
    lineage: Vec<(u64, u64)>,
    len: u64,
    write: &mut archive::Writes<'_>,
    options: Options,
) -> io::Result<Backed> {
    let theirs = History {
        lineage,
        following: false,
    };
    let view = View::read(&line)?;
    if let Some(gen) = view.head() {
        let (from, _) = view.range(gen)?.unwrap_or((0, None));
        let history = line_history(&line, &view)?;
        let (end, latest) = line_end(&line, &view)?;
        if seq < from {
            return Err(io::Error::other(format!(
                "the primary is at change {seq}, before generation {gen}'s start at {from}: \
                 an image there is no restore's"
            )));
        }
        let at = end.min(seq);
        if !theirs.continues(history.current(), at, seq) {
            return Err(io::Error::other(format!(
                "the primary is at change {seq} on a history that does not lead from the \
                 line's change {end}: back it up under a prefix of its own"
            )));
        }
        let key = Images::of(Arc::clone(&line), gen, latest).image(seq, len, write)?;
        return Ok(Backed { gen, key });
    }
    if !view.gens.is_empty() {
        return Err(io::Error::other(
            "a generation of the line is claimed and has not begun: a holder is starting; \
             back up again in a moment",
        ));
    }
    let t = Timings::SERVER;
    let fence = Fence::start(Arc::clone(&line), t, options)?;
    let status = fence.wait(t.wait(), |s| {
        matches!(
            s,
            Status::Holding { .. } | Status::Waiting { .. } | Status::Lost { .. }
        )
    });
    let Status::Holding {
        gen,
        end,
        time,
        after,
        ..
    } = status
    else {
        let failed = fence.failing(t.wait());
        fence.stop();
        return Err(match (&status, failed) {
            (Status::Starting | Status::Claimed { .. }, Some(e)) => io::Error::other(format!(
                "{} for {} s; the last try failed: {e}",
                waits_on(&status),
                t.wait().as_secs()
            )),
            _ => io::Error::other(
                "another writer claimed the line as the backup began: back up again in a moment",
            ),
        });
    };
    let start = Start {
        change: end,
        time,
        history: theirs.current(),
        after,
    };
    let done = (|| -> io::Result<Backed> {
        let mut w = LineWriter::begin(Arc::clone(&line), gen, start, &theirs)?;
        let key = w.images().image(seq, len, write)?;
        w.imaged(seq)?;
        let time = match Name::parse(&key) {
            Some(Name::Image { time, .. }) => time,
            _ => now_ms(),
        };
        fence.end(End { change: seq, time }, ENDING)?;
        Ok(Backed { gen, key })
    })();
    if done.is_err() {
        fence.stop();
    }
    done
}

/// [`backup_image`] of the image `taking` brings (`fennec backup <primary>
/// s3://…`).
pub fn backup_into_line(
    line: Arc<Line>,
    taking: archive::Taking,
    options: Options,
) -> io::Result<Backed> {
    let archive::Taking {
        mut rx,
        seq,
        lineage,
        len,
    } = taking;
    backup_image(
        line,
        seq,
        lineage,
        len,
        &mut |out| rx.take_image(len, out),
        options,
    )
}

/// What a claim names its holder's machine by: `HOSTNAME` (`COMPUTERNAME`
/// on Windows) as a label takes it -- letters, digits and `._-+:`, 64 at
/// the most -- or `fennec` where neither is one.
pub fn host_label() -> String {
    let named = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default();
    let label: String = named
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-+:".contains(*c))
        .take(super::records::LABEL_MOST)
        .collect();
    match label.is_empty() {
        true => "fennec".into(),
        false => label,
    }
}
