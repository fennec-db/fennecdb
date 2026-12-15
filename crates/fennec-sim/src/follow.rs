//! The follow subject: a primary, its stream and a copy, each the real code
//! a step at a time (docs/design/replication.md, *The simulator*). The
//! primary writes through `Tee` (`Tee::new`) into its `Feed` over a
//! simulated disk; its stream is `send`'s own judgement of where the copy
//! stands (`replication::sim::open`) and then `Turns::turn`, each message
//! framed as the stream frames it and read back as the follower reads it;
//! the copy is a `Follower` taking each message through its steps
//! (`took_hello`, `took_image`, `took_writes`, `took_alive`). Each runs on
//! its node's clocks. A durable write's answer is the scheduler's: held
//! until `Feed::sent_by` says its streams sent it, or let go `late` once
//! `SENT_WAIT` of virtual time has passed (`replication::sim::take`).
//!
//! The plan crashes the primary (a process, or a power loss past its last
//! fsync) and the copy, drops the streams, partitions and clogs the link --
//! silence past `SILENCE` among them -- and steps each node's clock; each
//! message may be cut part way, or a `W` come twice, which the copy refuses
//! and asks for an image after (`image=1`); a seed's feed may be too small
//! for the copy, so the ring lets a chunk go and an image is sent. The
//! oracle is R-step-1 to 3, R-end-1 and R-end-2 (section 4 of the design).
//!
//! The primary's feed is never backed by its file: `Feed::back_with` takes
//! a file's path, and the simulated disk is memory. A restarted primary
//! sends a copy behind it an image where a server sends its file's records
//! (`Feed::file_tail`, `FileTail`), a path met in `replication.rs`'s own
//! tests alone (docs/design/replication.md, *What it does not reach*).
//!
//! In the plan's words the server is the primary and the app the copy:
//! `other` a client's write to the primary, `restart` the primary's crash,
//! `crash` the copy's, `drop` the streams dropped, `clock server|app` a
//! step of the primary's clock or the copy's. The comparison subject
//! (`compare.rs`) runs this world with a twin and a comparison.

use crate::clock::Clock;
use crate::disk::Disk;
use crate::model::{self, Drawn, Seen};
use crate::net::Link;
use crate::oracle::{self, Failure, Outcome};
use crate::plan::{Entry, Node, Plan, Top};
use crate::{mix, Ask, Choice, Draws, Key, Queue, Rng};
use fennec_core::prelude::*;
use fennec_http::replication::{
    self as repl, sim, Asking, Clocks, Feed, Follower, Greeted, Message, Tee, Turn, Turns, Wait,
};
use std::sync::{Arc, RwLock};
use std::time::Instant;

const URL: &str = "http://primary";
const SETUP: &str = "create collection c (k int @hash, v text, n int)";
/// A durable write's wait for its streams, the stream's keep-alive and the
/// copy's silence, in milliseconds of virtual time.
const SENT_WAIT: u64 = repl::SENT_WAIT.as_millis() as u64;
const ALIVE: u64 = repl::ALIVE.as_millis() as u64;
const SILENCE: u64 = repl::SILENCE.as_millis() as u64;
/// How long an image waits for the disk before its stream is answered 503.
const DURABLE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// `--sync 250`: the syncer's interval where a write is not durable.
const SYNC_EVERY: u64 = 250;
/// The liveness phase: a look this often, progress each ten minutes, and
/// 48 hours at most (section 4).
const LIVE_PUMP: u64 = 10_000;
const PROGRESS: u64 = 600_000;
const LIVENESS: u64 = 48 * 3_600_000;
/// A plan is drawn this far ahead of each event its fault phase runs.
const PLAN_MS_AN_EVENT: u64 = 100;
/// A stream takes at most this many turns an event (S-step-2), then goes on
/// in the next.
const TURNS_AN_EVENT: usize = oracle::ACTIONS_AN_EVENT;
/// R-step-3: what the scheduler's rounding moves a copy's lag by, a
/// millisecond a clock read, with room to spare; the clocks' drift is in
/// what the check reads (`Clock::wall`, `Clock::monotonic`).
const LAG_TOLERANCE: u64 = 100;
/// What a connection's buffers hold, both ends, before a stream's write
/// waits for room: small, so that a stream its link holds up -- clogged,
/// partitioned -- stops sending, and a durable write waits out
/// `SENT_WAIT` and lets it lag (the documented window).
const SOCKET: usize = 32 << 10;
/// R-step-3's documented window: a clock stepped is read as skew until the
/// copy's floor lets its samples go -- two spans of `SKEW_SPAN_MS` and one
/// more while the next two samples come -- and, on a stream that sends
/// none, busy and connected, until two come (`since_step`).
const STEP_WINDOW: u64 = 40_000;

/// The faults a seed runs with, drawn once (swarm testing).
#[derive(Debug, Clone, Copy)]
pub struct Faults {
    /// `--sync always`: each write durable before its answer, which waits
    /// for the streams; else `--sync 250`.
    pub always: bool,
    /// A feed too small for the copy: its ring lets chunks go, and the copy
    /// is sent an image.
    pub small: bool,
    /// The copy syncs each message (`--sync always` on the copy).
    pub copy_sync_each: bool,
    /// A message cut part way, in 1 000.
    pub cut: u64,
    /// A delay of seconds, in 1 000.
    pub long_delay: u64,
    /// A `W` that comes twice, in 1 000: the second refused, an image asked.
    pub twice: u64,
    pub partitions: bool,
    pub clogs: bool,
    pub primary_crashes: bool,
    pub copy_crashes: bool,
    pub power: bool,
    pub drops: bool,
    pub clocks: bool,
    pub schema: bool,
    pub compacts: bool,
    /// The comparison's: writes the twin makes with another value, in
    /// 1 000; copy crashes that take a record's bytes from its file, in
    /// 1 000; and how often the copy compares itself, in milliseconds.
    pub twin: u64,
    pub lost: u64,
    pub compare_every: u64,
}

impl Faults {
    pub fn draw(seed: u64, compare: bool) -> Faults {
        let r = &mut Rng::seeded(seed, 11);
        Faults {
            always: r.per_mille(500),
            small: r.per_mille(300),
            copy_sync_each: r.per_mille(500),
            cut: r.pick(&[0, 0, 10, 50]),
            long_delay: r.pick(&[0, 20, 100]),
            twice: r.pick(&[0, 0, 5, 30]),
            partitions: r.per_mille(500),
            clogs: r.per_mille(300),
            // The comparison asks a twin that runs the primary's statements:
            // a primary losing its unsynced tail would leave the twin ahead.
            primary_crashes: !compare && r.per_mille(500),
            copy_crashes: r.per_mille(500),
            power: r.per_mille(500),
            drops: r.per_mille(500),
            clocks: r.per_mille(300),
            schema: r.per_mille(300),
            compacts: r.per_mille(300),
            twin: if compare { r.pick(&[0, 0, 20, 100]) } else { 0 },
            lost: if compare { r.pick(&[0, 300, 1000]) } else { 0 },
            compare_every: 2_000 + r.below(18_000),
        }
    }

    /// The liveness phase's: no fault. A feed's size, the sync modes, the
    /// clocks' offsets and drift and the comparison's interval are the
    /// deployment's and stay; every field is named, so a fault a change
    /// adds is decided here.
    pub fn calm(&self) -> Faults {
        Faults {
            always: self.always,
            small: self.small,
            copy_sync_each: self.copy_sync_each,
            cut: 0,
            long_delay: 0,
            twice: 0,
            partitions: false,
            clogs: false,
            primary_crashes: false,
            copy_crashes: false,
            power: false,
            drops: false,
            clocks: false,
            schema: false,
            compacts: false,
            twin: self.twin,
            lost: 0,
            compare_every: self.compare_every,
        }
    }
}

/// The plan a seed of `subject` draws: its top-level events.
pub fn draw_plan(subject: &str, seed: u64, steps: u64) -> Plan {
    let f = Faults::draw(seed, subject == "compare");
    let r = &mut Rng::seeded(seed, 12);
    let horizon = steps.max(1) * PLAN_MS_AN_EVENT;
    let mut tops: Vec<(u64, Top)> = Vec::new();
    let mut t = 5;
    while t < horizon {
        tops.push((t, Top::Other([r.draw(), r.draw(), r.draw()])));
        if f.schema && r.per_mille(20) {
            tops.push((t + 1, Top::Schema(r.per_mille(500))));
        }
        if f.compacts && r.per_mille(10) {
            tops.push((t + 1, Top::Compact));
        }
        t += 10 + r.below(400);
    }
    let mut every = |on: bool, first: u64, gap: u64, top: &mut dyn FnMut(&mut Rng) -> Top| {
        if !on {
            return;
        }
        let mut t = first + r.below(first * 10);
        while t < horizon {
            let top = top(r);
            tops.push((t, top));
            t += gap + r.below(gap * 15);
        }
    };
    every(f.primary_crashes, 2_000, 2_000, &mut |_| Top::Restart);
    every(f.copy_crashes, 2_000, 2_000, &mut |r| Top::Crash {
        power: f.power && r.per_mille(500),
    });
    every(f.drops, 1_000, 1_000, &mut |_| Top::Drop);
    // Some past SILENCE, which the copy meets as a primary gone.
    every(f.partitions, 2_000, 2_000, &mut |r| {
        Top::Partition(500 + r.below(2 * SILENCE))
    });
    every(f.clogs, 2_000, 2_000, &mut |r| Top::Clog {
        link: Link::Stream,
        ms: 1 + r.below(SILENCE + 5_000),
    });
    // A second to two hours, ahead or back, on either side.
    every(f.clocks, 5_000, 5_000, &mut |r| {
        let node = if r.per_mille(500) {
            Node::App
        } else {
            Node::Server
        };
        let ms = 1_000 + r.below(2 * 3_600_000) as i64;
        let by = ms * if r.per_mille(500) { 1 } else { -1 };
        Top::Clock { node, by }
    });
    tops.sort_by_key(|(at, _)| *at);
    Plan {
        subject: subject.into(),
        seed,
        until: None,
        entries: tops
            .into_iter()
            .enumerate()
            .map(|(id, (at, top))| Entry {
                id: id as u64,
                at,
                top,
            })
            .collect(),
        off: Vec::new(),
    }
}

/// The clocks the scheduler handed the thread (`Clock::hand`): what each
/// step reads in place of the system's, as `SystemClocks` reads them on a
/// server.
pub(crate) struct Now;

impl Clocks for Now {
    fn at_ms(&self) -> u64 {
        fennec_core::time::now_ms().map_or(0, |ms| u64::try_from(ms).unwrap_or(0))
    }
    fn moment(&self) -> Instant {
        fennec_core::time::instant()
    }
}

fn never() -> bool {
    false
}

/// A message the copy reads now, stamped `stamp` by its primary's clock,
/// as its floor samples it: this clock less the stamp, the two clocks'
/// difference and the message's delay (`Lag::side_by_side`).
fn sample(stamp: u64) -> i128 {
    i128::from(Now.at_ms()) - i128::from(stamp)
}

/// An event of the run.
pub(crate) enum Ev {
    /// The plan's entry, by its place.
    Top(usize),
    /// The copy's follower connects, its process's incarnation `inc`.
    Dial { inc: u64 },
    /// A session's request reaches the primary.
    Asked {
        sess: u64,
        since: u64,
        history: u64,
        image: bool,
    },
    /// A stream's image looks at the disk again.
    Opening { stream: usize },
    /// A stream turns: its wait over, or its keep-alive due.
    Turn { stream: usize, gen: u64 },
    /// A message's bytes reach the copy: `have` of the frame's, fewer
    /// where it was cut part way.
    Deliver {
        sess: u64,
        frame: Vec<u8>,
        have: usize,
        tags: Vec<u32>,
    },
    /// The connection's end reaches the copy.
    Closed { sess: u64, why: &'static str },
    /// The copy's read timeout looks at its session.
    Silence { sess: u64 },
    /// The primary's syncer (`--sync 250`).
    SyncPrimary,
    /// The copy's syncer, where it does not sync each message.
    SyncCopy,
    /// A durable write's `SENT_WAIT` has passed.
    Late { id: u64 },
    /// The partition ends.
    Heal,
    /// The copy compares itself with its primary (the comparison subject).
    Compare,
    /// The head of the primary's answer to comparison `n` reaches the copy.
    Head { n: u64 },
    /// A comparison's wait for its copy is over.
    Compared,
    /// The liveness phase's look.
    Live,
}

impl Ev {
    fn node(&self, plan: &[Entry]) -> Node {
        match self {
            Ev::Dial { .. }
            | Ev::Deliver { .. }
            | Ev::Closed { .. }
            | Ev::Silence { .. }
            | Ev::SyncCopy
            | Ev::Compare
            | Ev::Head { .. }
            | Ev::Compared => Node::App,
            Ev::Top(i) => match plan[*i].top {
                Top::Crash { .. }
                | Top::Clock {
                    node: Node::App, ..
                } => Node::App,
                _ => Node::Server,
            },
            _ => Node::Server,
        }
    }

    fn word(&self, plan: &[Entry]) -> String {
        match self {
            Ev::Top(i) => format!("entry {} {}", plan[*i].id, plan[*i].top.text()),
            Ev::Dial { inc } => format!("dial {inc}"),
            Ev::Asked {
                sess,
                since,
                history,
                image,
            } => format!("asked {sess} since={since} history={history:016x} image={image}"),
            Ev::Opening { stream } => format!("opening {stream}"),
            Ev::Turn { stream, gen } => format!("turn {stream}/{gen}"),
            Ev::Deliver {
                sess, frame, have, ..
            } => format!(
                "deliver {sess} {} {have}/{}",
                frame.first().map_or('?', |&t| t as char),
                frame.len()
            ),
            Ev::Closed { sess, why } => format!("closed {sess} {why}"),
            Ev::Silence { sess } => format!("silence {sess}"),
            Ev::SyncPrimary => "sync primary".into(),
            Ev::SyncCopy => "sync copy".into(),
            Ev::Late { id } => format!("late {id}"),
            Ev::Heal => "heal".into(),
            Ev::Compare => "compare".into(),
            Ev::Head { n } => format!("head {n}"),
            Ev::Compared => "compared".into(),
            Ev::Live => "live".into(),
        }
    }
}

/// A primary's stream to one of the copy's sessions.
pub(crate) struct Strm {
    sess: u64,
    /// The primary's incarnation it is a stream of.
    inc: u64,
    feed: Arc<Feed>,
    key: u64,
    /// Its opening, until the hello is out.
    opened: Option<sim::Opened>,
    deadline: Instant,
    turns: Option<Turns>,
    /// On the feed's senders (`sending_standby`), until `stopped`.
    registered: bool,
    /// The last write it sent, and whether it lags, as the feed counts
    /// them: what R-end-1 holds a durable write's answer to.
    cursor: u64,
    lagging: bool,
    /// Waiting for a write after this one since then.
    wait: Option<(u64, u64)>,
    gen: u64,
    open: bool,
    /// The copy has gone from the connection: the stream's next write
    /// fails.
    peer_closed: bool,
    /// Messages sent, which its keyed draws are numbered by, and when the
    /// last arrives: a connection keeps its bytes' order.
    sent: u64,
    last_delivery: u64,
    /// The bytes on their way, and when each arrives: the socket's room.
    inflight: Vec<(u64, usize)>,
    /// A `W` written past the socket's room: said out (`Turns::wrote`) once
    /// there is room for it.
    writing: Option<u64>,
}

/// Where a session's hello stands.
pub(crate) enum Hello {
    Waiting,
    /// Taken, its image to come, and the hello's sample (`sampled`),
    /// the floor's once the image is.
    Image(Greeted, i128),
    Taken,
}

/// A session of the copy's follower with its primary.
pub(crate) struct Sess {
    id: u64,
    since: u64,
    alive: bool,
    hello: Hello,
    held: u64,
    /// What a keep-alive is waited for since: the last message's end.
    listening: Instant,
    last_heard: u64,
}

/// A durable write's answer, held for its streams.
pub(crate) struct Held {
    id: u64,
    inc: u64,
    unsent: sim::Unsent,
}

/// A `W` the copy landed alone, one write, and where its bytes sit in the
/// copy's file: what the comparison's "lost row" takes out.
pub(crate) struct Landed {
    pub from: usize,
    pub to: usize,
    pub change: u64,
    pub generation: u64,
}

pub struct World {
    pub(crate) compare: bool,
    pub(crate) seed: u64,
    pub(crate) faults: Faults,
    pub(crate) plan: Vec<Entry>,
    pub(crate) draws: Draws,
    pub(crate) q: Queue<Ev>,
    pub(crate) clocks: [Clock; 2],
    pub(crate) events: u64,
    // The primary.
    pub(crate) pdisk: Disk,
    pub(crate) pdb: Arc<RwLock<Database>>,
    pub(crate) feed: Arc<Feed>,
    pub(crate) pinc: u64,
    buffer: usize,
    /// Each change the primary holds: the incarnation that wrote it
    /// (R-step-1's record identity), and when it reached the disk --
    /// `u64::MAX` before -- which R-step-3 reads how far a copy trails by.
    pub(crate) primary_has: Vec<u32>,
    durable_at: Vec<u64>,
    noted_durable: u64,
    pub(crate) streams: Vec<Strm>,
    held: Vec<Held>,
    next_held: u64,
    acked_upto: u64,
    /// The comparison subject's primary, which its copy asks: the twin's
    /// statements as written, where the primary's took another value now
    /// and then.
    pub(crate) asked: Option<RwLock<Database>>,
    // The copy.
    pub(crate) cdisk: Disk,
    pub(crate) cdb: Arc<RwLock<Database>>,
    cfeed: Arc<Feed>,
    pub(crate) f: Arc<Follower>,
    pub(crate) cinc: u64,
    pub(crate) copy_has: Vec<u32>,
    pub(crate) session: Option<Sess>,
    next_session: u64,
    force_image: bool,
    pause: u64,
    /// The copy's file was rewritten (an image adopted, a compact) this
    /// many times: a landing's bytes are where it noted them only within
    /// one.
    pub(crate) generation: u64,
    pub(crate) landed: Vec<Landed>,
    // The network.
    partitioned: bool,
    held_until: u64,
    // The oracle.
    pub(crate) violations: Vec<Failure>,
    pub(crate) documented: u64,
    last_step: Option<u64>,
    /// R-step-3: the latest message the copy's floor sampled, a hello or
    /// a keep-alive waited `UNQUEUED` for holding the disk's last write --
    /// its clock as it read the message less the primary's stamp on it --
    /// which the floor holds, or a quicker one (`Lag::side_by_side`).
    sampled: Option<i128>,
    /// The samples taken since a clock last stepped: a step is followed at
    /// the second (docs/design/replication.md, *A copy's lag*).
    since_step: u32,
    quiescing: bool,
    stuck: bool,
    settled_at: u64,
    slowest: (f64, String),
    // Counts.
    writes: u64,
    acked: u64,
    late: u64,
    crashes: (u64, u64),
    images: u64,
    refused: u64,
    sessions: u64,
    pub(crate) twin_diffs: u64,
    pub(crate) comparing: crate::compare::Comparing,
}

/// The rows of every collection the primary writes -- `c` and the model's
/// -- each its collection, id and values, sorted: a full scan, which a
/// digest is held to.
pub(crate) fn scan(db: &Database) -> Vec<String> {
    let mut v = Vec::new();
    for c in ["c", "a", "b", "t"] {
        // A read leaves out the rows past their time on its node's clock,
        // which a copy's is not: those it leaves out are read apart, as
        // the digest reads every row the store holds.
        for q in [format!("get {c}"), format!("get {c} where expired()")] {
            let q = fennec_ql::parse_one(&q).expect("a scan parses");
            if let Ok(Response::Rows(rs)) = db.query(&q, &[]) {
                v.extend(
                    rs.rows
                        .iter()
                        .map(|r| format!("{c} {} {:?}", r.id, r.values)),
                );
            }
        }
    }
    v.sort();
    v
}

pub(crate) fn read(db: &RwLock<Database>) -> std::sync::RwLockReadGuard<'_, Database> {
    db.read().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn write(db: &RwLock<Database>) -> std::sync::RwLockWriteGuard<'_, Database> {
    db.write().unwrap_or_else(|e| e.into_inner())
}

/// A disk as a server's file is to its database: a flush hands the bytes
/// over and returns their fsync, which the caller runs once it has let go
/// of the lock (`Database::flush`'s `Durability`) -- a durable write's
/// answer waiting on it, and then on the streams.
struct Deferred(Disk);

impl Sink for Deferred {
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.append(bytes)
    }
    fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.rewrite(bytes)
    }
    fn sync(&mut self) -> fennec_core::error::Result<()> {
        self.0.sync()
    }
    fn flush(&mut self) -> fennec_core::error::Result<Option<fennec_core::engine::Durability>> {
        let mut disk = self.0.clone();
        Ok(Some(Box::new(move || disk.sync())))
    }
}

/// A primary on `disk`: its file opened through a `Tee` into a feed of
/// `buffer` bytes, as `replication::open` wraps a file's sink.
fn primary_on(disk: &Disk, buffer: usize) -> (Arc<RwLock<Database>>, Arc<Feed>) {
    let feed = Feed::new(buffer);
    let mut db = Database::with_sink(Box::new(Tee::new(
        Box::new(Deferred(disk.clone())),
        Arc::clone(&feed),
    )));
    let bytes = disk.file().bytes.clone();
    if bytes.len() > fennec_core::engine::MAGIC.len() {
        db.load(&bytes).expect("the primary's file opens");
    }
    feed.set_lineage(&db.history().lineage);
    feed.start(db.change_seq());
    (Arc::new(RwLock::new(db)), feed)
}

/// A copy on `disk`: its file opened through a `Tee` into a feed of its
/// own, following -- as a server started `--replica-of` settles it
/// (`settle_history`) -- and its follower.
fn copy_on(disk: &Disk, sync_each: bool) -> (Arc<RwLock<Database>>, Arc<Feed>, Arc<Follower>) {
    let feed = Feed::new(1 << 20);
    let mut db = Database::with_sink(Box::new(Tee::new(
        Box::new(Deferred(disk.clone())),
        Arc::clone(&feed),
    )));
    let bytes = disk.file().bytes.clone();
    if bytes.len() > fennec_core::engine::MAGIC.len() {
        db.load(&bytes).expect("the copy's file opens");
    }
    let lineage = db.history().lineage.clone();
    db.follow(lineage).expect("the copy follows");
    db.sync().expect("the copy's role on disk");
    feed.set_lineage(&db.history().lineage);
    feed.start(db.change_seq());
    let db = Arc::new(RwLock::new(db));
    let f = Follower::new(
        URL,
        "t".into(),
        Arc::clone(&db),
        Some(Arc::clone(&feed)),
        sync_each,
    )
    .expect("the primary's URL reads");
    (db, feed, f)
}

impl World {
    pub fn new(ask: &Ask, plan: &Plan, compare: bool) -> World {
        let faults = Faults::draw(ask.seed, compare);
        // A history's id from the run (`replication::sim::ids`).
        sim::ids(Some(mix(ask.seed ^ 0x1d5)));
        let mut clocks = [Clock::default(); 2];
        let r = &mut Rng::seeded(ask.seed, 13);
        for c in &mut clocks {
            c.offset = r.below(1_200_000) as i64 - 600_000;
            c.drift_ppm = r.below(401) as i64 - 200;
        }
        let buffer = match faults.small {
            true => 8 << 10,
            false => 1 << 20,
        };
        clocks[Node::Server as usize].hand(0);
        let pdisk = Disk::new();
        let (pdb, feed) = primary_on(&pdisk, buffer);
        {
            // A primary gets a history of its own the first time it has
            // replicas (`settle_history`).
            let mut g = write(&pdb);
            g.fork(repl::fresh_id()).expect("the primary forks");
            g.sync().expect("its history on disk");
            g.execute(&fennec_ql::parse_one(SETUP).unwrap())
                .expect("the collection is made");
            // And the model's, which half the writes are drawn over.
            for q in model::setup() {
                g.execute(&fennec_ql::parse_one(&q).expect("the model's parses"))
                    .expect("the model's collection is made");
            }
            g.sync().expect("on disk");
        }
        // Its fork and its collection on disk: the feed holds them durable.
        let d = write(&pdb).flush().expect("a flush");
        if let Some(d) = d {
            repl::unwaited(d).expect("on disk");
        }
        let _ = sim::take();
        let seq = read(&pdb).change_seq();
        let asked = compare.then(|| {
            let mut a = Database::new();
            let image = read(&pdb).pin_image(false).expect("an image").to_vec();
            a.load(&image).expect("the twin's image loads");
            RwLock::new(a)
        });
        clocks[Node::App as usize].hand(0);
        let cdisk = Disk::new();
        let (cdb, cfeed, f) = copy_on(&cdisk, faults.copy_sync_each);
        let mut w = World {
            compare,
            seed: ask.seed,
            faults,
            plan: plan.entries.clone(),
            draws: Draws::new(ask.seed, &plan.off),
            q: Queue::default(),
            clocks,
            events: 0,
            pdisk,
            pdb,
            feed,
            pinc: 1,
            buffer,
            primary_has: vec![1; seq as usize],
            durable_at: vec![0; seq as usize],
            noted_durable: seq,
            streams: Vec::new(),
            held: Vec::new(),
            next_held: 0,
            acked_upto: 0,
            asked,
            cdisk,
            cdb,
            cfeed,
            f,
            cinc: 1,
            copy_has: Vec::new(),
            session: None,
            next_session: 0,
            force_image: false,
            pause: 100,
            generation: 0,
            landed: Vec::new(),
            partitioned: false,
            held_until: 0,
            violations: Vec::new(),
            documented: 0,
            last_step: None,
            sampled: None,
            since_step: 0,
            quiescing: false,
            stuck: false,
            settled_at: 0,
            slowest: (0.0, String::new()),
            writes: 0,
            acked: 0,
            late: 0,
            crashes: (0, 0),
            images: 0,
            refused: 0,
            sessions: 0,
            twin_diffs: 0,
            comparing: Default::default(),
        };
        for (i, e) in w.plan.iter().enumerate() {
            w.q.at(e.at, Ev::Top(i));
        }
        w.q.at(1, Ev::Dial { inc: 1 });
        if !faults.always {
            w.q.at(SYNC_EVERY, Ev::SyncPrimary);
        }
        if !faults.copy_sync_each {
            w.q.at(SYNC_EVERY, Ev::SyncCopy);
        }
        if compare {
            w.q.at(faults.compare_every, Ev::Compare);
        }
        w.say(Node::Server, &format!("faults {:?}", w.faults));
        w
    }

    pub(crate) fn say(&self, node: Node, s: &str) {
        oracle::say(format!("{} {} {s}", self.q.now, node.word()));
    }

    pub(crate) fn violation(&mut self, what: &str, message: String) {
        self.say(Node::Server, &format!("violation {what}: {message}"));
        self.violations.push(Failure::new(what, message));
    }

    pub(crate) fn hand(&self, node: Node) {
        self.clocks[node as usize].hand(self.q.now);
    }

    pub fn step(&mut self) -> bool {
        let Some(ev) = self.q.pop() else { return false };
        self.events += 1;
        oracle::progress(self.events, self.q.now);
        let node = ev.node(&self.plan);
        self.hand(node);
        let word = ev.word(&self.plan);
        self.say(node, &word);
        // The harness's own reading, never the simulation's.
        let began = std::time::Instant::now();
        match ev {
            Ev::Top(i) => self.top(i),
            Ev::Dial { inc } => self.dial(inc),
            Ev::Asked {
                sess,
                since,
                history,
                image,
            } => self.asked(sess, since, history, image),
            Ev::Opening { stream } => self.opening(stream),
            Ev::Turn { stream, gen } => {
                if self.streams[stream].open && self.streams[stream].gen == gen {
                    self.turn(stream);
                }
            }
            Ev::Deliver {
                sess,
                frame,
                have,
                tags,
            } => self.deliver(sess, &frame, have, tags),
            Ev::Closed { sess, why } => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.alive && s.id == sess)
                {
                    self.end_session(why);
                }
            }
            Ev::Silence { sess } => self.silence(sess),
            Ev::SyncPrimary => {
                self.sync_primary();
                self.q.after(SYNC_EVERY, Ev::SyncPrimary);
            }
            Ev::SyncCopy => {
                let d = write(&self.cdb).flush();
                match d {
                    Ok(Some(d)) => {
                        if let Err(e) = repl::unwaited(d) {
                            write(&self.cdb).fail(&e);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => self.say(Node::App, &format!("flush: {e}")),
                }
                self.q.after(SYNC_EVERY, Ev::SyncCopy);
            }
            Ev::Late { id } => self.late(id),
            Ev::Heal => {
                self.partitioned = false;
            }
            Ev::Compare => {
                self.compare_now();
                if !self.quiescing {
                    self.q.after(self.faults.compare_every, Ev::Compare);
                }
            }
            Ev::Head { n } => self.head(n),
            Ev::Compared => self.compare_due(),
            Ev::Live => {
                if self.quiescing {
                    self.q.after(LIVE_PUMP, Ev::Live);
                }
            }
        }
        self.take_handed();
        self.answer_held();
        if self.q.len() > oracle::QUEUED {
            self.violation("bounded work", format!("{} events queued", self.q.len()));
        }
        let took = began.elapsed().as_secs_f64() * 1000.0;
        if took > self.slowest.0 {
            self.slowest = (took, word.split(' ').next().unwrap_or("").to_string());
        }
        true
    }

    fn top(&mut self, i: usize) {
        if self.quiescing {
            return;
        }
        let Entry { id, top, .. } = self.plan[i].clone();
        match top {
            Top::Other(d) => self.primary_write(d),
            Top::Restart => self.primary_crash(id),
            Top::Crash { power } => self.copy_crash(id, power),
            Top::Drop => {
                for i in 0..self.streams.len() {
                    if self.streams[i].open {
                        let sess = self.streams[i].sess;
                        self.end_stream(i);
                        self.close_to(sess, "the primary dropped the stream");
                    }
                }
            }
            Top::Partition(ms) => {
                if !self.partitioned {
                    self.partitioned = true;
                    self.held_until = self.held_until.max(self.q.now + ms);
                    self.q.after(ms, Ev::Heal);
                }
            }
            Top::Clog { ms, .. } => self.held_until = self.held_until.max(self.q.now + ms),
            Top::Clock { node, by } => {
                self.clocks[node as usize].stepped += by;
                self.last_step = Some(self.q.now);
                self.since_step = 0;
            }
            Top::Schema(make) => {
                // An index over two fields: a field's own goes only with a
                // rebuild of the field.
                let q = match make {
                    true => "create index on c (k, n) @sorted",
                    false => "drop index on c (k, n)",
                };
                self.statement(q, q);
            }
            Top::Compact => self.statement("compact", "compact"),
            Top::App(_) | Top::Flap => {}
        }
    }

    /// A client's write to the primary, the three draws deciding which and
    /// how: half of them the model's (`model::primary`), over its
    /// collections as the primary holds them, run alike by the comparison's
    /// primary; the rest over `c`, where the twin may write another value
    /// and a row may be kilobytes, which a small feed lets go of.
    fn primary_write(&mut self, d: [u64; 3]) {
        self.writes += 1;
        if d[0].is_multiple_of(2) {
            let seen = Seen::of(&read(&self.pdb));
            let w = model::primary(d[1] ^ d[2].rotate_left(29), &seen);
            self.say(Node::Server, &format!("model {}", w.text()));
            return self.drawn(&w, &w);
        }
        let n = self.writes;
        let k = d[1] % 48;
        let twin = self.compare && d[2] % 1000 < self.faults.twin;
        let v = |alt: bool| match alt {
            true => format!("x{n}"),
            false => format!("w{n}"),
        };
        let q = |v: &str| match (d[0] / 2) % 10 {
            0..=4 => format!(r#"put c {{k: {k}, v: "{v}", n: {n}}}"#),
            5 | 6 => format!(r#"set c {{v: "{v}", n: {n}}} where k = {k}"#),
            7 => format!("del c where k = {k}"),
            8 => {
                let docs: Vec<String> = (0..2 + d[2] % 5)
                    .map(|j| format!(r#"{{k: {}, v: "{v}", n: {n}}}"#, (k + j) % 48))
                    .collect();
                format!("put c [{}]", docs.join(", "))
            }
            _ => {
                let big = 1_000 + (d[2] >> 10) % 6_000;
                format!(
                    r#"put c {{k: {k}, v: "{v}{}", n: {n}}}"#,
                    "b".repeat(big as usize)
                )
            }
        };
        let (theirs, ours) = (q(&v(twin)), q(&v(false)));
        if twin && theirs != ours {
            self.twin_diffs += 1;
        }
        self.statement(&theirs, &ours);
    }

    /// `primary` run by the primary, `asked` by the comparison's primary
    /// where there is one; made durable now under `--sync always`, its
    /// answer then held for the streams.
    fn statement(&mut self, primary: &str, asked: &str) {
        self.drawn(
            &Drawn::One(primary.to_string()),
            &Drawn::One(asked.to_string()),
        );
    }

    /// [`Self::statement`]'s, for a write of the model's draw: a statement,
    /// a block, `begin` and `commit` or `rollback`, or a sweep.
    fn drawn(&mut self, primary: &Drawn, asked: &Drawn) {
        let before = read(&self.pdb).change_seq();
        let (r, durable) = {
            let mut g = write(&self.pdb);
            let r = primary.run(&mut g);
            let durable = match self.faults.always && g.failure().is_none() {
                true => g.flush(),
                false => Ok(None),
            };
            (r, durable)
        };
        let after = read(&self.pdb).change_seq();
        for _ in before..after {
            self.primary_has.push(self.pinc as u32);
            self.durable_at.push(u64::MAX);
        }
        if let Some(a) = &self.asked {
            let mut g = write(a);
            let _ = asked.run(&mut g);
            if g.change_seq() != after {
                drop(g);
                self.violation(
                    "harness",
                    format!("the twin moved to another change than the primary's {after}"),
                );
            }
        }
        let said = match &r {
            Ok(None) => format!("{before}..{after}"),
            Ok(Some(e)) => format!("refused: {e}"),
            Err(e) => return self.violation("harness", format!("{e} does not parse")),
        };
        self.say(Node::Server, &format!("wrote {said}"));
        match durable {
            Ok(Some(d)) => {
                if let Err(e) = d() {
                    write(&self.pdb).fail(&e);
                }
            }
            Ok(None) => {}
            Err(e) => self.say(Node::Server, &format!("flush: {e}")),
        }
        self.note_durable();
        self.take_handed();
        self.wake_streams();
    }

    /// When each change the feed now holds durable reached the disk.
    fn note_durable(&mut self) {
        let durable = self.feed.durable().min(self.durable_at.len() as u64);
        for k in self.noted_durable..durable {
            self.durable_at[k as usize] = self.q.now;
        }
        self.noted_durable = self.noted_durable.max(durable);
    }

    /// `--sync 250`'s syncer: what was written made durable, waited on by
    /// no answer (`unwaited`).
    fn sync_primary(&mut self) {
        let d = write(&self.pdb).flush();
        match d {
            Ok(Some(d)) => {
                if let Err(e) = repl::unwaited(d) {
                    write(&self.pdb).fail(&e);
                }
            }
            Ok(None) => {}
            Err(e) => self.say(Node::Server, &format!("flush: {e}")),
        }
        self.note_durable();
        self.wake_streams();
    }

    /// The durable writes `Tee` handed over (`replication::sim::take`): the
    /// primary's held for its streams; a copy's, which no answer waits
    /// on, let go.
    fn take_handed(&mut self) {
        for unsent in sim::take() {
            if !Arc::ptr_eq(&unsent.feed, &self.feed) {
                continue;
            }
            self.next_held += 1;
            let id = self.next_held;
            self.say(Node::Server, &format!("held {id} upto {}", unsent.upto));
            self.held.push(Held {
                id,
                inc: self.pinc,
                unsent,
            });
            self.q.after(SENT_WAIT, Ev::Late { id });
        }
    }

    /// Every held answer its streams have sent goes (R-end-1): a stream
    /// keeping up that has not sent it holds it.
    fn answer_held(&mut self) {
        let mut i = 0;
        while i < self.held.len() {
            let h = &self.held[i];
            if h.inc != self.pinc {
                // Its process has gone: the answer never went.
                self.held.remove(i);
                continue;
            }
            if h.unsent.sent(false) {
                let h = self.held.remove(i);
                self.acknowledge(h, false);
                continue;
            }
            i += 1;
        }
    }

    fn late(&mut self, id: u64) {
        let Some(i) = self.held.iter().position(|h| h.id == id) else {
            return;
        };
        if self.held[i].inc != self.pinc {
            self.held.remove(i);
            return;
        }
        let h = self.held.remove(i);
        let went = h.unsent.sent(true);
        if !went {
            self.violation(
                "durable write",
                format!("write {} is held past SENT_WAIT", h.unsent.upto),
            );
        }
        self.acknowledge(h, true);
    }

    /// A durable write answered: every stream keeping up has sent it, or it
    /// is late and they lag from here (the documented window of a stream
    /// that missed `SENT_WAIT`).
    fn acknowledge(&mut self, h: Held, late: bool) {
        let upto = h.unsent.upto;
        let mut short = Vec::new();
        for s in &mut self.streams {
            let on = s.registered && s.open && Arc::ptr_eq(&s.feed, &h.unsent.feed);
            if on && !s.lagging && s.cursor < upto {
                match late {
                    true => s.lagging = true,
                    false => short.push((s.key, s.cursor)),
                }
            }
        }
        if !short.is_empty() {
            self.violation(
                "durable write",
                format!("write {upto} answered before streams keeping up sent it: {short:?}"),
            );
        }
        if late {
            self.late += 1;
            self.documented += 1;
        }
        self.acked += 1;
        self.acked_upto = self.acked_upto.max(upto);
        self.say(
            Node::Server,
            &format!("answered {} upto {upto} late={late}", h.id),
        );
    }

    /// The primary's process ends -- a crash, its power too where the seed
    /// says -- and starts again from its file: every stream gone, every
    /// held answer with them.
    fn primary_crash(&mut self, entry: u64) {
        self.crashes.0 += 1;
        for i in 0..self.streams.len() {
            if self.streams[i].open {
                let sess = self.streams[i].sess;
                self.streams[i].open = false;
                self.close_to(sess, "the primary's process ended");
            }
        }
        self.held.clear();
        let power = self.draws.fault(
            Key::new(Choice::PowerCut, entry, 1, 0),
            if self.faults.power { 500 } else { 0 },
        );
        let cut = power.then(|| {
            self.pdisk
                .power_cut(self.draws.value(Key::new(Choice::PowerCut, entry, 2, 0)))
        });
        // A process that ends runs no destructor: its database, its sink
        // and its feed are never dropped, so nothing it held reaches the
        // disk after the cut.
        let (_, said) = self.pdisk.reopen(cut);
        self.pinc += 1;
        let (db, feed) = primary_on(&self.pdisk, self.buffer);
        let p = read(&db).change_seq();
        std::mem::forget(std::mem::replace(&mut self.pdb, db));
        self.feed = feed;
        self.say(
            Node::Server,
            &format!(
                "primary reopened, power={:?}: {said}, at {p}",
                cut.map(|c| c.1)
            ),
        );
        self.primary_has.truncate(p as usize);
        self.durable_at.truncate(p as usize);
        self.noted_durable = self.noted_durable.min(p);
        // What the open took is the file's, on disk as the feed starts.
        self.note_durable();
        // R-end-1: every write answered durable is in the primary after a
        // crash.
        if p < self.acked_upto {
            self.violation(
                "durable write",
                format!(
                    "the primary opened at {p}, a write to {} answered durable",
                    self.acked_upto
                ),
            );
        }
        // R-step-1: no change the copy holds is one the primary lost.
        let c = read(&self.cdb).change_seq();
        self.same_records(1, c);
    }

    /// The copy's process ends, its power too where the plan says, and it
    /// opens again: a follower of its own.
    fn copy_crash(&mut self, entry: u64, power: bool) {
        self.crashes.1 += 1;
        if let Some(s) = self.session.take() {
            self.peer_gone(s.id);
        }
        self.cinc += 1;
        let cut = power.then(|| {
            self.cdisk
                .power_cut(self.draws.value(Key::new(Choice::PowerCut, entry, 3, 0)))
        });
        let lost = match cut {
            None => self.lose_a_record(entry),
            Some(_) => None,
        };
        let (_, said) = self.cdisk.reopen(cut);
        let (db, feed, f) = copy_on(&self.cdisk, self.faults.copy_sync_each);
        let c = read(&db).change_seq();
        // Its process runs no destructor, as the primary's.
        std::mem::forget((
            std::mem::replace(&mut self.cdb, db),
            std::mem::replace(&mut self.cfeed, feed),
            std::mem::replace(&mut self.f, f),
        ));
        self.say(
            Node::App,
            &format!(
                "copy reopened, power={:?}: {said}, at {c}",
                cut.map(|c| c.1)
            ),
        );
        if let Some(change) = lost {
            self.comparing.lost_a_record();
            // The comparison's injection: the copy's records past it are
            // read one change early, so nothing of it is the primary's.
            self.copy_has.truncate(change as usize - 1);
            self.say(Node::App, &format!("lost the record of change {change}"));
        }
        self.copy_has.truncate(c as usize);
        self.generation += 1;
        self.landed.clear();
        self.comparing.copy_gone();
        self.sampled = None;
        self.force_image = false;
        self.pause = 100;
        let inc = self.cinc;
        self.q.after(100, Ev::Dial { inc });
    }

    /// R-step-1: for every change from `from` to `to` the copy holds, the
    /// primary holds the same record -- written by the same incarnation.
    fn same_records(&mut self, from: u64, to: u64) {
        if self.compare {
            return;
        }
        let p = read(&self.pdb).change_seq();
        if to > p {
            return self.violation(
                "copy ahead",
                format!("the copy holds change {to}, its primary {p}"),
            );
        }
        for k in from.max(1)..=to {
            let (ours, theirs) = (
                self.copy_has.get(k as usize - 1),
                self.primary_has.get(k as usize - 1),
            );
            if ours != theirs {
                return self.violation(
                    "copy ahead",
                    format!(
                        "change {k}: the copy holds the record of incarnation {ours:?}, the primary {theirs:?}"
                    ),
                );
            }
        }
    }

    // ------------------------------------------------------ the copy's side

    fn dial(&mut self, inc: u64) {
        if inc != self.cinc || self.session.as_ref().is_some_and(|s| s.alive) {
            return;
        }
        if self.partitioned {
            // A dial fails fast; the follower waits its pause.
            self.say(Node::App, "dial failed: partitioned");
            return self.again();
        }
        let (since, history) = {
            let g = read(&self.cdb);
            (g.change_seq(), g.history().current())
        };
        self.next_session += 1;
        self.sessions += 1;
        let sess = self.next_session;
        self.session = Some(Sess {
            id: sess,
            since,
            alive: true,
            hello: Hello::Waiting,
            held: since,
            listening: Now.moment(),
            last_heard: self.q.now,
        });
        let delay = self.delay(sess, 0, 0);
        self.q.after(
            delay,
            Ev::Asked {
                sess,
                since,
                history,
                image: self.force_image,
            },
        );
        self.q.after(SILENCE, Ev::Silence { sess });
    }

    /// The follower connects again after its pause: 100 ms, doubled after
    /// each session that failed, 5 s at most (`Follower::run`).
    fn again(&mut self) {
        let inc = self.cinc;
        self.q.after(self.pause, Ev::Dial { inc });
        self.pause = (self.pause * 2).min(5_000);
    }

    fn end_session(&mut self, why: &str) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        if !s.alive {
            return;
        }
        s.alive = false;
        let id = s.id;
        self.say(Node::App, &format!("session {id} ended: {why}"));
        self.peer_gone(id);
        self.comparing.session_ended();
        self.again();
    }

    /// The copy has gone from session `sess`'s connection: the stream's
    /// next write meets it.
    fn peer_gone(&mut self, sess: u64) {
        for s in &mut self.streams {
            if s.sess == sess {
                s.peer_closed = true;
            }
        }
    }

    fn silence(&mut self, sess: u64) {
        let Some(s) = &self.session else { return };
        if !s.alive || s.id != sess {
            return;
        }
        let quiet = self.q.now - s.last_heard;
        if quiet >= SILENCE {
            return self.end_session("silence past SILENCE");
        }
        self.q.after(SILENCE - quiet, Ev::Silence { sess });
    }

    fn deliver(&mut self, sess: u64, frame: &[u8], have: usize, tags: Vec<u32>) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        if !s.alive || s.id != sess {
            return;
        }
        s.last_heard = self.q.now;
        if have < 9 {
            return self.end_session("a message cut in its head");
        }
        let tag = frame[0];
        let len = u64::from_le_bytes(frame[1..9].try_into().unwrap());
        if tag == b'I' {
            self.took_image(&frame[9..have], len, tags);
        } else if have < frame.len() {
            return self.end_session("a message cut part way");
        } else {
            match sim::decode(tag, frame[9..].to_vec()) {
                Ok(m) => self.took(m, tags),
                Err(e) => return self.end_session(&format!("a message that does not read: {e}")),
            }
        }
        if let Some(s) = self.session.as_mut() {
            s.listening = Now.moment();
        }
    }

    fn took(&mut self, m: Message, tags: Vec<u32>) {
        let (since, waiting, taken) = match &self.session {
            Some(s) => (
                s.since,
                matches!(s.hello, Hello::Waiting),
                matches!(s.hello, Hello::Taken),
            ),
            None => return,
        };
        match m {
            Message::Hello { .. } if !waiting => {
                self.end_session("a second hello");
            }
            Message::Writes { .. } | Message::Alive { .. } if !taken => {
                self.end_session("a message before the hello and its image");
            }
            Message::Hello { time_ms, .. } => match self.f.took_hello(m, since, &Now) {
                Ok(g) if g.image => {
                    if let Some(s) = self.session.as_mut() {
                        s.hello = Hello::Image(g, sample(time_ms));
                    }
                }
                Ok(g) => {
                    self.sampled_now(sample(time_ms));
                    // R-step-2: the copy stands where it asked from, on its
                    // primary's lineage.
                    let at = read(&self.cdb).change_seq();
                    if at != since || g.seq != since {
                        self.violation(
                            "position",
                            format!(
                                "a hello at {} took the copy at {at}, which asked from {since}",
                                g.seq
                            ),
                        );
                    }
                    self.same_lineage();
                    if let Some(s) = self.session.as_mut() {
                        s.hello = Hello::Taken;
                    }
                }
                Err(e) => self.end_session(&format!("hello refused: {e}")),
            },
            Message::Writes {
                first,
                times,
                records,
            } => self.took_writes(first, &times, &records, tags),
            Message::Alive { durable, time_ms } => {
                let (held, listening) = match &self.session {
                    Some(s) => (s.held, s.listening),
                    None => return,
                };
                // As `Lag::alive` judges it: a keep-alive the copy waited
                // for, every message before read, holding the disk's last.
                let waited = Now.moment().saturating_duration_since(listening);
                if durable <= held && waited >= sim::UNQUEUED {
                    self.sampled_now(sample(time_ms));
                }
                self.f.took_alive(durable, time_ms, held, listening, &Now);
            }
            Message::End(why) => self.end_session(&format!("the primary ended: {why}")),
            Message::Image(_) => self.end_session("an image unframed"),
        }
    }

    fn took_image(&mut self, bytes: &[u8], len: u64, tags: Vec<u32>) {
        let promised = self
            .session
            .as_mut()
            .map(|s| std::mem::replace(&mut s.hello, Hello::Waiting));
        let Some(Hello::Image(g, hello)) = promised else {
            return self.end_session("an image no hello promised");
        };
        let seq = g.seq;
        let mut force = self.force_image;
        let r = self.f.took_image(g, &mut &bytes[..], len, &mut force, &Now);
        self.force_image = force;
        match r {
            Ok(true) => {
                self.sampled_now(hello);
                self.images += 1;
                self.generation += 1;
                self.landed.clear();
                self.copy_has = tags;
                let at = read(&self.cdb).change_seq();
                if at != seq {
                    self.violation(
                        "position",
                        format!("an image of change {seq} left the copy at {at}"),
                    );
                }
                self.same_lineage();
                self.same_records(1, at);
                if let Some(s) = self.session.as_mut() {
                    s.held = at;
                    s.hello = Hello::Taken;
                }
                self.comparing.image_at(at);
                self.comparing_landed();
            }
            Ok(false) => self.end_session("halted"),
            Err(e) => self.end_session(&format!("image not taken: {e}")),
        }
    }

    fn took_writes(&mut self, first: u64, times: &[u64], records: &[u8], tags: Vec<u32>) {
        let before = read(&self.cdb).change_seq();
        let last = first + tags.len() as u64 - 1;
        let len_before = self.cdisk.file().bytes.len();
        self.comparing
            .before_writes(&self.cdb, first, last, records);
        let mut force = self.force_image;
        let r = self.f.took_writes(first, times, records, &mut force, &Now);
        self.force_image = force;
        let at = read(&self.cdb).change_seq();
        match r {
            Ok(held) => {
                // R-step-2: the copy moves by the records it landed, to
                // the change its primary numbered them to.
                if held != last || at != last {
                    self.violation(
                        "position",
                        format!(
                            "writes {first} to {last} left the copy at {at} (it said {held}), from {before}"
                        ),
                    );
                }
                self.copy_has.truncate(first as usize - 1);
                self.copy_has.extend_from_slice(&tags);
                self.same_records(first, at);
                if let Some(s) = self.session.as_mut() {
                    s.held = held;
                }
                let len_after = self.cdisk.file().bytes.len();
                if first == last && len_after > len_before {
                    self.landed.push(Landed {
                        from: len_before,
                        to: len_after,
                        change: last,
                        generation: self.generation,
                    });
                }
                self.comparing.landed_writes();
                self.lag_after();
                self.comparing_landed();
            }
            Err(e) => {
                self.refused += 1;
                if at != before {
                    self.violation(
                        "position",
                        format!("writes {first} to {last}, refused, moved the copy from {before} to {at}"),
                    );
                }
                self.comparing.refused_writes();
                self.end_session(&format!("writes refused: {e}"));
            }
        }
    }

    /// R-step-2: following, its lineage is its primary's.
    fn same_lineage(&mut self) {
        let ours = read(&self.cdb).history().lineage.clone();
        let theirs = read(&self.pdb).history().lineage.clone();
        if ours != theirs {
            self.violation(
                "position",
                format!("the copy's lineage {ours:?} is not its primary's {theirs:?}"),
            );
        }
    }

    /// The copy's floor took a sample, `across` (`sample`).
    fn sampled_now(&mut self, across: i128) {
        self.sampled = Some(across);
        self.since_step += 1;
    }

    /// R-step-3: a copy's lag, read as it has landed writes, is never more
    /// than a message's delay short of how far it truly trails its
    /// primary's disk -- 0 holding every write on it, else how long, by
    /// the primary's clock, the first it lacks has been there -- but
    /// inside a step of either clock's documented window: `STEP_WINDOW`,
    /// or until the floor has taken two samples after it, which a stream
    /// busy and connected sends none of. That message is
    /// the latest its floor sampled: its reading is this clock less the
    /// floor less the latest stamp it took -- a write it holds, appended
    /// before the first it lacks reached the disk, or a keep-alive that
    /// found it holding the disk's last write, said before that write
    /// reached it -- and the floor is the least of its samples, the latest
    /// among them (`Lag::side_by_side`). That sample's delay is read
    /// against the two clocks' difference now, so a drift or a step of
    /// either since moves it as it moves the reading: no wider bound, the
    /// longest delay of the run's -- a partition's hold among them -- hid
    /// a lag read 0 at every seed.
    fn lag_after(&mut self) {
        if self.compare {
            return;
        }
        let lag = self.f.lag_ms();
        let c = read(&self.cdb).change_seq() as usize;
        let primary = self.clocks[Node::Server as usize];
        let trails = match self.durable_at.get(c) {
            Some(&on_disk) if on_disk <= self.q.now => {
                primary.monotonic(self.q.now) - primary.monotonic(on_disk)
            }
            _ => 0,
        };
        let apart = i128::from(self.clocks[Node::App as usize].wall(self.q.now))
            - i128::from(primary.wall(self.q.now));
        let delay = self.sampled.map_or(0, |across| across - apart);
        if i128::from(lag) + delay + i128::from(LAG_TOLERANCE) >= i128::from(trails) {
            return;
        }
        let what = format!(
            "the copy's lag reads {lag} ms, it trails its primary by {trails} ms, the latest message its floor sampled took {delay} ms"
        );
        match self.last_step {
            Some(t) if self.q.now - t < STEP_WINDOW || self.since_step < 2 => {
                self.documented += 1;
                self.say(
                    Node::App,
                    &format!(
                        "documented: {what}, a clock stepped at {t}, {} samples since",
                        self.since_step
                    ),
                );
            }
            _ => self.violation("lag", what),
        }
    }

    // ----------------------------------------------------- the primary's side

    /// A message's delay on the link, keyed by the session and its number.
    fn delay(&mut self, sess: u64, n: u64, c: u64) -> u64 {
        crate::net::Net::delay(&mut self.draws, self.faults.long_delay, sess, n, c)
    }

    /// A message sent on stream `i`: framed, its fate drawn by its key --
    /// cut part way, come twice -- and delivered in its connection's order,
    /// held while the link is. When its write is done: now, or once enough
    /// of what is on its way has arrived to make [`SOCKET`]'s room for it.
    fn send(&mut self, i: usize, tag: u8, parts: &[&[u8]], tags: Vec<u32>) -> u64 {
        let mut frame = Vec::new();
        repl::message(&mut frame, tag, parts).expect("a message into memory");
        let (sess, n) = {
            let s = &mut self.streams[i];
            s.sent += 1;
            (s.sess, s.sent)
        };
        let cut = self
            .draws
            .fault(Key::new(Choice::StreamCut, sess, n, 0), self.faults.cut);
        let have = match cut {
            true => self
                .draws
                .below(Key::new(Choice::StreamCut, sess, n, 1), frame.len() as u64)
                as usize,
            false => frame.len(),
        };
        let twice = tag == b'W'
            && !cut
            && self
                .draws
                .fault(Key::new(Choice::Twice, sess, n, 0), self.faults.twice);
        let delay = self.delay(sess, n, 1);
        let at = (self.q.now + delay)
            .max(self.streams[i].last_delivery)
            .max(self.held_until);
        self.streams[i].last_delivery = at;
        let copies = if twice { 2 } else { 1 };
        for _ in 0..copies {
            self.q.at(
                at,
                Ev::Deliver {
                    sess,
                    frame: frame.clone(),
                    have,
                    tags: tags.clone(),
                },
            );
        }
        if cut {
            // The connection broke where the message did.
            self.streams[i].peer_closed = true;
            self.q.at(
                at,
                Ev::Closed {
                    sess,
                    why: "the connection cut",
                },
            );
        }
        let now = self.q.now;
        let s = &mut self.streams[i];
        s.inflight.retain(|&(at, _)| at > now);
        s.inflight.push((at, frame.len()));
        let mut held: usize = s.inflight.iter().map(|&(_, n)| n).sum();
        let mut done = now;
        for &(at, n) in &s.inflight {
            if held <= SOCKET {
                break;
            }
            held -= n;
            done = at;
        }
        done
    }

    /// The connection to session `sess` ends from the primary's side: the
    /// copy hears it after the bytes on their way.
    fn close_to(&mut self, sess: u64, why: &'static str) {
        let last = self
            .streams
            .iter()
            .filter(|s| s.sess == sess)
            .map(|s| s.last_delivery)
            .max()
            .unwrap_or(0);
        let delay = self.delay(sess, 1 << 32, 2);
        let at = (self.q.now + delay).max(last).max(self.held_until);
        self.q.at(at, Ev::Closed { sess, why });
    }

    /// A session's request reaches the primary: `send`'s judgement of where
    /// the copy stands (`replication::sim::open`).
    fn asked(&mut self, sess: u64, since: u64, history: u64, image: bool) {
        let asking = Asking {
            since,
            history,
            image,
            alone: false,
        };
        let opened = match sim::open(&self.pdb, &self.feed, asking, true) {
            Ok(o) => o,
            Err(e) => {
                self.say(Node::Server, &format!("500: {e}"));
                return self.close_answered(sess, "answered 500");
            }
        };
        self.say(
            Node::Server,
            &format!(
                "opened at {} image={} epoch={}",
                opened.seq,
                opened.image.is_some(),
                opened.epoch
            ),
        );
        self.streams.push(Strm {
            sess,
            inc: self.pinc,
            feed: Arc::clone(&self.feed),
            key: 0,
            opened: Some(opened),
            deadline: Now.moment() + DURABLE_WAIT,
            turns: None,
            registered: false,
            cursor: 0,
            lagging: false,
            wait: None,
            gen: 0,
            open: true,
            peer_closed: false,
            sent: 0,
            last_delivery: 0,
            inflight: Vec::new(),
            writing: None,
        });
        self.opening(self.streams.len() - 1);
    }

    fn close_answered(&mut self, sess: u64, why: &'static str) {
        let delay = self.delay(sess, 0, 3);
        self.q.after(delay, Ev::Closed { sess, why });
    }

    /// A stream's opening: its image waits for the disk (`image_waits`),
    /// then the hello and the image go out and its turns begin, the stream
    /// a sender durable writes wait for.
    fn opening(&mut self, i: usize) {
        let s = &self.streams[i];
        if !s.open || s.inc != self.pinc || s.opened.is_none() {
            return;
        }
        let opened = s.opened.as_ref().unwrap();
        if opened.image.is_some() {
            match sim::image_waits(&s.feed, opened, s.deadline, &Now) {
                None => {}
                Some(Turn::Wait(_)) => {
                    // `Wait::Disk`: 100 ms, or the disk's next write.
                    self.q.after(100, Ev::Opening { stream: i });
                    return;
                }
                Some(_) => {
                    let sess = s.sess;
                    self.streams[i].open = false;
                    return self.close_answered(sess, "answered 503");
                }
            }
        }
        let opened = self.streams[i].opened.take().unwrap();
        let key = repl::fresh_id();
        let hello = sim::hello(&self.streams[i].feed, &opened);
        let _ = self.send(i, b'H', &[&hello], Vec::new());
        if let Some(image) = &opened.image {
            let tags = self.primary_has[..opened.seq as usize].to_vec();
            let _ = self.send(i, b'I', &[image], tags);
        }
        let feed = Arc::clone(&self.streams[i].feed);
        feed.sending_standby(key, opened.seq, true);
        let turns = Turns::new(key, opened.seq, opened.epoch, true, opened.tail, &Now);
        let s = &mut self.streams[i];
        (s.key, s.turns, s.registered, s.cursor) = (key, Some(turns), true, opened.seq);
        self.turn(i);
    }

    /// A stream's turns (`Turns::turn`), as `send` takes them, up to
    /// [`TURNS_AN_EVENT`] an event.
    fn turn(&mut self, i: usize) {
        if !self.streams[i].open || self.streams[i].inc != self.pinc {
            return;
        }
        if self.streams[i].peer_closed {
            // Its next write fails: the stream ends.
            return self.end_stream(i);
        }
        self.streams[i].wait = None;
        if let Some(last) = self.streams[i].writing.take() {
            // Its `W` is out, the socket having made room for it.
            let s = &mut self.streams[i];
            if let Some(t) = s.turns.as_mut() {
                t.wrote(&s.feed, last);
            }
            s.cursor = last;
        }
        for _ in 0..TURNS_AN_EVENT {
            let feed = Arc::clone(&self.streams[i].feed);
            let turn = match self.streams[i].turns.as_mut() {
                Some(t) => t.turn(&feed, &Now, never),
                None => return,
            };
            match turn {
                Turn::Writes {
                    first,
                    last,
                    times,
                    records,
                } => {
                    let n = times.len() as u64;
                    let tags = self.primary_has[first as usize - 1..last as usize].to_vec();
                    self.say(Node::Server, &format!("W {first}..{last}"));
                    let done = self.send(
                        i,
                        b'W',
                        &[&repl::u64s(&[first, n]), &repl::u64s(&times), &records],
                        tags,
                    );
                    let s = &mut self.streams[i];
                    if done > self.q.now {
                        // Its write waits for the socket's room.
                        s.writing = Some(last);
                        s.gen += 1;
                        let gen = s.gen;
                        self.q.at(done, Ev::Turn { stream: i, gen });
                        return;
                    }
                    if let Some(t) = s.turns.as_mut() {
                        t.wrote(&feed, last);
                    }
                    s.cursor = last;
                }
                Turn::Alive(body) => {
                    let _ = self.send(i, b'K', &[&body], Vec::new());
                    if let Some(t) = self.streams[i].turns.as_mut() {
                        t.told(&Now);
                    }
                }
                Turn::Wait(Wait::Write { after, .. } | Wait::Disk { after, .. }) => {
                    // Every write on disk sent: caught up, it is waited for
                    // again (`Feed::sent`'s `caught_up`).
                    let s = &mut self.streams[i];
                    s.lagging = false;
                    s.wait = Some((after, self.q.now));
                    s.gen += 1;
                    let gen = s.gen;
                    self.q.after(ALIVE, Ev::Turn { stream: i, gen });
                    return;
                }
                Turn::End(why) => {
                    if let Some(why) = why {
                        self.say(Node::Server, &format!("E {why}"));
                        let _ = self.send(i, b'E', &[why.as_bytes()], Vec::new());
                    }
                    let sess = self.streams[i].sess;
                    self.end_stream(i);
                    return self.close_to(sess, "the stream ended");
                }
            }
        }
        let gen = self.streams[i].gen;
        self.q.after(0, Ev::Turn { stream: i, gen });
    }

    fn end_stream(&mut self, i: usize) {
        let s = &mut self.streams[i];
        if !s.open {
            return;
        }
        s.open = false;
        if s.registered {
            sim::stopped(&s.feed, s.key);
            s.registered = false;
        }
    }

    /// A stream waiting for a write turns once the disk holds one after
    /// what it sent (`Feed::wait`'s wake).
    fn wake_streams(&mut self) {
        let durable = self.feed.durable();
        for (i, s) in self.streams.iter_mut().enumerate() {
            if s.open && s.inc == self.pinc {
                if let Some((after, _)) = s.wait {
                    if durable > after {
                        s.wait = None;
                        s.gen += 1;
                        self.q.after(
                            0,
                            Ev::Turn {
                                stream: i,
                                gen: s.gen,
                            },
                        );
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ the end

    /// The liveness phase: faults stop, the network heals, and the run goes
    /// on, bounded by progress -- the copy closer to its primary each ten
    /// minutes -- up to 48 hours, until it settles.
    pub fn quiesce(&mut self) {
        self.quiescing = true;
        self.faults = self.faults.calm();
        let fired = self.draws.fired.len();
        self.q.retain(|e| !matches!(e, Ev::Top(_) | Ev::Heal));
        self.partitioned = false;
        self.held_until = 0;
        // What `--sync 250` would sync by now, synced.
        self.hand(Node::Server);
        if !self.faults.always {
            self.sync_primary();
        }
        if self.session.as_ref().is_none_or(|s| !s.alive) {
            self.pause = 100;
            let inc = self.cinc;
            self.q.after(0, Ev::Dial { inc });
        }
        self.q.after(0, Ev::Live);
        let until = self.q.now + LIVENESS;
        let behind = |w: &World| {
            read(&w.pdb)
                .change_seq()
                .saturating_sub(read(&w.cdb).change_seq())
        };
        let (mut mark, mut was) = (self.q.now + PROGRESS, behind(self));
        while let Some(at) = self.q.peek() {
            if at > until {
                break;
            }
            if at > mark {
                let now = behind(self);
                if now > 0 && now >= was {
                    self.stuck = true;
                    break;
                }
                (mark, was) = (mark + PROGRESS, now);
            }
            self.step();
            if self.settled() {
                break;
            }
        }
        self.settled_at = self.q.now;
        if let Some(k) = self.draws.fired.get(fired) {
            let n = self.draws.fired.len() - fired;
            self.violation(
                "fault after the faults stopped",
                format!(
                    "{n} faults fired in the liveness phase, the first {}",
                    k.text()
                ),
            );
        }
    }

    pub(crate) fn settled(&self) -> bool {
        let p = read(&self.pdb).change_seq();
        self.session
            .as_ref()
            .is_some_and(|s| s.alive && matches!(s.hello, Hello::Taken))
            && read(&self.cdb).change_seq() == p
            && self.feed.durable() == p
            && self.held.is_empty()
            && self.comparing.idle()
    }

    /// What must hold once the run has settled.
    pub(crate) fn check_end(&mut self) -> std::result::Result<(), Failure> {
        if let Some(v) = self.violations.first() {
            let mut v = v.clone();
            v.message = format!(
                "{} (one of {} step checks failed)",
                v.message,
                self.violations.len()
            );
            return Err(v);
        }
        let (p, c) = (read(&self.pdb).change_seq(), read(&self.cdb).change_seq());
        if !self.settled() {
            let stuck = if self.stuck {
                ", ten minutes without progress"
            } else {
                ""
            };
            return Err(Failure::new(
                "liveness",
                format!(
                    "the copy stands at {c}, its primary at {p} (on disk {}), connected {:?}, {} answers held, at {}{stuck}",
                    self.feed.durable(),
                    self.session
                        .as_ref()
                        .map(|s| (s.alive, matches!(s.hello, Hello::Taken))),
                    self.held.len(),
                    self.settled_at
                ),
            ));
        }
        if self.compare {
            return self.compare_end();
        }
        // R-end-1: every write answered durable is in the primary and,
        // caught up, in the copy.
        if p < self.acked_upto || c < self.acked_upto {
            return Err(Failure::new(
                "durable write",
                format!(
                    "a write to {} answered durable; the primary holds {p}, the copy {c}",
                    self.acked_upto
                ),
            ));
        }
        self.same_records(1, c);
        if let Some(v) = self.violations.first() {
            return Err(v.clone());
        }
        // R-end-2: at the primary's change, the same state.
        let (ours, theirs) = (read(&self.cdb).digest(), read(&self.pdb).digest());
        let (ours, theirs) = match (ours, theirs) {
            (Ok(a), Ok(b)) => (a, b),
            (a, b) => {
                return Err(Failure::new(
                    "same state",
                    format!(
                        "a digest does not read: copy {:?}, primary {:?}",
                        a.err(),
                        b.err()
                    ),
                ))
            }
        };
        if ours != theirs || scan(&read(&self.cdb)) != scan(&read(&self.pdb)) {
            return Err(Failure::new(
                "same state",
                format!("at change {p} the copy's digest is {ours:?}, its primary's {theirs:?}"),
            ));
        }
        Ok(())
    }

    pub(crate) fn stats(&self) -> String {
        format!(
            "writes={} acked={} late={} primary_crashes={} copy_crashes={} sessions={} images={} refused={} documented={} settled_at={}{}",
            self.writes,
            self.acked,
            self.late,
            self.crashes.0,
            self.crashes.1,
            self.sessions,
            self.images,
            self.refused,
            self.documented,
            self.settled_at,
            self.comparing.stats(self.twin_diffs),
        )
    }
}

/// One run of the follow subject, or of the comparison's (`compare`).
pub fn run_as(ask: &Ask, compare: bool) -> Outcome {
    oracle::start(ask.trace);
    let mut plan = match &ask.plan {
        Some(p) => p.clone(),
        None => draw_plan(&ask.subject, ask.seed, ask.steps),
    };
    let mut w = World::new(ask, &plan, compare);
    let until = match plan.until {
        Some(u) => u,
        None => {
            while w.events < ask.steps && w.step() {}
            w.q.now
        }
    };
    while w.q.peek().is_some_and(|t| t <= until) {
        w.step();
    }
    plan.until = Some(until);
    plan.entries.retain(|e| e.at <= until);
    let faults = format!("{:?}", w.faults);
    w.quiesce();
    let verdict = w.check_end().err();
    w.say(Node::Server, &format!("verdict {verdict:?}"));
    // Every disk's bytes, so an order that reaches a file and no event
    // differs between two runs.
    let disks = [("primary", &w.pdisk), ("copy", &w.cdisk)].map(|(name, d)| {
        let file = d.file();
        oracle::hash_bytes(&file.bytes);
        let mut h = crate::Hash::default();
        h.bytes(&file.bytes);
        (name, h.0)
    });
    Outcome {
        hash: oracle::hash(),
        verdict,
        events: w.events,
        stats: w.stats(),
        faults,
        plan,
        fired: std::mem::take(&mut w.draws.fired),
        slowest: format!("{}:{:.1}ms", w.slowest.1, w.slowest.0),
        disks: disks.to_vec(),
        skeleton: None,
    }
}

pub fn run(ask: &Ask) -> Outcome {
    run_as(ask, false)
}

impl World {
    /// The comparison's injection at a copy's crash: the bytes of one
    /// record the copy landed alone taken from its file before it opens
    /// again, as a compact that dropped a row would leave it -- where the
    /// file still holds them where they were landed, and opens without
    /// them one change short. Only where its last record was one write
    /// alone too: standing one change short, the copy is then where a
    /// record of its primary's ends, and takes the next again over what it
    /// holds. One short inside a record of several writes is no place a
    /// copy stands -- it lands records whole -- and its primary's feed
    /// takes the place (`serves`) where its turn refuses it, so the copy
    /// asks it again without an image for good. A row's record alone: one
    /// of a schema's change taken out -- the model's `alter`, an index --
    /// would leave the copy another schema than its primary's, which no
    /// compact leaves, and its next writes refused as laid out for
    /// another. The change the record taken ended at.
    fn lose_a_record(&mut self, entry: u64) -> Option<u64> {
        if !self.compare {
            return None;
        }
        let d = mix(self.seed ^ mix(entry ^ 0x105e));
        if d % 1000 >= self.faults.lost {
            return None;
        }
        let c = read(&self.cdb).change_seq();
        let ends_alone = self
            .landed
            .last()
            .is_some_and(|l| l.change == c && l.generation == self.generation);
        let before: Vec<&Landed> = self
            .landed
            .iter()
            .filter(|l| l.change < c && l.generation == self.generation)
            .collect();
        if !ends_alone || before.is_empty() {
            return None;
        }
        let pick = before[(d >> 16) as usize % before.len()];
        let (from, to, change) = (pick.from, pick.to, pick.change);
        let mut f = self.cdisk.file();
        if to > f.bytes.len() {
            return None;
        }
        let mut cut = f.bytes.clone();
        cut.drain(from..to);
        let mut probe = Database::new();
        let at = match probe.load(&cut) {
            Ok(_) => probe.change_seq(),
            Err(_) => return None,
        };
        let mut whole = Database::new();
        if whole.load(&f.bytes).is_err() || at + 1 != whole.change_seq() {
            return None;
        }
        let schemas = |db: &Database| {
            db.collection_names()
                .into_iter()
                .map(|n| db.collection(&n).map(|c| (*c.schema).clone()).ok())
                .collect::<Vec<_>>()
        };
        if schemas(&probe) != schemas(&whole) {
            return None;
        }
        f.synced = f.synced.min(cut.len());
        f.bytes = cut;
        Some(change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seed's plan reads back as written, and names the follow subject.
    #[test]
    fn a_follow_plan_reads_back() {
        let p = draw_plan("follow", 7, 300);
        assert!(!p.entries.is_empty());
        let mut q = p.clone();
        q.until = Some(1);
        assert_eq!(Plan::parse(&q.text()), Ok(q));
    }
}
