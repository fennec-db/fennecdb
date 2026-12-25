//! The fence: at most one generation of a line takes writes at any moment,
//! by the clocks' rates alone (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! The holder of generation `g` holds its claim `gen/<g>.claim` as slot 0
//! and takes slot `n + 1` every renewal by creating `lease/<g>/<…>`; its lease
//! runs to the first send of the newest slot it took plus the lease's
//! length, on the boot clock (`lease::Moment`). A candidate finds the
//! newest slot and, once 1.1 leases passed by its own boot clock since it
//! first saw it, takes the next itself, for `g + 1`: created, the holder's
//! lease ran out before, and its next renewal meets that slot; refused, it
//! reads whose it is. No slot of a generation that may live is deleted, nor
//! any claim, so a candidate working from a view however old creates only
//! a number the holder never reached. A renewal and a takeover race for one
//! create-only key: one compare-and-swap with `If-None-Match` alone.
//!
//! A create the store answers with an error -- a throttling past the
//! client's patience among them, which R2 gives concurrent creates of one
//! key -- is neither taken nor ours ([`Judged::Again`]): it is sent again,
//! from its first send's moment, and the 412 or 200 that follows read.
//!
//! Every error a store answers the protocol with -- a listing refused, a
//! create or a `HEAD` that failed -- is kept with its moment before the
//! thread sleeps a poll and tries again ([`Fence::failing`]): a server
//! that waits says what on, where a fence that swallowed them left a
//! start waiting on an unreadable `gen/` for minutes, its log saying only
//! that it read the line's generations.
//!
//! The transitions -- which slot is next, what a refused create means,
//! when a candidate may take a slot, when the fence's end moves -- are
//! [`Lease`], [`Watch`] and [`Lag`], pure functions of the state, an answer
//! and a moment, tested here; [`Fence`] runs them on a thread of their own
//! against a bucket, and holds the moments the server's fence reads.

use super::names::Name;
use super::read::{line_end, View};
use super::records::{Claim, End, Id, Kind, Slot, Want};
use super::writer::{holder_id, put_record};
use super::{fetch_small, judged, Judged, Line, Timings};
use fennec_http::lease::Moment;
use fennec_http::objects::Objects;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A moment as an atomic holds it: nanoseconds on the boot clock, its
/// field read. A request reads one ([`Fence::writes_open`]); built for size,
/// `Moment::from_ms(0).until(m).as_nanos()` kept a `Duration`'s division by
/// 10^9 and its multiplication back, 13 instructions a check.
fn raw(m: Moment) -> u64 {
    m.nanos()
}

fn moment(raw: u64) -> Moment {
    Moment::from_nanos(raw)
}

/// A holder's lease on its generation: the newest slot it took and that
/// slot's first send, and the first send of the one it is taking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lease {
    pub gen: u64,
    pub slot: u64,
    pub sent: Moment,
    pub next: Option<Moment>,
}

/// What a renewal's answer did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Renewed {
    /// The slot is the holder's: the lease runs from its first send.
    Took,
    /// Another took it: the line is lost.
    Lost,
    /// Not known: sent again, from its first send.
    Again,
}

impl Lease {
    /// The lease of a claim first sent at `sent`: the claim is slot 0.
    pub(crate) fn claimed(gen: u64, sent: Moment) -> Lease {
        Lease {
            gen,
            slot: 0,
            sent,
            next: None,
        }
    }

    /// Where it ends: the newest slot's first send and a lease.
    pub(crate) fn end(&self, t: &Timings) -> Moment {
        self.sent.after(t.valid)
    }

    /// Whether a slot is to be sent: a renewal after the newest slot's
    /// send, or one not yet known to have landed.
    pub(crate) fn due(&self, now: Moment, t: &Timings) -> bool {
        self.next.is_some() || now >= self.sent.after(t.renew)
    }

    /// The slot to send now, and its first send noted: a send that timed
    /// out and was sent again counts from its first, when it may have
    /// landed.
    pub(crate) fn sending(&mut self, now: Moment) -> u64 {
        self.next.get_or_insert(now);
        self.slot.saturating_add(1)
    }

    pub(crate) fn answered(&mut self, j: Judged) -> Renewed {
        match j {
            Judged::Won => {
                self.slot = self.slot.saturating_add(1);
                self.sent = self.next.take().unwrap_or(self.sent);
                Renewed::Took
            }
            Judged::Taken => Renewed::Lost,
            Judged::Again => Renewed::Again,
        }
    }
}

/// A candidate's watch of a generation's slots: the newest it saw, and
/// when it first saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Watch {
    pub gen: u64,
    pub slot: u64,
    pub since: Moment,
}

/// What a candidate does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// The generation is over: claim the next.
    Claim,
    /// Watch on.
    Watch,
}

impl Watch {
    pub(crate) fn new(gen: u64, slot: u64, now: Moment) -> Watch {
        Watch {
            gen,
            slot,
            since: now,
        }
    }

    /// A slot seen: a newer one starts the wait again.
    pub(crate) fn saw(&mut self, slot: u64, now: Moment) {
        if slot > self.slot {
            self.slot = slot;
            self.since = now;
        }
    }

    /// Whether the holder's lease ran out by now: 1.1 leases since the
    /// newest slot was first seen, whatever the polls between answered.
    pub(crate) fn may_take(&self, now: Moment, t: &Timings) -> bool {
        now >= self.since.after(t.wait())
    }

    /// The slot a candidate takes.
    pub(crate) fn taking(&self) -> u64 {
        self.slot.saturating_add(1)
    }

    /// A slot read -- one taken before this candidate's take, or one seen
    /// newer: taken for the next generation it ends this one, whoever took
    /// it; the holder's, the watch goes on from it.
    pub(crate) fn read(&mut self, n: u64, slot: &Slot, now: Moment) -> Next {
        if slot.taken_for == Some(self.gen.saturating_add(1)) {
            return Next::Claim;
        }
        self.saw(n, now);
        Next::Watch
    }
}

/// The archive's lag: the newest change landed each tick and when, until
/// the archive put it through. Its end is the oldest still unput plus the
/// lag, or a lag from now where none is: it moves later only as a tick
/// comes or a put returns, so a stalled thread closes the fence on time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lag {
    notes: VecDeque<(u64, Moment)>,
}

impl Lag {
    /// A tick at `now`: `landed` is the newest change the database holds,
    /// `put` the last the bucket does.
    pub(crate) fn note(&mut self, landed: u64, put: u64, now: Moment) {
        if landed > put && self.notes.back().is_none_or(|n| landed > n.0) {
            self.notes.push_back((landed, now));
        }
        while self.notes.front().is_some_and(|n| n.0 <= put) {
            self.notes.pop_front();
        }
    }

    pub(crate) fn end(&self, now: Moment, t: &Timings) -> Moment {
        self.notes.front().map_or(now, |n| n.1).after(t.lag)
    }
}

/// Who a fence claims as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub kind: Kind,
    pub host: String,
    pub version: String,
}

/// How a generation came to be held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// The line's first.
    First,
    /// The one before was over: its `.end`, or a slot taken for this one.
    Over,
    /// Its holder handed over.
    HandedOver,
    /// Its holder was silent 1.1 leases.
    Silent,
    /// This fence handed over and no one took the line.
    TookBack,
}

/// Where a fence stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    /// A holder of `gen` may live: watched, asked to hand over or not.
    Waiting {
        gen: u64,
        asked: bool,
    },
    /// `gen` claimed, the line's end not read yet.
    Claimed {
        gen: u64,
    },
    /// `gen` held: its writes begin after `end`, none archived before
    /// `time` -- the line's end as the claim read it -- and its `.start`
    /// names `after`, the head of the chain that same read found (0 on a
    /// line none began).
    Holding {
        gen: u64,
        end: u64,
        time: u64,
        after: u64,
        how: How,
    },
    /// Asked to hand over: writes and reads closed until the server puts
    /// its last segment and [`Fence::hand_over`].
    Wanted {
        gen: u64,
    },
    /// Handed over at its `.end`: the next claim watched for.
    HandedOver {
        gen: u64,
    },
    /// Generation `by` holds the line: closed for good.
    Lost {
        by: u64,
    },
    /// Ended by [`Fence::end`].
    Ended,
}

struct Shared {
    status: Mutex<Status>,
    changed: Condvar,
    lease_end: AtomicU64,
    lag_end: AtomicU64,
    /// Set from a want on: writes and reads closed whatever the moments.
    closed: AtomicBool,
    landed: AtomicU64,
    put: AtomicU64,
    asked: AtomicBool,
    /// An `.end` to put, and whether the fence ends after it.
    ending: Mutex<Option<(End, bool)>>,
    ended: Mutex<Option<io::Result<()>>>,
    stop: AtomicBool,
    /// The last error a store answered the protocol with, and when.
    failed: Mutex<Option<(String, Moment)>>,
}

impl Shared {
    /// `e` kept as what the fence waits on: the client's errors are
    /// scrubbed of secrets, so it may be said as it is.
    fn fail(&self, e: &io::Error) {
        *lock(&self.failed) = Some((e.to_string(), Moment::now()));
    }

    /// `r`'s value, its error kept.
    fn kept<T>(&self, r: io::Result<T>) -> Option<T> {
        r.map_err(|e| self.fail(&e)).ok()
    }

    fn set(&self, s: Status) {
        let mut held = lock(&self.status);
        if *held != s {
            *held = s;
            self.changed.notify_all();
        }
    }

    /// Waits `d`, or until something is asked of the fence.
    fn sleep(&self, d: Duration) {
        let held = lock(&self.status);
        if self.stop.load(Ordering::SeqCst) || lock(&self.ending).is_some() {
            return;
        }
        let _ = self.changed.wait_timeout(held, d);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// A line's fence, run on threads of its own: the protocol's, and a tick's
/// that notes the lag and touches no bucket.
pub struct Fence {
    shared: Arc<Shared>,
    me: Id,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// One create of a fence's key, judged: an error kept.
fn take_once(sh: &Shared, objects: &dyn Objects, key: &str, body: &[u8]) -> Judged {
    let answer = objects.create(key, body);
    if let Err(e) = &answer {
        sh.fail(e);
    }
    judged(&answer)
}

/// A create of `key` sent until it is won or taken, or `within` passed
/// since the first send: [`Judged::Again`] then. What a renewal and a
/// takeover race for.
pub fn take(objects: &dyn Objects, key: &str, body: &[u8], within: Duration) -> Judged {
    let start = Instant::now();
    loop {
        match judged(&objects.create(key, body)) {
            Judged::Again if start.elapsed() < within => {
                std::thread::sleep(Duration::from_millis(1))
            }
            j => return j,
        }
    }
}

/// The newest slot of `gen` and what it says: slot 0, the claim, where
/// none was taken.
fn newest_slot(objects: &dyn Objects, gen: u64) -> io::Result<(u64, Option<Slot>)> {
    let prefix = format!("{}{gen:010}/", super::names::LEASES);
    let Some(key) = objects.first(&prefix)? else {
        return Ok((0, None));
    };
    let n = match Name::parse(&key) {
        Some(Name::Slot { gen: g, n }) if g == gen => n,
        _ => return Err(super::damaged(&key, "names no slot of its generation")),
    };
    Ok((n, read_slot(objects, gen, n)?))
}

fn read_slot(objects: &dyn Objects, gen: u64, n: u64) -> io::Result<Option<Slot>> {
    let key = Name::Slot { gen, n }.key();
    match fetch_small(objects, &key, super::records::RECORD_MOST as u64)? {
        Some(b) => Slot::parse(&b)
            .map(Some)
            .map_err(|e| super::damaged(&key, e)),
        None => Ok(None),
    }
}

/// Refuses a key the line does not open with before anything of it is
/// claimed, by its newest `.start`, the one record every reader begins at.
/// A claim is made before the line's end is read, so a writer given another
/// key claimed a generation, read that end again and again with no way on,
/// and the writer with the right key waited behind it as a standby. What a
/// failing store answers, and a listing refused, are left to the protocol,
/// which asks again and says why it waits.
fn opens(line: &Line) -> io::Result<()> {
    if line.key().is_none() {
        return Ok(());
    }
    let Ok(view) = View::read(line) else {
        return Ok(());
    };
    match view.newest_start() {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(io::Error::new(
            e.kind(),
            format!(
                "the line does not open with the key given, and nothing of it was claimed: {e}"
            ),
        )),
        _ => Ok(()),
    }
}

/// Where the protocol's thread stands.
enum Step {
    Look,
    Watch(Watch, bool),
    Claim {
        gen: u64,
        sent: Option<Moment>,
        how: How,
    },
    Hold {
        lease: Lease,
        how: How,
        looked: Moment,
        end: bool,
    },
    HandedOver {
        gen: u64,
        since: Moment,
    },
    Lost(u64),
    Done,
}

impl Fence {
    /// The fence of `line`, started: its generations read, then a claim of
    /// the next where the newest is over, or a watch of its holder as a
    /// candidate -- asking it nothing until [`Self::ask`]. A key the line
    /// does not open with is refused before either ([`opens`]).
    pub fn start(line: Arc<Line>, t: Timings, o: Options) -> io::Result<Fence> {
        opens(&line)?;
        let me = holder_id()?;
        let now = Moment::now();
        let shared = Arc::new(Shared {
            status: Mutex::new(Status::Starting),
            changed: Condvar::new(),
            lease_end: AtomicU64::new(0),
            lag_end: AtomicU64::new(raw(now.after(t.lag))),
            closed: AtomicBool::new(false),
            landed: AtomicU64::new(0),
            put: AtomicU64::new(0),
            asked: AtomicBool::new(false),
            ending: Mutex::new(None),
            ended: Mutex::new(None),
            stop: AtomicBool::new(false),
            failed: Mutex::new(None),
        });
        let mut threads = Vec::new();
        let sh = Arc::clone(&shared);
        threads.push(
            std::thread::Builder::new()
                .name("fennec-fence".into())
                .spawn(move || run(&sh, &line, t, &o, me))?,
        );
        let sh = Arc::clone(&shared);
        threads.push(
            std::thread::Builder::new()
                .name("fennec-fence-lag".into())
                .spawn(move || {
                    let mut lag = Lag::default();
                    while !sh.stop.load(Ordering::SeqCst) {
                        let now = Moment::now();
                        let (landed, put) = (
                            sh.landed.load(Ordering::SeqCst),
                            sh.put.load(Ordering::SeqCst),
                        );
                        lag.note(landed, put, now);
                        sh.lag_end.store(raw(lag.end(now, &t)), Ordering::SeqCst);
                        std::thread::sleep(t.poll());
                    }
                })?,
        );
        Ok(Fence {
            shared,
            me,
            threads,
        })
    }

    /// The holder's id it claims and takes slots as.
    pub fn id(&self) -> Id {
        self.me
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }

    /// The last error a store answered the fence's protocol with, where it
    /// came within `within`: what a wait waits on, if anything is wrong.
    pub fn failing(&self, within: Duration) -> Option<String> {
        let failed = lock(&self.shared.failed);
        let (e, at) = failed.as_ref()?;
        (at.until(Moment::now()) <= within).then(|| e.clone())
    }

    /// Waits until `until` says yes of the status, or `within` passed:
    /// the status then.
    pub fn wait(&self, within: Duration, until: impl Fn(&Status) -> bool) -> Status {
        let start = Instant::now();
        let mut held = lock(&self.shared.status);
        while !until(&held) {
            let left = within.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            held = self
                .shared
                .changed
                .wait_timeout(held, left.min(Duration::from_millis(50)))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        held.clone()
    }

    /// Asks the holder watched to hand over: `gen/<g>.want`, once this
    /// server restored the line as it stands.
    pub fn ask(&self) {
        self.shared.asked.store(true, Ordering::SeqCst);
        self.shared.changed.notify_all();
    }

    /// The newest change the database landed: noted each tick, the fence
    /// closes writes once the oldest the bucket does not hold is a lag old.
    pub fn note_landed(&self, change: u64) {
        self.shared.landed.fetch_max(change, Ordering::SeqCst);
    }

    /// The last change the bucket holds, as a segment's put returns.
    pub fn note_put(&self, change: u64) {
        self.shared.put.fetch_max(change, Ordering::SeqCst);
    }

    /// What [`Self::note_put`] is handed: a writer's `on_put`.
    pub fn putting(&self) -> impl Fn(u64) + Send + 'static {
        let sh = Arc::clone(&self.shared);
        move |c| {
            sh.put.fetch_max(c, Ordering::SeqCst);
        }
    }

    /// Whether a write may land now: the lease holds and the archive is
    /// not a lag behind, and no want closed it. Open from the claim on, before
    /// `.start` is put: its server admits writes once `LineWriter::begin` put it.
    pub fn writes_open(&self) -> bool {
        let now = raw(Moment::now());
        !self.shared.closed.load(Ordering::SeqCst)
            && now < self.shared.lease_end.load(Ordering::SeqCst)
            && now < self.shared.lag_end.load(Ordering::SeqCst)
    }

    /// Whether an unmarked read may be answered now: the lease holds --
    /// past it another generation may be taking writes.
    pub fn reads_open(&self) -> bool {
        !self.shared.closed.load(Ordering::SeqCst)
            && raw(Moment::now()) < self.shared.lease_end.load(Ordering::SeqCst)
    }

    /// Whether a write that landed while [`Self::writes_open`] said so may
    /// be answered as made now: the lease holds and the archive is within
    /// its lag bound. A want's closing is no reason against it: the
    /// handover puts every write landed before it.
    pub fn answers_open(&self) -> bool {
        let now = raw(Moment::now());
        now < self.shared.lease_end.load(Ordering::SeqCst)
            && now < self.shared.lag_end.load(Ordering::SeqCst)
    }

    /// What is left before the lag bound closes writes: the lag less how
    /// long the oldest answered write the bucket does not hold has waited.
    pub fn lag_left(&self) -> Duration {
        Moment::now().until(moment(self.shared.lag_end.load(Ordering::SeqCst)))
    }

    /// What is left of the lease, nothing where it ended.
    pub fn lease_left(&self) -> Duration {
        Moment::now().until(moment(self.shared.lease_end.load(Ordering::SeqCst)))
    }

    /// Hands the generation held over, once asked and its last segment is
    /// put: its `.end` at `end`, the fence closed, and the next claim
    /// watched for -- taken back 1.1 leases on where none comes.
    pub fn hand_over(&self, end: End, within: Duration) -> io::Result<()> {
        self.ending(end, false, within)
    }

    /// Ends the generation held, as a shutdown does: closed, its `.end` at
    /// `end`, and the fence's threads stopped.
    pub fn end(&self, end: End, within: Duration) -> io::Result<()> {
        self.ending(end, true, within)
    }

    fn ending(&self, end: End, stop: bool, within: Duration) -> io::Result<()> {
        self.shared.close();
        *lock(&self.shared.ended) = None;
        *lock(&self.shared.ending) = Some((end, stop));
        self.shared.changed.notify_all();
        let start = Instant::now();
        loop {
            if let Some(r) = lock(&self.shared.ended).take() {
                return r;
            }
            if start.elapsed() >= within {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the generation's end was not put in time",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Stops the fence's threads, putting nothing: a holder that stops so
    /// is passed over 1.1 leases after its last slot.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.close();
        self.shared.changed.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The protocol, until stopped.
fn run(sh: &Shared, line: &Line, t: Timings, o: &Options, me: Id) {
    let mut step = Step::Look;
    // The generation this fence ended by handing over: a watch after it
    // stays out once the next generation began.
    let mut handed: Option<u64> = None;
    while !sh.stop.load(Ordering::SeqCst) {
        // An end asked of a fence that holds nothing: nothing to put.
        if !matches!(step, Step::Hold { .. }) {
            let ending = lock(&sh.ending).take();
            if let Some((_, stop)) = ending {
                *lock(&sh.ended) = Some(Err(io::Error::other(
                    "this fence holds no generation to end",
                )));
                if stop {
                    sh.set(Status::Ended);
                    break;
                }
            }
        }
        step = match step {
            Step::Look => look(sh, line, t),
            Step::Watch(w, asked) => watch(sh, line, t, me, w, asked, handed),
            Step::Claim { gen, sent, how } => claim(sh, line, t, o, me, gen, sent, how),
            Step::Hold {
                lease,
                how,
                looked,
                end,
            } => hold(sh, line, t, me, lease, how, looked, end, &mut handed),
            Step::HandedOver { gen, since } => handed_over(sh, line, t, gen, since),
            Step::Lost(by) => {
                sh.close();
                sh.lease_end.store(0, Ordering::SeqCst);
                sh.set(Status::Lost { by });
                sh.sleep(t.poll());
                Step::Lost(by)
            }
            Step::Done => break,
        };
    }
}

/// The generations listed: a claim of the next where the newest is over,
/// else a watch of its newest slot.
fn look(sh: &Shared, line: &Line, t: Timings) -> Step {
    let Some(view) = sh.kept(View::read(line)) else {
        sh.sleep(t.poll());
        return Step::Look;
    };
    let Some(g) = view.newest() else {
        return Step::Claim {
            gen: 1,
            sent: None,
            how: How::First,
        };
    };
    if view.ended(g) {
        return Step::Claim {
            gen: g.saturating_add(1),
            sent: None,
            how: How::Over,
        };
    }
    match sh.kept(newest_slot(&*line.objects, g)) {
        Some((n, slot)) => {
            let mut w = Watch::new(g, n, Moment::now());
            if slot.is_some_and(|s| w.read(n, &s, Moment::now()) == Next::Claim) {
                return Step::Claim {
                    gen: g.saturating_add(1),
                    sent: None,
                    how: How::Over,
                };
            }
            Step::Watch(w, false)
        }
        None => {
            sh.sleep(t.poll());
            Step::Look
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn watch(
    sh: &Shared,
    line: &Line,
    t: Timings,
    me: Id,
    mut w: Watch,
    mut asked: bool,
    handed: Option<u64>,
) -> Step {
    let o = &*line.objects;
    let g = w.gen;
    let claim = |how| Step::Claim {
        gen: g.saturating_add(1),
        sent: None,
        how: match handed {
            Some(_) => How::TookBack,
            None => how,
        },
    };
    // A fence that handed over stays out once a generation after it began:
    // its file is behind the line for good.
    if handed.is_some_and(|h| g > h) && sh.kept(o.exists(&Name::Start(g).key())) == Some(true) {
        return Step::Lost(g);
    }
    sh.set(Status::Waiting { gen: g, asked });
    if !asked && handed.is_none() && sh.asked.load(Ordering::SeqCst) {
        let body = Want { by: me }.encode();
        if take_once(sh, o, &Name::Want(g).key(), &body) != Judged::Again {
            asked = true;
            sh.set(Status::Waiting { gen: g, asked });
        }
    }
    if let Some(true) = sh.kept(
        o.exists(
            &Name::Slot {
                gen: g,
                n: w.taking(),
            }
            .key(),
        ),
    ) {
        if let Some((n, Some(slot))) = sh.kept(newest_slot(o, g)) {
            // Dated once the listing answered, never before the look: the
            // holder may have sent that slot while it was on its way, and
            // a wait counted from before its send ends inside its lease.
            if w.read(n, &slot, Moment::now()) == Next::Claim {
                return claim(How::Silent);
            }
        }
    }
    if let Some(true) = sh.kept(o.exists(&Name::End(g).key())) {
        return claim(How::HandedOver);
    }
    if w.may_take(Moment::now(), &t) {
        let n = w.taking();
        let body = Slot {
            holder: me,
            taken_for: Some(g.saturating_add(1)),
        }
        .encode();
        match take_once(sh, o, &Name::Slot { gen: g, n }.key(), &body) {
            Judged::Won => return claim(How::Silent),
            Judged::Taken => {
                if let Some(Some(slot)) = sh.kept(read_slot(o, g, n)) {
                    if w.read(n, &slot, Moment::now()) == Next::Claim {
                        return claim(How::Silent);
                    }
                }
            }
            Judged::Again => {}
        }
    }
    sh.sleep(t.poll());
    Step::Watch(w, asked)
}

#[allow(clippy::too_many_arguments)]
fn claim(
    sh: &Shared,
    line: &Line,
    t: Timings,
    o: &Options,
    me: Id,
    gen: u64,
    sent: Option<Moment>,
    how: How,
) -> Step {
    let sent = sent.unwrap_or_else(Moment::now);
    let body = Claim {
        holder: me,
        kind: o.kind,
        host: o.host.clone(),
        lease_ms: u64::try_from(t.valid.as_millis())
            .unwrap_or(u64::MAX)
            .max(1),
        version: o.version.clone(),
    }
    .encode();
    match take_once(sh, &*line.objects, &Name::Claim(gen).key(), &body) {
        Judged::Won => {
            let lease = Lease::claimed(gen, sent);
            sh.lease_end.store(raw(lease.end(&t)), Ordering::SeqCst);
            sh.closed.store(false, Ordering::SeqCst);
            sh.set(Status::Claimed { gen });
            Step::Hold {
                lease,
                how,
                looked: Moment::now(),
                end: false,
            }
        }
        // Another holds it, or this candidate met a number it missed: a
        // candidate of the newest generation again.
        Judged::Taken => Step::Look,
        Judged::Again => {
            sh.sleep(t.poll());
            Step::Claim {
                gen,
                sent: Some(sent),
                how,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn hold(
    sh: &Shared,
    line: &Line,
    t: Timings,
    me: Id,
    mut lease: Lease,
    how: How,
    mut looked: Moment,
    mut end: bool,
    handed: &mut Option<u64>,
) -> Step {
    let o = &*line.objects;
    let g = lease.gen;
    // The line's end, read after the claim: a holder passed over puts
    // nothing before it that a reader takes.
    if !end {
        if let Some(view) = sh.kept(View::read(line)) {
            let below = view.below(g);
            if let Some((change, time)) = sh.kept(line_end(line, &below)) {
                end = true;
                sh.set(Status::Holding {
                    gen: g,
                    end: change,
                    time,
                    after: below.head().unwrap_or(0),
                    how,
                });
            }
        }
    }
    let now = Moment::now();
    if lease.due(now, &t) {
        let n = lease.sending(now);
        let body = Slot {
            holder: me,
            taken_for: None,
        }
        .encode();
        match lease.answered(take_once(sh, o, &Name::Slot { gen: g, n }.key(), &body)) {
            Renewed::Took => sh.lease_end.store(raw(lease.end(&t)), Ordering::SeqCst),
            Renewed::Lost => return Step::Lost(g.saturating_add(1)),
            Renewed::Again => {}
        }
    }
    if now >= looked.after(t.want_poll()) && !sh.closed.load(Ordering::SeqCst) {
        looked = now;
        if let Some(true) = sh.kept(o.exists(&Name::Want(g).key())) {
            sh.close();
            sh.set(Status::Wanted { gen: g });
        }
    }
    let ending = lock(&sh.ending).clone();
    if let Some((e, stop)) = ending {
        let r = put_record(line, Name::End(g), g, &e.encode());
        let ok = r.is_ok();
        *lock(&sh.ending) = None;
        *lock(&sh.ended) = Some(r);
        if ok {
            *handed = Some(g);
            if stop {
                sh.set(Status::Ended);
                return Step::Done;
            }
            sh.set(Status::HandedOver { gen: g });
            return Step::HandedOver {
                gen: g,
                since: Moment::now(),
            };
        }
    }
    sh.sleep(t.poll());
    Step::Hold {
        lease,
        how,
        looked,
        end,
    }
}

/// After a handover: the next claim watched for, and the line taken back
/// 1.1 leases on where none came -- this fence's file is at the end it put.
fn handed_over(sh: &Shared, line: &Line, t: Timings, gen: u64, since: Moment) -> Step {
    let o = &*line.objects;
    let next = gen.saturating_add(1);
    match sh.kept(o.exists(&Name::Claim(next).key())) {
        Some(true) => {
            if let Some((n, _)) = sh.kept(newest_slot(o, next)) {
                return Step::Watch(Watch::new(next, n, Moment::now()), true);
            }
        }
        Some(false) if Moment::now() >= since.after(t.wait()) => {
            return Step::Claim {
                gen: next,
                sent: None,
                how: How::TookBack,
            }
        }
        _ => {}
    }
    sh.sleep(t.poll());
    Step::HandedOver { gen, since }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Timings = Timings::SERVER;

    fn at(ms: u64) -> Moment {
        Moment::from_ms(ms)
    }

    #[test]
    fn a_lease_runs_from_its_newest_slots_first_send() {
        let mut l = Lease::claimed(4, at(1_000));
        assert_eq!(l.end(&T), at(31_000));
        assert!(!l.due(at(10_999), &T));
        assert!(l.due(at(11_000), &T));
        assert_eq!(l.sending(at(11_000)), 1);
        // Sent again after a timeout: from its first send.
        assert_eq!(l.answered(Judged::Again), Renewed::Again);
        assert!(l.due(at(11_500), &T));
        assert_eq!(l.sending(at(13_000)), 1);
        assert_eq!(l.answered(Judged::Won), Renewed::Took);
        assert_eq!((l.slot, l.end(&T)), (1, at(41_000)));
        assert_eq!(l.sending(at(21_000)), 2);
        assert_eq!(l.answered(Judged::Taken), Renewed::Lost);
    }

    #[test]
    fn a_throttled_renewal_is_sent_again_and_its_lease_runs_out_meanwhile() {
        let mut l = Lease::claimed(1, at(0));
        for now in (10_000..40_000).step_by(1_000) {
            l.sending(at(now));
            assert_eq!(l.answered(Judged::Again), Renewed::Again);
        }
        // Thirty seconds of throttled renewals: the lease ended at 30 s.
        assert_eq!(l.end(&T), at(30_000));
        l.sending(at(40_000));
        assert_eq!(l.answered(Judged::Won), Renewed::Took);
        // Landed at last: the lease runs from the first send, long gone.
        assert_eq!(l.end(&T), at(40_000));
    }

    #[test]
    fn a_candidate_takes_the_slot_after_the_newest_once_a_lease_and_a_tenth_passed() {
        let mut w = Watch::new(7, 3, at(5_000));
        assert!(!w.may_take(at(37_999), &T));
        assert!(w.may_take(at(38_000), &T));
        assert_eq!(w.taking(), 4);
        // A newer slot starts the wait again; an older one moves nothing.
        w.saw(4, at(20_000));
        w.saw(2, at(30_000));
        assert_eq!((w.slot, w.since), (4, at(20_000)));
        assert!(!w.may_take(at(52_999), &T));
    }

    #[test]
    fn a_slot_taken_for_the_next_generation_ends_it_for_any_candidate() {
        let mut w = Watch::new(7, 3, at(0));
        let holders = Slot {
            holder: [1; 16],
            taken_for: None,
        };
        assert_eq!(w.read(4, &holders, at(50_000)), Next::Watch);
        assert_eq!((w.slot, w.since), (4, at(50_000)));
        let taken = Slot {
            holder: [2; 16],
            taken_for: Some(8),
        };
        assert_eq!(w.read(5, &taken, at(60_000)), Next::Claim);
        // Taken for another generation than the next: no end of this one.
        let stray = Slot {
            holder: [2; 16],
            taken_for: Some(9),
        };
        assert_eq!(w.read(5, &stray, at(60_000)), Next::Watch);
    }

    #[test]
    fn the_lag_moves_later_only_as_the_puts_catch_up() {
        let mut lag = Lag::default();
        lag.note(0, 0, at(0));
        // Nothing unput: a lag from now, so a stalled tick closes too.
        assert_eq!(lag.end(at(0), &T), at(30_000));
        lag.note(5, 0, at(1_000));
        lag.note(5, 0, at(2_000));
        lag.note(9, 0, at(3_000));
        assert_eq!(lag.end(at(20_000), &T), at(31_000));
        // A put through 5: the end moves to the note of 9.
        lag.note(9, 5, at(4_000));
        assert_eq!(lag.end(at(20_000), &T), at(33_000));
        lag.note(9, 9, at(5_000));
        assert_eq!(lag.end(at(5_000), &T), at(35_000));
    }

    #[test]
    fn a_moment_goes_through_its_atomic_unchanged() {
        for ms in [0, 1, 30_000, u64::MAX / 2_000_000] {
            assert_eq!(moment(raw(at(ms))), at(ms));
        }
    }
}
