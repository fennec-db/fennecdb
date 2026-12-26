//! Log shipping: a primary streams the writes it appends to its file, and a
//! replica applies them to its own.
//!
//! **What is sent.** A primary's file is its log: an image, then each write
//! appended as a record. A replica is sent those records, whole and in
//! order, and applies each the way the write path made it
//! ([`Database::apply`]); its own file ends up holding the same records, so
//! it reopens where it stopped and asks for the rest. A replica too far
//! behind for the primary's buffer -- or on a history the primary's does
//! not continue ([`History`]) -- is sent an image instead.
//!
//! **Only what is on the primary's disk.** A record reaches the feed when it
//! is appended and leaves it once an fsync has covered it. A primary that
//! crashes therefore comes back holding every write any replica was sent,
//! and no replica ever has to be told to forget one. The price is latency:
//! under `--sync 250` a write reaches the replicas up to 250 ms later, under
//! `--sync always` right after its own fsync. `--sync off` makes nothing
//! durable before shutdown, so a server with replicas refuses it.
//!
//! **A durable write is answered once every stream has sent it.** Under
//! `--sync always` the answer waits, after the fsync, until each replica's
//! stream has written the record into its socket ([`Feed::wait_sent`],
//! [`SENT_WAIT`] at most): sent after the answer, a write the client was
//! told about was lost whenever the primary died between the two -- 3 runs
//! in 60 of Trellis's node killed under eight writers. Bytes a socket holds
//! reach the replica after the process that wrote them is killed; a machine
//! that dies takes them with it, so this is the process's guarantee, not
//! the machine's. A stream that misses the wait is not waited for again
//! until it has caught up, so a replica that stalls costs the writes one
//! wait, not one each.
//!
//! **Positions are change numbers.** Every write moves the change counter by
//! one, on the primary as on its replicas: a replica's position is its own
//! counter, a subscriber's cursor means the same change on either, and a
//! replica of a replica is fed exactly as its primary was.
//!
//! ## Wire format
//!
//! `GET /_replication?since=<seq>&history=<id, hex>` with
//! `Authorization: Bearer <replication token>` answers with a stream of
//! messages, `[tag: u8][length: u64 LE][payload]`:
//!
//! ```text
//! H  hello   [version: 1][image: u8][seq u64][durable u64][time_ms u64][history]
//! I  image   the database as of the hello's seq (when `image` is 1)
//! W  writes  [first seq u64][n u64][n x time_ms u64][n records]
//! K  alive   [seq u64][durable u64][time_ms u64]
//! E  end     why, in UTF-8; the stream closes after it
//! ```
//!
//! A write's time is when the primary appended it, which is what a restore
//! to a moment goes by (see fennec-archive's `archive`).
//!
//! `&image=1` asks for an image whatever the positions say: a replica sends
//! it after a record it could not apply.

use crate::crypto::ct_eq;
use crate::http::answer::Body;
use crate::http::{Request, Response};
use fennec_core::engine::PinnedImage;
use fennec_core::prelude::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

pub mod compare;
mod standing;
pub use standing::{comparisons, Compared, Outcome, Stood};

/// Default size of a primary's feed. A replica that falls further behind is
/// sent an image. 64 MiB holds ~20 000 writes of a 768-dimension document,
/// about a minute of a sustained 300 writes/s.
pub const DEFAULT_BUFFER: usize = 64 << 20;

/// The feed is kept and dropped a chunk at a time: this much, or an eighth
/// of a smaller buffer, so that one still drops its oldest writes first.
const CHUNK: usize = 1 << 20;

/// The records one `W` message carries, at most; a larger record goes alone.
/// It is also what a replica applies under one hold of its write lock.
pub const MESSAGE: usize = 1 << 20;

/// The longest message a stream carries, an image or writes: an image is
/// the whole database, and a block's record goes alone however long it is
/// -- a block past 16 MB spills into its primary's file, and the feed
/// sends it whole ([`fennec_core::engine::landed_block`]). Past it is a
/// stream that lost its place, or no primary.
pub const LONGEST: u64 = 1 << 40;

/// The longest of the other messages -- a hello, a keep-alive, an end, a
/// node's word of a tenant's lineage or its leaving: a keep-alive is 24
/// bytes, and a hello's lineage an entry of 18 bytes at the most for each
/// promotion its database had, some 58 000 of them in this.
pub const SHORT: u64 = MESSAGE as u64;

/// What a message's body is given of memory before its bytes come: a
/// stream's writes in one message where no record goes alone --
/// [`MESSAGE`] of records and a time for each, fewer bytes than its record
/// -- so a steady stream's message is one allocation of its length, as it
/// always was. Past it the body grows as its bytes come.
const FIRST: usize = 2 * MESSAGE + 16;

/// A stream with nothing to send says so this often: the replica learns the
/// primary is there, and how far it has got. A stream behind says how far
/// its disk has got this often too, after the writes it sends. Public for a
/// router, which reads a promoted copy's last contact against it.
pub const ALIVE: Duration = Duration::from_secs(2);

/// A replica that hears nothing for this long takes the primary for gone and
/// connects again.
pub const SILENCE: Duration = Duration::from_secs(10);

/// How long a connection to the primary may take: its name's lookup, then
/// the connect to each address it stands for ([`crate::dial::connect`]).
pub(crate) const CONNECT: Duration = Duration::from_secs(5);

/// An image is sent once the primary's disk holds it; a primary whose disk
/// does not get there in this long is not sending it.
pub(crate) const DURABLE_WAIT: Duration = Duration::from_secs(30);

pub const VERSION: u8 = 1;

/// How long a durable write waits for the streams to send it. A stream
/// sends within microseconds of the fsync; one that has not in this long is
/// stalled -- its replica not reading, or its socket full -- and the write
/// is answered without it.
pub const SENT_WAIT: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The wall clock in milliseconds since the epoch, 0 before it: a write's
/// time (`Feed::push`), a hello's and a keep-alive's, a copy's lag, a
/// comparison's end ([`compare`]). Read through the engine's clock
/// (`fennec_core::time::now_ms`), the system's in every build but a
/// simulation's, which reads the one its scheduler handed the thread
/// (`time::sim`): every value it gives is a stamp or a lag, data a run's
/// trace and disks hold, never a judgement of the kind a cfg alone may
/// move. Measured, it costs a write 5 instructions more in `Feed::push`
/// -- both readings and a select, clamped at 0, where the system's read
/// there took a branch on the epoch: the gate's `repl-land` +5 an op of
/// 251 476 -- and the release server 64 bytes of text.
fn now_ms() -> u64 {
    fennec_core::time::now_ms().map_or(0, |ms| u64::try_from(ms).unwrap_or(0))
}

/// The two clocks replication's steps read -- the follower's
/// ([`Follower::took_writes`]) and the stream's turn (`Turns::turn`) --
/// handed to each step rather than read inside it, so that a simulation
/// runs the steps on clocks of its own: the wall clock's milliseconds since
/// the epoch (`at_ms`), which stamps and a copy's lag are counted in, and
/// the monotonic clock's moment, which a copy's contact and a stream's
/// [`ALIVE`] are.
///
/// A step reads them where its code read the system's, never once before
/// it: a copy's lag is read once a message is applied and synced, its
/// contact after a hello's image is loaded, and a value read before the
/// step would have moved both earlier by the apply, the fsync or the load;
/// a stream reads the monotonic clock once a `W`, which a value a turn
/// would have read on every turn. A server's are [`SystemClocks`].
#[doc(hidden)]
pub trait Clocks {
    /// The wall clock, milliseconds since the epoch.
    fn at_ms(&self) -> u64;
    /// The monotonic clock.
    fn moment(&self) -> Instant;
}

/// The system's clocks: what a server's follower and streams read.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClocks;

impl Clocks for SystemClocks {
    #[inline(always)]
    fn at_ms(&self) -> u64 {
        now_ms()
    }
    #[inline(always)]
    fn moment(&self) -> Instant {
        Instant::now()
    }
}

/// The id of a history forked from `history` -- a promotion, a restore
/// ([`fennec_core::history::History::fork_id`]).
pub fn fork_id(history: &fennec_core::history::History, fresh: u64) -> u64 {
    history.fork_id(fresh)
}

/// The lineage of a history: the top half of its first id, which every
/// fork keeps ([`fork_id`]) and a database made anew does not. `None` for
/// the root, which names nothing.
pub fn lineage_of(history: &fennec_core::history::History) -> Option<u32> {
    history.lineage.first().map(|&(id, _)| (id >> 32) as u32)
}

/// A lineage as a router and a node pass it: 8 hex digits.
pub fn lineage_text(lineage: u32) -> String {
    format!("{lineage:08x}")
}

/// A lineage passed as 8 hex digits.
pub fn parse_lineage(text: &str) -> Option<u32> {
    (text.len() == 8)
        .then(|| u32::from_str_radix(text, 16).ok())
        .flatten()
}

/// A history id nobody else holds: 64 bits from the operating system's
/// randomness (`RandomState` is seeded from it), never 0 -- the root's. A
/// simulation's build draws it from the run where the thread was handed a
/// draw (`sim::ids`).
pub fn fresh_id() -> u64 {
    #[cfg(fennec_sim)]
    if let Some(id) = sim::drawn_id() {
        return id;
    }
    fennec_core::history::fresh_id()
}

/// Where a stream's reader stands, judged against the database and the
/// feed at one moment: the change its stream starts at (`$seq`), the
/// history (`$lineage`) and the feed's start (`$epoch`) it is on, the
/// image it is sent, pinned (`$image`), and the records of the file it
/// reads first (`$tail`), each bound in the caller's scope. [`send`]'s
/// first step, and a simulation's (`sim::open`). A macro, not a function:
/// as a function inlined into `send` it moved the release `fennec-server`'s
/// `__text` by 320 bytes (macOS arm64); expanded, `send` is the tokens it
/// was.
macro_rules! judged {
    ($db:ident, $feed:ident, $since:ident, $history:ident, $force:ident, $sums:ident
        => $seq:ident, $lineage:ident, $epoch:ident, $image:ident, $tail:ident) => {
        // Where the replica stands is judged against the database and the feed
        // at one moment, under the read lock: a write in between would leave
        // the image or the cursor one record off.
        //
        // A place the ring no longer holds -- a primary opened again after a
        // crash, a replica that fell behind it -- may be in the file, after its
        // image, with a time for each record beside it ([`FileTail`]): looked
        // for once the lock is let go, the walk being the file's, and an image
        // pinned under it again only where the file has no such place.
        // An image of what has landed: a block's writes reach the replica as
        // the record it lands as, or never. Pinned, and written out once the
        // lock is let go ([`image_message`]); plain where the follower reads no
        // sums.
        let image_now = || {
            let g = $crate::held::read($db);
            (
                g.change_seq(),
                g.history().clone(),
                $feed.epoch(),
                Some(g.pin_image(!$sums)),
            )
        };
        let mut $tail = None;
        let judged = {
            let g = $crate::held::read($db);
            let now = g.change_seq();
            let epoch = $feed.epoch();
            let continues = !$force && g.history().continues($history, $since, now);
            if continues && $feed.serves($since) {
                Ok(($since, g.history().clone(), epoch, None))
            } else if continues && $since < now {
                Err((g.history().clone(), epoch))
            } else {
                Ok((now, g.history().clone(), epoch, Some(g.pin_image(!$sums))))
            }
        };
        let ($seq, $lineage, $epoch, $image) = match judged {
            Ok(judged) => judged,
            Err((lineage, epoch)) => match $feed.file_tail($since, true) {
                Some(t) if t.epoch == epoch => {
                    $tail = Some(t);
                    ($since, lineage, epoch, None)
                }
                _ => image_now(),
            },
        };
    };
}

/// A hello's body, bound to `$hello` in the caller's scope: the protocol's
/// version, whether an image follows, the change the stream starts at, the
/// disk's last write and the clock, and the history. [`send`]'s, and a
/// simulation's (`sim::hello`); a macro for the reason `judged!` is.
macro_rules! hello_body {
    ($hello:ident, $image:expr, $seq:expr, $feed:ident, $lineage:expr) => {
        let mut $hello = vec![$crate::replication::VERSION, $image as u8];
        // The clock before the disk, as a keep-alive reads them ([`alive`]).
        let said = $crate::replication::now_ms();
        $hello.extend_from_slice(&$crate::replication::u64s(&[$seq, $feed.durable(), said]));
        $hello.extend_from_slice(&$lineage.encode());
    };
}

/// What a deterministic simulation (`--cfg fennec_sim`, which no release
/// is built with: every crate that ships refuses it) takes from
/// replication in place of a thread's waits and the system's randomness
/// (`docs/design/simulation.md`). Its scheduler steps every node on one
/// thread, where no stream could send a durable write while its answer
/// waited: the wait is handed to the scheduler ([`take`]), which decides
/// it by [`Feed::sent_by`] as the condvar's loop does. A history's id is
/// drawn from the run ([`ids`]), and a blocking wait it reaches panics
/// ([`never_blocks`]).
#[cfg(fennec_sim)]
#[doc(hidden)]
pub mod sim {
    use super::Feed;
    use fennec_core::prelude::Database;
    use std::cell::{Cell, RefCell};
    use std::sync::{Arc, RwLock};

    /// A durable write whose answer waits for its streams to send it: the
    /// feed it was appended to and its last write, handed over by `Tee`'s
    /// durability once the disk holds it, where a server's waits on the
    /// feed's condvar ([`Feed::wait_sent`]).
    pub struct Unsent {
        pub feed: Arc<Feed>,
        pub upto: u64,
    }

    impl Unsent {
        /// Whether its answer may go: [`Feed::sent_by`], as `wait_sent`
        /// decides it, `late` once [`super::SENT_WAIT`] of the node's time
        /// has passed, which lets the streams that have not sent it lag.
        pub fn sent(&self, late: bool) -> bool {
            self.feed.sent_by(self.upto, late)
        }
    }

    thread_local! {
        /// The durable writes handed over and not yet taken.
        static UNSENT: RefCell<Vec<Unsent>> = const { RefCell::new(Vec::new()) };
        /// The draw `fresh_id` takes its ids from: splitmix64's state.
        static IDS: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// `upto`, a durable write on `feed`, handed to the scheduler.
    pub(super) fn hand(feed: &Arc<Feed>, upto: u64) {
        let feed = Arc::clone(feed);
        UNSENT.with_borrow_mut(|u| u.push(Unsent { feed, upto }));
    }

    /// The durable writes handed over on this thread since the last take,
    /// in the order their durabilities ran: the scheduler holds each one's
    /// answer until [`Unsent::sent`] holds at a stream's progress, or asks
    /// it `late` once [`super::SENT_WAIT`] of virtual time has passed.
    pub fn take() -> Vec<Unsent> {
        UNSENT.take()
    }

    /// Hands this thread the draw `fresh_id` reads -- `Some(seed)`, each
    /// id the next of splitmix64's sequence from it -- or gives it back
    /// the system's randomness (`None`). Per thread, as the clocks are
    /// (`fennec_core::time::sim`): a thread the run did not mean to start
    /// draws the system's, and the run's two passes differ.
    pub fn ids(seed: Option<u64>) {
        IDS.set(seed);
    }

    /// The next id of this thread's draw, never 0 (the root's), if it was
    /// handed one.
    pub(super) fn drawn_id() -> Option<u64> {
        let state = IDS.get()?.wrapping_add(0x9e37_79b9_7f4a_7c15);
        IDS.set(Some(state));
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Some((z ^ (z >> 31)).max(1))
    }

    /// `fennec_core::time::sim::never_blocks`, called just before a thread
    /// would block: it panics, naming the wait and, by `track_caller`,
    /// where it is. Its `()` to the caller's eyes keeps the wait after it,
    /// the threads' code, reachable, where the core's `!` would have the
    /// compiler call it dead under the cfg.
    #[track_caller]
    #[inline(always)]
    pub(crate) fn never_blocks(what: &str) {
        fennec_core::time::sim::never_blocks(what)
    }

    /// A stream's opening as `send` judges it (`judged!`): the change it
    /// starts at, the history and the feed's start it is on, the image's
    /// bytes where one is sent, and the records of the file it reads first.
    /// A simulation's stream: the head and the hello are its to send, then
    /// the turns (`Turns::new` on `tail`), the image waiting for the disk
    /// first ([`image_waits`]).
    pub struct Opened {
        pub seq: u64,
        pub lineage: fennec_core::history::History,
        pub epoch: u64,
        pub image: Option<Vec<u8>>,
        pub tail: Option<super::FileTail>,
    }

    /// The opening of a stream that `asking` asked of `db` and `feed`,
    /// read with sums where `sums` -- `send`'s own judgement -- or the
    /// error its pin met, which `send` answers 500.
    pub fn open(
        db: &Arc<RwLock<Database>>,
        feed: &Feed,
        asking: super::Asking,
        sums: bool,
    ) -> Result<Opened, String> {
        let force = asking.image || asking.alone;
        let (since, history) = (asking.since, asking.history);
        judged!(db, feed, since, history, force, sums => seq, lineage, epoch, image, tail);
        let image = image.transpose().map_err(|e| e.to_string())?;
        Ok(Opened {
            seq,
            lineage,
            epoch,
            image: image.map(|i| i.to_vec()),
            tail,
        })
    }

    /// Whether an opening's image waits for the disk (`image_waits`):
    /// `None` once the disk holds it, a wait until then, an end past
    /// `deadline`.
    pub fn image_waits(
        feed: &Feed,
        opened: &Opened,
        deadline: std::time::Instant,
        clocks: &impl super::Clocks,
    ) -> Option<super::Turn> {
        super::image_waits(feed, opened.seq, opened.epoch, deadline, clocks)
    }

    /// The body of the hello an opening sends, as `send` writes it: the
    /// disk and the clock read now.
    pub fn hello(feed: &Feed, opened: &Opened) -> Vec<u8> {
        hello_body!(
            hello,
            opened.image.is_some(),
            opened.seq,
            feed,
            opened.lineage
        );
        hello
    }

    /// A message's body read as a follower reads it ([`super::Receiver`]):
    /// a simulation frames each message as the stream does
    /// (`replication::message`) and hands the follower what this reads.
    pub fn decode(tag: u8, body: Vec<u8>) -> std::io::Result<super::Message> {
        super::decode(tag, body)
    }

    /// The stream `key` has ended: no durable write waits for it from here
    /// on, as a stream's `Stopped` says as it returns.
    pub fn stopped(feed: &Feed, key: u64) {
        feed.stopped(key);
    }

    /// How long a copy waits on its stream, every message before read, for
    /// a keep-alive to set its clocks side by side ([`super::UNQUEUED`]):
    /// a simulation holds a copy's lag to the delay of the latest message
    /// its floor sampled, a hello or a keep-alive waited this long for.
    pub const UNQUEUED: std::time::Duration = super::UNQUEUED;
}

// --------------------------------------------------------------------- feed

/// The writes a primary appended, kept for its replicas: the last
/// `capacity` bytes of them, and how far its disk holds them.
pub struct Feed {
    ring: Mutex<Ring>,
    cv: Condvar,
    /// The streams sending from it, and how far each has sent.
    senders: Mutex<Vec<Sender>>,
    sent_cv: Condvar,
    /// Told whenever the writes on disk move on, the feed starts over or
    /// closes: a tenant's, by the node's stream of every tenant
    /// ([`crate::node_stream`]), under the tenant's name. Unset everywhere
    /// else, where it costs a sync a load; set, two -- the streams' count is
    /// read before anything is told, and no stream connected tells nothing.
    told: OnceLock<(Arc<crate::node_stream::NodeStreams>, String)>,
    /// Durable writes that waited out their whole wait for a stream, which
    /// was then let lag: what a stream that holds writes up costs, counted
    /// so a test asks the count rather than a clock.
    waited_out: AtomicU64,
    /// The database's file and the times kept beside it: a feed of a file
    /// reads the records after its image from it when a reader's place is
    /// past what the ring holds -- a primary opened again after a crash, a
    /// replica too far behind -- each sent with the time the times beside
    /// the file keep for it ([`FileTail`]). Unset for a feed of no file.
    /// Here, never in the [`Ring`]: its writer, 136 bytes there, was laid
    /// out ahead of the fields every write's [`Self::push`] touches, which
    /// then lay 144-232 bytes past the ring's lock rather than within 96 --
    /// a cache line or two more to hand from core to core with the
    /// database's write lock -- and a primary under `--sync 250` wrote
    /// about 3% fewer rows (`push_stays_within_128_bytes_of_the_ring_lock`).
    /// And behind a box, 16 bytes of the feed rather than 200: held in it,
    /// they took the feed from main's 208 bytes to 408 (Linux aarch64),
    /// which the allocator placed elsewhere -- the ring's lock at byte 80
    /// of a 128-byte line rather than 96, beside other neighbours -- and a
    /// primary under `--sync 250` wrote 2.6% fewer rows than main's on a
    /// quiet machine though no write did more: one binary keeping times and
    /// keeping none wrote alike (`the_times_stay_out_of_the_feed`).
    /// And one pointer of 8 bytes, not a `OnceLock<Box<_>>`'s 16: the feed
    /// is then 216 bytes, and with its `Arc`'s counts a block of 232 that
    /// musl's allocator, a release's, puts in its 240-byte class as it does
    /// main's 224, where one of 240 goes to the 288-byte class beside the
    /// times themselves. A block every write uses moved out of main's class
    /// cost a primary under `--sync 250` rows though no write did more --
    /// the file's sink 8 bytes larger, 3-5% (`FileSink::origin`) -- and
    /// with the sink kept in its class, the feed at 224 bytes wrote 1.3%
    /// fewer than at 216 (docs/design/replication.md, *What it costs*).
    #[cfg(all(unix, target_pointer_width = "64"))]
    file: OnceBox<FileTimes>,
}

/// A box set once and read with no lock: one pointer, where a
/// `OnceLock<Box<T>>` is two words -- what keeps the feed in the
/// allocator class main's is in ([`Feed::file`]).
///
/// Shared between threads only as the `OnceLock` it stands for is, for a
/// `T` that is `Send` as well as `Sync`: a thread lent the box sets a
/// value it made (`set` takes `&self`), which whoever drops the box then
/// drops. An `AtomicPtr<T>` is `Sync` whatever `T` is, and with a
/// `PhantomData<Box<T>>` beside it the box was `Sync` for a `T` only
/// `Sync` -- a value that must stay on its thread moved off it with no
/// `unsafe` in sight. The marker takes the `OnceLock`'s own bounds, and
/// no byte.
#[cfg(all(unix, target_pointer_width = "64"))]
struct OnceBox<T>(
    std::sync::atomic::AtomicPtr<T>,
    std::marker::PhantomData<OnceLock<Box<T>>>,
);

// A `Box` held as an atomic pointer, set once.
#[allow(unsafe_code)]
#[cfg(all(unix, target_pointer_width = "64"))]
impl<T> OnceBox<T> {
    const fn new() -> Self {
        OnceBox(
            std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            std::marker::PhantomData,
        )
    }

    fn get(&self) -> Option<&T> {
        // SAFETY: the pointer is null or a box's, set once by `set` and
        // freed only by the drop, which no borrow of `self` outlives.
        unsafe { self.0.load(Ordering::Acquire).as_ref() }
    }

    /// `b`, unless a box was set before: then `b` is handed back.
    fn set(&self, b: Box<T>) -> std::result::Result<(), Box<T>> {
        let p = Box::into_raw(b);
        match self
            .0
            .compare_exchange(std::ptr::null_mut(), p, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Ok(()),
            // SAFETY: `p` came from `into_raw` above and was never shared.
            Err(_) => Err(unsafe { Box::from_raw(p) }),
        }
    }
}

// A `Box` held as an atomic pointer, set once.
#[allow(unsafe_code)]
#[cfg(all(unix, target_pointer_width = "64"))]
impl<T> Drop for OnceBox<T> {
    fn drop(&mut self) {
        let p = *self.0.get_mut();
        if !p.is_null() {
            // SAFETY: the box `set` stored, freed once, here.
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

/// The entries a note handed out, for its caller to write once the
/// database's lock is let go, before its own write to the file -- at once
/// where the file is written under the lock -- and in no order with the
/// bytes they time, which another writer's durability may write first
/// ([`Feed::note`], [`Feed::write_noted`]).
#[cfg(all(unix, target_pointer_width = "64"))]
pub(crate) type Noted = Option<fennec_core::times::Writes>;
#[cfg(not(all(unix, target_pointer_width = "64")))]
pub(crate) type Noted = Option<std::convert::Infallible>;

/// A feed's file ([`Feed::file`]), and what writes its records' times
/// beside it.
#[cfg(all(unix, target_pointer_width = "64"))]
struct FileTimes {
    path: std::path::PathBuf,
    /// The entries the times beside it hold (`times::slots_for`).
    slots: u64,
    /// Taken under the ring's lock, never before it.
    notes: Mutex<Notes>,
}

#[cfg(all(unix, target_pointer_width = "64"))]
struct Notes {
    /// What writes each record's time beside the file, and the last write
    /// it was handed ([`Feed::note`]).
    times: Option<fennec_core::times::Writer>,
    noted: u64,
    /// Where the feed last started: the writes up to it it never held, and
    /// reads from its file ([`Feed::file_tail`]). A place it held and let
    /// go of takes an image as before.
    started: u64,
    /// The last places in the file readers reached, newest last: a page of
    /// `/_changes` behind the ring walks the file from the nearest one at
    /// or before its cursor -- where the page before it ended -- not from
    /// the image's end, 0.19-0.20 s a page for a 766 MB file. Of the
    /// feed's epoch and file alone: cleared as it starts, or its file is
    /// replaced, and each held to the bytes before it.
    places: VecDeque<Place>,
    /// Moved as the feed starts and as its file is replaced: a place a read
    /// begun before the move reached is not kept ([`reached`]). Cleared
    /// alone, the places took one such read's after the move, its file the
    /// one replaced, held off by its 8 bytes alone.
    file: u64,
}

/// A place in the file a reader reached ([`Feed::file_tail`]): where the
/// record after write `at.seq` begins, the 8 bytes before it in the file it
/// was reached in -- another file put in the place holds others there --
/// and the feed's epoch then.
#[cfg(all(unix, target_pointer_width = "64"))]
#[derive(Clone, Copy)]
struct Place {
    at: fennec_core::engine::TailAt,
    tail: u64,
    epoch: u64,
}

/// How many places a feed keeps ([`Notes::places`]): a few readers paging
/// behind the ring at once each find their own.
#[cfg(all(unix, target_pointer_width = "64"))]
const PLACES: usize = 8;

/// A stream as a durable write waits for it: the last write it put into its
/// socket, and whether it missed a wait and has not caught up since.
struct Sender {
    key: u64,
    sent: u64,
    lagging: bool,
    /// Set while the stream is held up elsewhere -- the node's stream of
    /// every tenant, busy with another tenant's image, an open or a full
    /// socket -- when no write waits for it: one stream for every tenant,
    /// it held each tenant's durable writes for its `SENT_WAIT` whenever it
    /// was busy with any one.
    held: Option<Arc<AtomicBool>>,
    /// A stream a promotion could take a write from: a file's replica, a
    /// tenant's pair standby or `--replicas` copy, never an archiver nor a
    /// read replica, which mark their requests (`archive=1`, `reader=1`) --
    /// what a hook's answer waits for ([`Feed::standby_sent`]). A tenant
    /// node's stream of every tenant (`node_stream`) is none.
    standby: bool,
}

impl Sender {
    fn waited_for(&self, upto: u64) -> bool {
        !self.lagging
            && self.sent < upto
            && !self
                .held
                .as_ref()
                .is_some_and(|h| h.load(Ordering::Relaxed))
    }

    /// Whether a durable write waits for it now: it is neither lagging nor
    /// held up elsewhere -- `waited` in the primary's status. Apart from
    /// [`Self::waited_for`], which a durable write's wait reads, so that
    /// its code is the code it was.
    fn waited(&self) -> bool {
        !self.lagging
            && !self
                .held
                .as_ref()
                .is_some_and(|h| h.load(Ordering::Relaxed))
    }
}

/// [`Feed::standby_sent_by`] on the senders, their lock held.
#[inline(always)]
fn standby_in(s: &[Sender], upto: u64) -> bool {
    let mut standbys = s.iter().filter(|x| x.standby).peekable();
    standbys.peek().is_none() || standbys.any(|x| x.sent >= upto)
}

thread_local! {
    /// Set while a durability runs that no answer waits on: see
    /// [`unwaited`].
    static UNWAITED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `durable` -- a [`Durability`] -- without waiting for the streams to
/// send what it made durable: the syncer's and a closing tenant's, which no
/// client's answer waits on. The wait is what a durable write's answer is
/// held for; held in the syncer, a stream busy elsewhere kept every tenant
/// of a pass waiting a `SENT_WAIT` each, 5.06 s over five, the writes of a
/// pass unsynced meanwhile, and a close under its slot's lock.
pub fn unwaited<R>(durable: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            UNWAITED.with(|u| u.set(false));
        }
    }
    UNWAITED.with(|u| u.set(true));
    let _reset = Reset;
    durable()
}

/// Every feed's [`Feed::waited_out`] in this process: a `--dir` node's
/// `fennec_replication_sent_waits_timed_out_total`, its tenants' together.
/// Counted for the process, as `standing`'s comparisons are: a sum of the
/// open tenants' feeds would go back as one closes, its feed with it,
/// which a counter may not. Added to only where a wait timed out, a
/// second after its write, never on a write's way.
static SENT_WAITS_OUT: AtomicU64 = AtomicU64::new(0);

/// [`SENT_WAITS_OUT`].
pub fn sent_waits_timed_out() -> u64 {
    SENT_WAITS_OUT.load(Ordering::Relaxed)
}

struct Ring {
    chunks: VecDeque<Chunk>,
    bytes: usize,
    cap: usize,
    chunk: usize,
    /// The last write appended, and the last one on disk.
    seq: u64,
    durable: u64,
    /// Moves when what the ring holds stops leading to the database -- a
    /// replica that took an image: a stream begun before it ends.
    epoch: u64,
    /// The database is going: every stream ends rather than holding it open
    /// (a tenant being deleted or moved).
    closed: bool,
    /// The history the writes are on, as the database last wrote it: the
    /// node's stream sends it on when it moves (a promotion), before the
    /// writes after it. Taken from the history records the database
    /// appends ([`Tee`]), which no write's record carries.
    lineage: Vec<(u64, u64)>,
}

/// Consecutive records, the first write in them numbered `first`.
struct Chunk {
    first: u64,
    data: Vec<u8>,
    /// Where each record ends in `data`, the last write it holds -- a
    /// statement's writes are one record, a block's too -- and when it was
    /// appended.
    ends: Vec<usize>,
    lasts: Vec<u64>,
    times: Vec<u64>,
}

/// What [`Feed::changes_after`] finds.
pub(crate) enum Tail {
    /// Records, the first write in them numbered `first`; each record's
    /// last write and when it was appended.
    Records {
        first: u64,
        lasts: Vec<u64>,
        times: Vec<u64>,
        bytes: Vec<u8>,
    },
    Nothing,
    /// The writes after the cursor are no longer kept: the first that is.
    Behind(u64),
    /// The cursor is past the last write, which is: a database restored,
    /// or another one's cursor.
    Ahead(u64),
    Gone,
}

pub(crate) enum Next {
    /// The first write's number, the last's, the records' times, the
    /// records.
    Records(u64, u64, Vec<u64>, Vec<u8>),
    Nothing,
    /// The records after the cursor are no longer kept.
    Behind,
    /// The feed started over.
    Moved,
    /// The database this feed belongs to is going.
    Gone,
}

impl Feed {
    pub fn new(capacity: usize) -> Arc<Feed> {
        Arc::new(Feed {
            ring: Mutex::new(Ring {
                chunks: VecDeque::new(),
                bytes: 0,
                cap: capacity.max(1),
                chunk: CHUNK.min(capacity / 8).max(1),
                seq: 0,
                durable: 0,
                epoch: 0,
                closed: false,
                lineage: Vec::new(),
            }),
            cv: Condvar::new(),
            senders: Mutex::new(Vec::new()),
            sent_cv: Condvar::new(),
            told: OnceLock::new(),
            waited_out: AtomicU64::new(0),
            #[cfg(all(unix, target_pointer_width = "64"))]
            file: OnceBox::new(),
        })
    }

    /// Backs the feed with the database's file at `path` (resolved): its
    /// records' times are written beside it from the next [`Self::start`]
    /// on, and read from it with them ([`Self::file_tail`]).
    #[cfg(all(unix, target_pointer_width = "64"))]
    pub(crate) fn back_with(&self, path: std::path::PathBuf) {
        let slots = fennec_core::times::slots_for(lock(&self.ring).cap);
        let _ = self.file.set(Box::new(FileTimes {
            path,
            slots,
            notes: Mutex::new(Notes {
                times: None,
                noted: 0,
                started: 0,
                places: VecDeque::new(),
                file: 0,
            }),
        }));
    }
}

/// Who has a feed's times opened ([`FileTimes::times_from`]), which says
/// whether an fsync of them may run: one an open owes them, wherever a
/// head was beside the file, and none may run under the database's lock.
#[cfg(all(unix, target_pointer_width = "64"))]
#[derive(Clone, Copy)]
enum TimesBy {
    /// The database's own open ([`open_as`]), which holds no lock anyone
    /// waits on: settled and synced (`Writer::open`).
    Open,
    /// The feed started again under the database's lock, an image adopted
    /// and followed: the writer it has, opened beside that image as it
    /// took the file's place, goes on (`Writer::again`) -- opened anew it
    /// read the whole ring there and synced its head -- and with none, the
    /// times ended since, they are opened as beside any file put there.
    Start,
    /// A file put in the database's place under its lock, a rewrite, a
    /// compact, an image adopted: begun over beside it, unsynced
    /// (`Writer::replaced`).
    Replaced,
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl FileTimes {
    /// The times beside the file written from write `seq` on, as `by` says
    /// who asks: kept where they are the file's, what it does not hold cut,
    /// and started over where the file is another -- opened, compacted, an
    /// image taken in its place. A file whose times cannot be written has
    /// none: its readers take an image, as before ([`Self::end`]). An
    /// error only at the database's own open, whose times could not be
    /// removed for good: the open fails with it.
    fn times_from(&self, n: &mut Notes, seq: u64, by: TimesBy) -> io::Result<()> {
        use fennec_core::times::Writer;
        #[cfg(test)]
        tests::times_opened();
        n.noted = seq;
        let opened = match (n.times.take(), by) {
            (Some(w), TimesBy::Start) => w.again(&self.path, seq),
            // Let go of first: its drop writes what it still holds.
            (before, by) => {
                drop(before);
                match by {
                    TimesBy::Open => Writer::open(&self.path, seq, self.slots),
                    TimesBy::Start | TimesBy::Replaced => {
                        Writer::replaced(&self.path, seq, self.slots)
                    }
                }
            }
        };
        match opened {
            Ok(w) => {
                n.times = Some(w);
                Ok(())
            }
            Err(e) if matches!(by, TimesBy::Open) => self.end_opened(&e),
            Err(e) => {
                self.end(&e);
                Ok(())
            }
        }
    }

    /// The times ended by `e`, an error writing them -- never the
    /// database's, whose writes go on: the file beside it removed, so that
    /// no reader takes what an open or a note left of them half done, and
    /// a replica behind takes an image, as before. Under the database's
    /// lock, or after it for a note, nothing syncs and the removal is left
    /// to the file system: where an image took the file's place
    /// (`Writer::replaced`), what a power cut brings back has a head that
    /// names the file renamed away, another inode, or one torn, which an
    /// open begins over beside and syncs; nothing of it counts beside the
    /// file there.
    fn end(&self, e: &io::Error) {
        let times = fennec_core::times::path_for(&self.path);
        let removed = match std::fs::remove_file(&times) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
        self.said(e, &removed);
    }

    /// [`Self::end`] at the database's own open, which holds no lock: the
    /// times it could not open or settle are the ones a process before
    /// left, their head never synced by this one, and an entry of a write
    /// a kill lost among them. Their removal is durable before the open
    /// returns, or the open fails with why (`times::remove_durably`): left
    /// to a power cut after the database served on, the unlink came
    /// undone, and the next open kept that entry for the write made again
    /// byte for byte (`times::tests`'
    /// `times_an_open_could_not_open_are_gone_before_it_serves`). Found
    /// none, their directory is synced all the same -- the unlink a
    /// writer's failed write made, unsynced, where this open could not
    /// make them -- but where no file can have their name.
    fn end_opened(&self, e: &io::Error) -> io::Result<()> {
        let removed = fennec_core::times::remove_durably(&self.path);
        self.said(e, &removed);
        removed.map(|_| ())
    }

    /// The line an end of the times logs, `removed` its removal.
    fn said(&self, e: &io::Error, removed: &io::Result<bool>) {
        crate::log!(
            "{}: no write's time is kept beside it from here ({e}; {}): a replica behind it \
             after a restart takes an image",
            self.path.display(),
            match removed {
                Ok(true) => "removed".to_string(),
                Ok(false) => "none there".to_string(),
                Err(e) => format!("not removed: {e}"),
            }
        );
    }
}

impl Feed {
    /// Hands the times of the records appended since the last call to the
    /// times beside the file, for its caller to write before the write it
    /// makes to the file ([`Self::write_noted`]): a sink calls it before
    /// each write to its file (the [`Tee`]'s flush, sync and a write-behind
    /// that writes). Another writer's durability may write these records'
    /// bytes first -- it writes every append pending -- and a kill between
    /// leaves them untimed, a gap; nothing more, as a reader takes an entry
    /// only where the file holds the bytes it was noted after, whichever
    /// reached the file first ([`fennec_core::times::Writes`]).
    /// Each entry is bound to `mark`, where the file's appends end and the 8
    /// bytes before it ([`Tee::mark`]): every record noted ends at or before
    /// it, and a reader takes the entry only where the file holds those
    /// bytes there. A follower's records are noted with their primary's
    /// times, which [`Self::sent_times`] gave them under the lock that
    /// applied them, before any flush. One mutex a write to the file, under
    /// the database's lock, no system call and no allocation but where a
    /// note hands over three entries or more: the entries are written by
    /// whoever writes the file after it ([`fennec_core::times::Writes`]).
    pub(crate) fn note(&self, mark: Option<(u64, u64)>) -> Noted {
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        {
            let _ = mark;
            None
        }
        #[cfg(all(unix, target_pointer_width = "64"))]
        {
            let (Some(f), Some((end, tail))) = (self.file.get(), mark) else {
                return None;
            };
            let mark = fennec_core::times::Mark { end, tail };
            let r = lock(&self.ring);
            let mut g = lock(&f.notes);
            let n = &mut *g;
            if r.seq <= n.noted {
                return None;
            }
            let w = n.times.as_mut()?;
            let noted = n.noted;
            // The chunks holding records after `noted`: the last, as a
            // rule, and its last record. A run of records of one
            // millisecond, which is most of them under load, is handed
            // over as one: one entry stored, not one a record.
            let from = r
                .chunks
                .iter()
                .rposition(|c| c.first <= noted + 1)
                .unwrap_or(0);
            let mut run: Option<(u64, u64, u64)> = None;
            for c in r.chunks.range(from..) {
                let k0 = c.lasts.partition_point(|&l| l <= noted);
                for k in k0..c.lasts.len() {
                    let first = if k == 0 { c.first } else { c.lasts[k - 1] + 1 };
                    let (last, ms) = (c.lasts[k], c.times[k]);
                    match run {
                        Some((f, l, m)) if m == ms && l + 1 == first => run = Some((f, last, m)),
                        Some((f, l, m)) => {
                            w.note(f, l, m, mark);
                            run = Some((first, last, ms));
                        }
                        None => run = Some((first, last, ms)),
                    }
                }
            }
            if let Some((f, l, m)) = run {
                w.note(f, l, m, mark);
            }
            // Writes the ring let go of before they were noted.
            if r.chunks
                .back()
                .and_then(|c| c.lasts.last())
                .is_none_or(|&l| l < r.seq)
            {
                w.gap(r.seq, mark);
            }
            n.noted = r.seq;
            w.writes()
        }
    }

    /// The entries a [`Self::note`] handed out, written: by the caller of a
    /// durability or a write behind the lock as it runs, before the file's
    /// write, or at once where the file is written under the lock. An
    /// error ends the times ([`FileTimes::end`]), never the write it comes
    /// before.
    pub(crate) fn write_noted(&self, noted: Noted) {
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(w) = noted {
            if let Err(e) = w.write() {
                if let Some(f) = self.file.get() {
                    // Under the notes' lock to the removal: let go of
                    // before it, a start or a replacement between opened
                    // new times, which the removal then took away. And the
                    // error of the writer it came from alone: one a start
                    // or a replacement let go of is no news of the next.
                    let mut n = lock(&f.notes);
                    if n.times.as_ref().is_some_and(|t| w.is_of(t)) {
                        n.times = None;
                        f.end(&e);
                    }
                }
            }
        }
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        let _ = noted;
    }

    /// How many durable writes waited out their whole wait for a stream:
    /// `fennec_replication_sent_waits_timed_out_total`.
    pub fn waited_out(&self) -> u64 {
        self.waited_out.load(Ordering::Relaxed)
    }

    /// Whether a durable write waits for the stream `key` now: one sending
    /// from the feed, neither lagging nor held up elsewhere. False for a
    /// stream not sending from it yet -- an image still on its way -- or
    /// never, the server's own archive's. The status's, never a write's.
    fn waits_for(&self, key: u64) -> bool {
        lock(&self.senders)
            .iter()
            .any(|x| x.key == key && x.waited())
    }

    /// Has `streams` told of `name` whenever the writes on disk move on,
    /// the feed starts over or it closes. Once: a feed belongs to one
    /// tenant. Held strongly: a weak hold's upgrade was a compare-and-swap
    /// on one count every tenant's sync shared; the cycle it makes, feed to
    /// streams to a stream's feeds, is broken as the stream lets go of its
    /// feeds.
    pub(crate) fn tell_with(&self, streams: &Arc<crate::node_stream::NodeStreams>, name: &str) {
        let _ = self.told.set((Arc::clone(streams), name.to_string()));
    }

    fn tell(&self) {
        if let Some((streams, name)) = self.told.get() {
            streams.touch(name);
        }
    }

    /// A stream begins sending after write `at`. A stream already sending
    /// from it starts there again: the node's stream is put on a tenant's
    /// feed as it opens and again as it judges where it stands, and a
    /// second entry of one key, never moved on, would have kept a durable
    /// write waiting and the tenant from closing.
    #[cfg(test)]
    pub(crate) fn sending(&self, key: u64, at: u64) {
        self.sending_as(key, at, None, false);
    }

    /// [`Self::sending`], for a stream a promotion could take a write from
    /// (`standby`) or none -- an archiver's.
    #[doc(hidden)]
    pub fn sending_standby(&self, key: u64, at: u64, standby: bool) {
        self.sending_as(key, at, None, false);
        if let Some(x) = lock(&self.senders).iter_mut().find(|x| x.key == key) {
            x.standby = standby;
        }
    }

    /// [`Self::sending`], for a stream that `held` says is held up
    /// elsewhere, and `behind` where it starts behind -- to send an image
    /// first, or as it connects with every tenant to look at: no write
    /// waits for it until it has caught up.
    pub(crate) fn sending_as(
        &self,
        key: u64,
        at: u64,
        held: Option<&Arc<AtomicBool>>,
        behind: bool,
    ) {
        let mut s = lock(&self.senders);
        match s.iter_mut().find(|x| x.key == key) {
            Some(x) => {
                x.sent = at;
                x.lagging = behind;
            }
            None => s.push(Sender {
                key,
                sent: at,
                lagging: behind,
                held: held.cloned(),
                standby: false,
            }),
        }
    }

    /// A stream sending from it is held up elsewhere now: a write waiting
    /// for it looks again, and waits no more.
    pub(crate) fn wake_waits(&self) {
        let _held = lock(&self.senders);
        self.sent_cv.notify_all();
    }

    /// Whether a stream sending from it has not yet sent a write its disk
    /// holds: the node's stream, which a tenant waits for before it closes
    /// -- closed, its feed goes with it, and what the stream had not sent
    /// would have come again as an image. A replica's stream holds its
    /// tenant open anyway. Lagging or not: a stream that stopped reading is
    /// cut at its socket's timeout, and is no sender after that.
    pub(crate) fn unsent(&self) -> bool {
        let durable = lock(&self.ring).durable;
        lock(&self.senders).iter().any(|x| x.sent < durable)
    }

    /// The history the writes are on, as the database last wrote it.
    pub(crate) fn lineage(&self) -> Vec<(u64, u64)> {
        lock(&self.ring).lineage.clone()
    }

    /// Takes the history the database is on: as it opens or takes an
    /// image, and from each history record it appends.
    pub fn set_lineage(&self, lineage: &[(u64, u64)]) {
        let mut r = lock(&self.ring);
        if r.lineage != lineage {
            r.lineage = lineage.to_vec();
        }
    }

    /// The stream `key` has written everything up to `sent` into its
    /// socket; `caught_up` when that is every durable write there is, which
    /// has a stream that missed a wait waited for again.
    pub(crate) fn sent(&self, key: u64, sent: u64, caught_up: bool) {
        let mut s = lock(&self.senders);
        if let Some(x) = s.iter_mut().find(|x| x.key == key) {
            x.sent = x.sent.max(sent);
            x.lagging &= !caught_up;
        }
        drop(s);
        self.sent_cv.notify_all();
    }

    /// The stream `key` has ended.
    pub(crate) fn stopped(&self, key: u64) {
        lock(&self.senders).retain(|x| x.key != key);
        self.sent_cv.notify_all();
    }

    /// Waits until every stream that is keeping up has sent write `upto`,
    /// `timeout` at most; a stream that has not by then is lagging. The
    /// wait alone: what it waits for is [`Self::sent_by`]'s.
    pub fn wait_sent(&self, upto: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut s = lock(&self.senders);
        loop {
            if self.sent_in(&mut s, upto, false) {
                return;
            }
            // The clock is read only once a stream is waited for, as
            // before the split: a write no stream holds up reads it once.
            let now = Instant::now();
            if now >= deadline {
                self.sent_in(&mut s, upto, true);
                return;
            }
            #[cfg(fennec_sim)]
            sim::never_blocks("Feed::wait_sent");
            s = self
                .sent_cv
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Whether a durable write of `upto` is done waiting for its streams:
    /// every stream keeping up has sent it, or `late` -- its `SENT_WAIT`
    /// has passed -- which marks those that have not lagging, counted in
    /// [`Self::waited_out`]. [`Self::wait_sent`]'s decision, taken from
    /// its wait, so that whatever holds a write's answer -- its condvar
    /// there, a scheduler of its own elsewhere -- decides as it does.
    #[doc(hidden)]
    pub fn sent_by(&self, upto: u64, late: bool) -> bool {
        self.sent_in(&mut lock(&self.senders), upto, late)
    }

    /// [`Self::sent_by`] on the senders, their lock held.
    #[inline(always)]
    fn sent_in(&self, s: &mut [Sender], upto: u64, late: bool) -> bool {
        if !s.iter().any(|x| x.waited_for(upto)) {
            return true;
        }
        if !late {
            return false;
        }
        for x in s.iter_mut().filter(|x| x.waited_for(upto)) {
            x.lagging = true;
        }
        self.waited_out.fetch_add(1, Ordering::Relaxed);
        SENT_WAITS_OUT.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Whether a stream a promotion could take a write from has sent write
    /// `upto`, waiting `timeout` at most -- a lagging one waited for too,
    /// which [`Self::wait_sent`] passes over -- or none is there to: a
    /// hook's 2xx, which its sender never sends again, waits for a standby
    /// to be sent the event (`docs/design/named-statements.md`, *What a sender
    /// is told*), where a durable write's answer takes the streams keeping
    /// up. `false` past `timeout`: the answer is a 503 its sender retries,
    /// answered from the event's key once a standby has been sent it.
    pub fn standby_sent(&self, upto: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut s = lock(&self.senders);
        loop {
            if standby_in(&s, upto) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            #[cfg(fennec_sim)]
            sim::never_blocks("Feed::standby_sent");
            s = self
                .sent_cv
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Whether a hook's answer of `upto` is done waiting for a standby: one
    /// a promotion could take a write from has sent it, or none is there
    /// to. [`Self::standby_sent`]'s decision, taken from its wait as
    /// [`Self::sent_by`] is; past its timeout the answer is `false`
    /// whatever this says.
    #[doc(hidden)]
    pub fn standby_sent_by(&self, upto: u64) -> bool {
        standby_in(&lock(&self.senders), upto)
    }

    /// Starts over at `seq`, every write up to it on disk and none kept:
    /// the database was replaced by an image there, under its lock, which
    /// the times beside its file are opened as (`TimesBy::Start`).
    pub fn start(&self, seq: u64) {
        // Never an error: under the lock times that cannot be written end
        // and the feed goes on ([`FileTimes::end`]).
        let _ = self.start_by(seq, false);
    }

    /// [`Self::start`] where the database was opened at `seq`
    /// ([`open_as`]): no lock of it is held, and the times beside its file
    /// are settled as an open owes them, synced (`TimesBy::Open`). Its
    /// error is the open's: times it could not open or settle, and could
    /// not remove for good either.
    fn start_opened(&self, seq: u64) -> io::Result<()> {
        self.start_by(seq, true)
    }

    /// `opened`: by the database's own open, not under its lock.
    fn start_by(&self, seq: u64, opened: bool) -> io::Result<()> {
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        let _ = opened;
        let mut r = lock(&self.ring);
        r.chunks.clear();
        r.bytes = 0;
        r.seq = seq;
        r.durable = seq;
        r.epoch += 1;
        // Under the ring's lock, so a reader takes the start and the epoch
        // of one moment ([`Self::file_tail`]).
        #[cfg(all(unix, target_pointer_width = "64"))]
        let ended = match self.file.get() {
            Some(f) => {
                let mut n = lock(&f.notes);
                n.started = seq;
                n.places.clear();
                n.file += 1;
                let by = match opened {
                    true => TimesBy::Open,
                    false => TimesBy::Start,
                };
                f.times_from(&mut n, seq, by)
            }
            None => Ok(()),
        };
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        let ended = Ok(());
        drop(r);
        self.cv.notify_all();
        self.tell();
        ended
    }

    /// Ends every stream reading from this feed. A tenant being deleted or
    /// moved is held open by its replicas otherwise, and the delete waits
    /// for them until it gives up.
    pub fn close(&self) {
        lock(&self.ring).closed = true;
        self.cv.notify_all();
        self.tell();
    }

    /// The file was replaced -- a rewrite, a compact, an image adopted --
    /// by one holding every write up to the last appended: its times start
    /// over there, the records before it in the image, which no reader is
    /// sent from the file.
    fn replaced(&self) {
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(f) = self.file.get() {
            let r = lock(&self.ring);
            let mut n = lock(&f.notes);
            n.places.clear();
            n.file += 1;
            // Never an error under the lock ([`FileTimes::end`]).
            let _ = f.times_from(&mut n, r.seq, TimesBy::Replaced);
        }
    }

    /// Takes streams again after a [`Self::close`] whose reason fell through.
    pub fn reopen(&self) {
        lock(&self.ring).closed = false;
    }

    /// The last write appended.
    pub fn seq(&self) -> u64 {
        lock(&self.ring).seq
    }

    /// The last write on disk: the furthest a replica can be.
    pub fn durable(&self) -> u64 {
        lock(&self.ring).durable
    }

    /// The feed's start, which a stream follows ([`Turns::new`]): another
    /// is its primary starting over.
    #[doc(hidden)]
    pub fn epoch(&self) -> u64 {
        lock(&self.ring).epoch
    }

    /// Whether it holds no more streams: its database is going.
    pub(crate) fn is_closed(&self) -> bool {
        lock(&self.ring).closed
    }

    /// A record numbered `seq`, as its last write: it holds as many as
    /// [`fennec_core::engine::writes_in`] says, a statement's or a block's.
    fn push(&self, seq: u64, bytes: &[u8]) {
        let writes = fennec_core::engine::writes_in(bytes).unwrap_or(1).max(1);
        let first = (seq + 1).saturating_sub(writes);
        let mut r = lock(&self.ring);
        if first != r.seq + 1 {
            // Not the write after the last one: what the ring holds no
            // longer leads here. Never seen, since every write passes
            // through; kept so a mistake costs images, not wrong replicas.
            r.chunks.clear();
            r.bytes = 0;
            r.epoch += 1;
            r.durable = r.durable.min(first.saturating_sub(1));
        }
        let room = match r.chunks.back() {
            Some(c) => c.data.len() + bytes.len() <= r.chunk,
            None => false,
        };
        if !room {
            r.chunks.push_back(Chunk {
                first,
                data: Vec::new(),
                ends: Vec::new(),
                lasts: Vec::new(),
                times: Vec::new(),
            });
        }
        let c = r.chunks.back_mut().unwrap();
        c.data.extend_from_slice(bytes);
        c.ends.push(c.data.len());
        c.lasts.push(seq);
        c.times.push(now_ms());
        r.bytes += bytes.len();
        r.seq = seq;
        while r.bytes > r.cap && r.chunks.len() > 1 {
            let old = r.chunks.pop_front().unwrap();
            r.bytes -= old.data.len();
        }
    }

    /// The records a follower has just applied from its primary, from
    /// write `first` on, take the times the primary sent with them, the
    /// message's `k`th record `times[k]`. Each that landed entered this feed
    /// through the sink ([`Feed::push`]), one entry a record, stamped with
    /// this server's clock as it was applied: they are the ring's newest.
    /// Where the apply said how many landed (`landed`, every record of the
    /// message) they are paired from the last back, which a ring letting go
    /// of the first of them as later ones came in -- a buffer smaller than
    /// one message -- leaves right. An apply refused part way landed a
    /// prefix and says nothing: paired from the first on, where the ring
    /// still holds the first; where it does not, they keep this clock's
    /// time until the image the follower now connects again for starts the
    /// feed over. Under the database's write lock, before the follower's
    /// flush: no record a follower applied is durable, so sendable, before
    /// its time is its primary's. After the apply, never in `push`: a
    /// primary's write runs the code it ran before.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn sent_times(&self, first: u64, landed: Option<usize>, times: &[u64]) {
        let mut g = lock(&self.ring);
        let r = &mut *g;
        // The ring's records holding writes from `first` on, and where the
        // earliest of them starts.
        let (mut held, mut start) = (0, None);
        for c in r.chunks.iter().rev() {
            let k = c.lasts.partition_point(|&l| l < first);
            // `k` is at most the records the chunk holds, and `held` counts
            // records the ring holds: at most `isize::MAX`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                held += c.lasts.len() - k;
            }
            // `k` is above 0, and a write's change number is never
            // `u64::MAX`, which leaves the next write none
            // (`engine::numbered`).
            #[allow(clippy::arithmetic_side_effects)]
            let starts = if k > 0 { c.lasts[k - 1] + 1 } else { c.first };
            start = Some(starts);
            if k > 0 {
                break;
            }
        }
        let top = match landed {
            Some(n) => n,
            None if start == Some(first) => held,
            None => return,
        };
        if held > top || top > times.len() {
            return;
        }
        let durable = r.durable;
        let mut j = 0;
        'chunks: for c in r.chunks.iter_mut().rev() {
            for k in (0..c.lasts.len()).rev() {
                if j == held {
                    break 'chunks;
                }
                let last = c.lasts[k];
                debug_assert!(last > durable, "write {last} was sendable before its time");
                if last > durable {
                    // `j` is below `held`, which is at most `top`: tested
                    // above.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        c.times[k] = times[top - 1 - j];
                    }
                }
                // Below `held`, tested above.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    j += 1;
                }
            }
        }
    }

    /// A record appended and synced, as a [`Tee`] makes one: for tests.
    #[cfg(any(test, feature = "test-seams"))]
    pub fn push_durable(&self, seq: u64, bytes: &[u8]) {
        self.push(seq, bytes);
        self.mark_durable(seq);
    }

    fn mark_durable(&self, upto: u64) {
        let mut r = lock(&self.ring);
        let upto = upto.min(r.seq);
        if upto > r.durable {
            r.durable = upto;
            drop(r);
            self.cv.notify_all();
            self.tell();
        }
    }

    /// Whether every write after `cursor` is still kept.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn serves(&self, cursor: u64) -> bool {
        let r = lock(&self.ring);
        // A reader's word, added to only below the ring's last change.
        #[allow(clippy::arithmetic_side_effects)]
        let kept = cursor == r.seq
            || cursor < r.seq && r.chunks.front().is_some_and(|c| c.first <= cursor + 1);
        kept
    }

    /// The durable records after `cursor`, up to about `max` bytes.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn next(&self, cursor: u64, epoch: u64, max: usize) -> Next {
        let r = lock(&self.ring);
        if r.closed {
            return Next::Gone;
        }
        if r.epoch != epoch {
            return Next::Moved;
        }
        if cursor >= r.durable {
            return Next::Nothing;
        }
        // Below the ring's last durable change, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        let first = cursor + 1;
        let Some(at) = r
            .chunks
            .iter()
            .position(|c| first >= c.first && c.lasts.last().is_some_and(|&l| first <= l))
        else {
            return Next::Behind;
        };
        // The record that starts at `first`. A cursor inside one -- a
        // block's -- is no place a replica stands, since it applies a record
        // whole; it takes an image.
        let c = &r.chunks[at];
        let k0 = c.lasts.partition_point(|&l| l < first);
        // `k0` is above 0, and a write's change number is never `u64::MAX`
        // (`engine::numbered`).
        #[allow(clippy::arithmetic_side_effects)]
        let starts = if k0 == 0 {
            c.first
        } else {
            c.lasts[k0 - 1] + 1
        };
        if starts != first {
            return Next::Behind;
        }
        let mut out = Vec::new();
        let mut times = Vec::new();
        let mut last = cursor;
        'chunks: for (i, c) in r.chunks.iter().enumerate().skip(at) {
            let mut k = if i == at { k0 } else { 0 };
            while k < c.ends.len() && c.lasts[k] <= r.durable {
                // `k` is above 0.
                #[allow(clippy::arithmetic_side_effects)]
                let start = if k == 0 { 0 } else { c.ends[k - 1] };
                let end = c.ends[k];
                // A record's ends run up, and `out` and the chunk's bytes
                // are each at most `isize::MAX`.
                #[allow(clippy::arithmetic_side_effects)]
                if !out.is_empty() && out.len() + (end - start) > max {
                    break 'chunks;
                }
                out.extend_from_slice(&c.data[start..end]);
                times.push(c.times[k]);
                last = c.lasts[k];
                // Below the chunk's records, tested above.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    k += 1;
                }
            }
            if k < c.ends.len() {
                break;
            }
        }
        if out.is_empty() {
            return Next::Nothing;
        }
        Next::Records(first, last, times, out)
    }

    /// The durable records holding the writes after `cursor`, up to about
    /// `max` bytes, for the change stream (`/_changes`): from the record
    /// holding the write after it, which a cursor inside a block's record
    /// starts before -- the reader passes over what it has had -- where a
    /// replica is sent an image. `Behind` names the first write kept.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn changes_after(&self, cursor: u64, max: usize) -> Tail {
        let r = lock(&self.ring);
        if r.closed {
            return Tail::Gone;
        }
        if cursor > r.seq {
            return Tail::Ahead(r.seq);
        }
        if cursor >= r.durable {
            return Tail::Nothing;
        }
        // Below the ring's last durable change, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        let first = cursor + 1;
        // The ring's last change number is never `u64::MAX`, which leaves
        // the next write none (`engine::numbered`).
        #[allow(clippy::arithmetic_side_effects)]
        let oldest = r.chunks.front().map_or(r.seq + 1, |c| c.first);
        if first < oldest {
            return Tail::Behind(oldest);
        }
        let mut out = Tail::Records {
            first: 0,
            lasts: Vec::new(),
            times: Vec::new(),
            bytes: Vec::new(),
        };
        let Tail::Records {
            first: from,
            lasts,
            times,
            bytes,
        } = &mut out
        else {
            unreachable!()
        };
        'chunks: for c in &r.chunks {
            for k in 0..c.ends.len() {
                if c.lasts[k] < first {
                    continue;
                }
                if c.lasts[k] > r.durable || !bytes.is_empty() && bytes.len() >= max {
                    break 'chunks;
                }
                if bytes.is_empty() {
                    // `k` is above 0, and a write's change number is never
                    // `u64::MAX`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        *from = if k == 0 { c.first } else { c.lasts[k - 1] + 1 };
                    }
                }
                // `k` is above 0.
                #[allow(clippy::arithmetic_side_effects)]
                let start = if k == 0 { 0 } else { c.ends[k - 1] };
                bytes.extend_from_slice(&c.data[start..c.ends[k]]);
                lasts.push(c.lasts[k]);
                times.push(c.times[k]);
            }
        }
        match bytes.is_empty() {
            true => Tail::Nothing,
            false => out,
        }
    }

    /// Wakes every stream waiting here to look again: the one shutdown
    /// ending them ([`crate::conn::end_all`]).
    fn nudge(&self) {
        let _r = lock(&self.ring);
        self.cv.notify_all();
    }

    /// Waits until a write after `cursor` is on disk, the feed starts over,
    /// or `timeout` passes.
    pub(crate) fn wait(&self, cursor: u64, epoch: u64, timeout: Duration) {
        self.wait_unless(cursor, epoch, timeout, || false)
    }

    /// [`Self::wait`], unless `ending()`, asked under the lock a nudge
    /// takes ([`Self::nudge`]): a stream the one shutdown ends never
    /// sleeps through the nudge that told it so.
    fn wait_unless(&self, cursor: u64, epoch: u64, timeout: Duration, ending: fn() -> bool) {
        let r = lock(&self.ring);
        if r.durable > cursor || r.epoch != epoch || ending() {
            return;
        }
        // The stream's wait for a write and an image's for the disk
        // (`Wait::on`) among them: a simulation takes a turn's wait itself.
        #[cfg(fennec_sim)]
        sim::never_blocks("Feed::wait");
        let _ = self
            .cv
            .wait_timeout(r, timeout)
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// The records of a feed's file after a write the ring no longer holds,
/// read from the file itself: each sent with the time the times beside the
/// file keep for it, and none after the first they keep none for -- a gap,
/// where its reader is sent an image or a 410 as before. Mapped for as long
/// as it is read; what it sends at once is held to the message's bound, so
/// a feed of a database no one reads holds nothing more than before.
/// Public, its fields not, only as [`Turns::new`]'s argument: a caller
/// outside the crate hands it none.
#[doc(hidden)]
#[cfg(all(unix, target_pointer_width = "64"))]
pub struct FileTail {
    map: fennec_core::fs::Mapping,
    times: fennec_core::times::Times,
    at: fennec_core::engine::TailAt,
    /// The feed's epoch it was opened in: the records lead to the database
    /// only while the feed has not started over.
    epoch: u64,
    /// The file it maps, as the feed counts them ([`Notes::file`]).
    file: u64,
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl FileTail {
    /// The records after the last it read, on disk by `durable` and timed,
    /// about `max` bytes of them: the first write, each record's last write
    /// and time, the records; `None` where there are none.
    #[allow(clippy::type_complexity)]
    fn next(&mut self, durable: u64, max: usize) -> Option<(u64, Vec<u64>, Vec<u64>, Vec<u8>)> {
        let first = self.at.seq + 1;
        let (mut records, mut lasts) = (Vec::new(), Vec::new());
        let times = &self.times;
        let read = fennec_core::engine::tail_read(
            self.map.as_ref(),
            &mut self.at,
            durable,
            max,
            &mut |last| times.of(last).is_some(),
            &mut records,
            &mut lasts,
        );
        if read.is_err() || lasts.is_empty() {
            return None;
        }
        let stamps = lasts.iter().filter_map(|&l| times.of(l)).collect();
        Some((first, lasts, stamps, records))
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl Feed {
    /// The file's records after write `cursor`, a place before the feed
    /// last started -- the writes of the process before, which the ring
    /// never held -- where the file holds them after its image and the
    /// times beside it hold a time for the first:
    /// `exact`, from a record that begins right after it, as a replica
    /// applies a record whole; otherwise from the record holding the write
    /// after it, as `/_changes` reads. Read with no lock held, the file
    /// mapped as far as it is long.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn file_tail(&self, cursor: u64, exact: bool) -> Option<FileTail> {
        let f = self.file.get()?;
        let path = &f.path;
        let (epoch, file_n, from) = {
            let r = lock(&self.ring);
            let n = lock(&f.notes);
            // Only a place before the feed started: one it held and let
            // go of is sent an image, as before.
            if cursor >= n.started {
                return None;
            }
            let from = n
                .places
                .iter()
                .filter(|p| p.epoch == r.epoch && p.at.seq <= cursor)
                .max_by_key(|p| p.at.seq)
                .copied();
            (r.epoch, n.file, from)
        };
        let file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len() as usize;
        let map = fennec_core::fs::map_to_read(&file, len).ok()?;
        let bytes = map.as_ref();
        let from = from
            .filter(|p| tail_before(bytes, p.at.pos) == Some(p.tail))
            .map(|p| p.at);
        // Below the feed's first change, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        let at = fennec_core::engine::tail_find_from(bytes, from, cursor + 1).ok()??;
        reached(f, at, bytes, epoch, file_n);
        if exact && at.seq != cursor {
            return None;
        }
        let times = fennec_core::times::Times::read(&file, path, at.seq, map.as_ref())?;
        // Its first record timed, or nothing: a stream that said hello
        // with no image and then had nothing to send would end, and its
        // replica ask again for ever.
        let mut probe = at;
        let mut first = Vec::new();
        fennec_core::engine::tail_read(
            map.as_ref(),
            &mut probe,
            u64::MAX,
            0,
            &mut |last| times.of(last).is_some(),
            &mut Vec::new(),
            &mut first,
        )
        .ok()?;
        if first.is_empty() {
            return None;
        }
        Some(FileTail {
            map,
            times,
            at,
            epoch,
            file: file_n,
        })
    }

    /// [`Self::changes_after`] from the file, for a cursor the ring no
    /// longer reaches.
    pub(crate) fn file_changes(&self, cursor: u64, max: usize) -> Option<Tail> {
        let mut t = self.file_tail(cursor, false)?;
        let durable = self.durable();
        let (first, lasts, times, bytes) = t.next(durable, max)?;
        if self.epoch() != t.epoch {
            return None;
        }
        // Where the next page begins.
        reached(self.file.get()?, t.at, t.map.as_ref(), t.epoch, t.file);
        Some(Tail::Records {
            first,
            lasts,
            times,
            bytes,
        })
    }
}

/// The 8 bytes before `pos` in `bytes`, as a [`Place`] holds them.
#[cfg(all(unix, target_pointer_width = "64"))]
fn tail_before(bytes: &[u8], pos: usize) -> Option<u64> {
    let b = bytes.get(pos.checked_sub(8)?..pos)?;
    Some(u64::from_le_bytes(b.try_into().unwrap()))
}

/// `at`, a place of the file `bytes` a reader reached in `epoch`, kept
/// for the readers after it ([`Notes::places`]): the oldest let go of past
/// [`PLACES`]. None where `file` is no longer the feed's: a file replaced,
/// or the feed started over, since the read began.
#[cfg(all(unix, target_pointer_width = "64"))]
fn reached(f: &FileTimes, at: fennec_core::engine::TailAt, bytes: &[u8], epoch: u64, file: u64) {
    let Some(tail) = tail_before(bytes, at.pos) else {
        return;
    };
    let mut n = lock(&f.notes);
    if n.file != file {
        return;
    }
    n.places.retain(|p| p.at.seq != at.seq);
    if n.places.len() == PLACES {
        n.places.pop_front();
    }
    n.places.push_back(Place { at, tail, epoch });
}

/// No platform but a 64-bit Unix keeps times beside its file: its feed
/// reads nothing from it, and a reader past the ring takes an image.
#[doc(hidden)]
#[cfg(not(all(unix, target_pointer_width = "64")))]
#[allow(dead_code)] // Never made: nothing is read from the file here.
pub struct FileTail {
    epoch: u64,
}

#[cfg(not(all(unix, target_pointer_width = "64")))]
impl FileTail {
    #[allow(clippy::type_complexity)]
    fn next(&mut self, _: u64, _: usize) -> Option<(u64, Vec<u64>, Vec<u64>, Vec<u8>)> {
        None
    }
}

#[cfg(not(all(unix, target_pointer_width = "64")))]
impl Feed {
    pub(crate) fn file_tail(&self, _: u64, _: bool) -> Option<FileTail> {
        None
    }

    pub(crate) fn file_changes(&self, _: u64, _: usize) -> Option<Tail> {
        None
    }
}

/// The sink a server with replicas writes through: its file, and the feed
/// they are sent from. A write enters the feed as it is appended and
/// becomes sendable once the file's fsync has covered it.
pub struct Tee {
    file: Box<dyn Sink>,
    feed: Arc<Feed>,
    /// The last 8 bytes appended to the file, as it ends once they are
    /// written: what the times noted are bound to beside where the appends
    /// end ([`Self::mark`]), followed here as they pass -- a load of a
    /// record's last word -- so a sink keeping no times pays nothing.
    #[cfg(all(unix, target_pointer_width = "64"))]
    tail: u64,
}

impl Tee {
    /// The sink a database writes `file` through, its records entering
    /// `feed` as they are appended and made sendable as an fsync covers
    /// them: what [`open`] wraps a file's sink in, and what a sink of
    /// another kind -- a simulation's disk -- is wrapped in alike.
    pub fn new(file: Box<dyn Sink>, feed: Arc<Feed>) -> Tee {
        Tee {
            file,
            feed,
            #[cfg(all(unix, target_pointer_width = "64"))]
            tail: 0,
        }
    }

    /// Where the file's appends end, written or not, and the 8 bytes
    /// before it: what each entry the feed notes now is bound to
    /// ([`Feed::note`]). `None` for a file that says no end.
    fn mark(&self) -> Option<(u64, u64)> {
        #[cfg(all(unix, target_pointer_width = "64"))]
        return self.file.appended_end().map(|end| (end, self.tail));
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        None
    }

    /// The times noted and written at once: before a write to the file the
    /// sink makes under the database's lock (a sync, a rewrite, an image
    /// adopted, a close), rare where every write's goes after the lock
    /// ([`Feed::write_noted`]).
    fn note_now(&self) {
        self.feed.write_noted(self.feed.note(self.mark()));
    }

    /// `bytes`, appended to the file.
    #[inline(always)]
    fn appended(&mut self, bytes: &[u8]) {
        #[cfg(all(unix, target_pointer_width = "64"))]
        {
            self.tail = fennec_core::times::tail_after(self.tail, bytes);
        }
        #[cfg(not(all(unix, target_pointer_width = "64")))]
        let _ = bytes;
    }
}

impl Sink for Tee {
    /// Passed on; a history record -- a fork, a replica following -- also
    /// moves the feed's lineage, which no write's record carries.
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.file.append(bytes)?;
        self.appended(bytes);
        if let Some(h) = history_in(bytes) {
            self.feed.set_lineage(&h.lineage);
        }
        Ok(())
    }
    fn append_deferred(&mut self, record: Vec<u8>, from: usize) -> fennec_core::error::Result<()> {
        self.appended(&record[from..]);
        self.file.append_deferred(record, from)
    }
    fn sync_existing(&mut self) -> fennec_core::error::Result<()> {
        self.file.sync_existing()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn remapped(&mut self) -> Option<fennec_core::store::Base> {
        self.file.remapped()
    }
    /// Passed on: the records it writes are the file's, which a replica is
    /// sent once an fsync covers them, as before.
    /// Passed on with no times noted: a follower hands its pending writes
    /// over to the file in the middle of an apply, before their times are
    /// its primary's ([`Feed::sent_times`]). A kill after leaves them with
    /// none, a gap: an image for a reader behind them, as before.
    #[cfg(not(target_arch = "wasm32"))]
    fn written_through(&mut self) -> fennec_core::error::Result<Option<fennec_core::store::Base>> {
        self.file.written_through()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn syncing(&self) -> bool {
        self.file.syncing()
    }
    /// Passed on: a write with no fsync makes nothing sendable. The times
    /// are noted only where the file's sink hands back a write to run,
    /// before it runs: under a `--sync` interval it is asked after every
    /// write, under the database's lock, and most asks write nothing -- a
    /// note at each would take the ring's lock a second time a write for
    /// nothing.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_behind(&mut self, all: bool) -> Option<fennec_core::engine::Durability> {
        let behind = self.file.write_behind(all)?;
        // Where no times are kept (`Noted` holds nothing), the write as it
        // was handed out.
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(noted) = self.feed.note(self.mark()) {
            let feed = Arc::clone(&self.feed);
            return Some(Box::new(move || {
                feed.write_noted(Some(noted));
                behind()
            }));
        }
        Some(behind)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn written_all(&self) -> bool {
        self.file.written_all()
    }
    /// Passed on, so a primary's `compact` writes its file beside the
    /// database as a server without replicas does.
    #[cfg(not(target_arch = "wasm32"))]
    fn side(&self) -> Option<std::path::PathBuf> {
        self.file.side()
    }
    /// Passed on: a primary's or a replica's compact asks its file's volume
    /// for its room as a server without replicas does.
    #[cfg(not(target_arch = "wasm32"))]
    fn free_bytes(&self) -> Option<u64> {
        self.file.free_bytes()
    }
    /// Passed on, so a replica that has replicas of its own takes its
    /// primary's image into a file beside its own as one without does.
    #[cfg(not(target_arch = "wasm32"))]
    fn image_side(&self) -> Option<std::path::PathBuf> {
        self.file.image_side()
    }
    /// The side file holds every write, and is fsynced before it takes the
    /// file's place.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(
        &mut self,
        side: &std::path::Path,
        written: &std::fs::File,
    ) -> fennec_core::error::Result<()> {
        self.note_now();
        self.file.adopt(side, written)?;
        self.feed.mark_durable(self.feed.seq());
        self.feed.replaced();
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn on_swap(&mut self, told: fennec_core::engine::Told) {
        self.file.on_swap(told)
    }
    fn record(&mut self, seq: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.file.record(seq, bytes)?;
        self.appended(bytes);
        self.feed.push(seq, bytes);
        Ok(())
    }
    /// The parts into the file, its claim this file's; the record to the
    /// feed as it came, whose followers each make its claim their own.
    fn record_parts(
        &mut self,
        seq: u64,
        original: &[u8],
        parts: &[&[u8]],
    ) -> fennec_core::error::Result<()> {
        self.file.record_parts(seq, original, parts)?;
        for p in parts {
            self.appended(p);
        }
        self.feed.push(seq, original);
        Ok(())
    }
    fn durable(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU64>> {
        self.file.durable()
    }
    fn set_durable(&mut self, at: u64) {
        self.file.set_durable(at)
    }
    /// The land into the file, which holds the spills; the block to the
    /// feed as the one block record it would have been, which a replica
    /// applies whole -- a land it could not, holding no spill.
    #[cfg(not(target_arch = "wasm32"))]
    fn land(
        &mut self,
        seq: u64,
        spilled: &[&[u8]],
        record: &[u8],
    ) -> fennec_core::error::Result<()> {
        let block = fennec_core::engine::landed_block(spilled, record)?;
        self.file.land(seq, spilled, record)?;
        self.appended(record);
        self.feed.push(seq, &block);
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        // The image holds every write, and is fsynced before it replaces
        // the file.
        self.note_now();
        self.file.rewrite(bytes)?;
        self.feed.mark_durable(self.feed.seq());
        self.feed.replaced();
        Ok(())
    }
    /// Passed on, so the file streams the image into place as it would
    /// without replicas. Left to the default, a checkpoint built the whole
    /// image in memory first: +40.4 MB of heap on a 40 MB file, against
    /// +1.0 MB through the file alone.
    fn rewrite_with(
        &mut self,
        image: &mut dyn FnMut(
            &mut dyn fennec_core::engine::ImageOut,
        ) -> fennec_core::error::Result<()>,
    ) -> fennec_core::error::Result<()> {
        self.note_now();
        self.file.rewrite_with(image)?;
        self.feed.mark_durable(self.feed.seq());
        self.feed.replaced();
        Ok(())
    }
    fn sync(&mut self) -> fennec_core::error::Result<()> {
        let upto = self.feed.seq();
        self.note_now();
        self.file.sync()?;
        self.feed.mark_durable(upto);
        Ok(())
    }
    /// [`Self::sync`] by the file's own fsync: a server's open marking its
    /// run (`Database::note_run`).
    fn sync_direct(&mut self) -> fennec_core::error::Result<()> {
        let upto = self.feed.seq();
        self.note_now();
        self.file.sync_direct()?;
        self.feed.mark_durable(upto);
        Ok(())
    }
    fn flush(&mut self) -> fennec_core::error::Result<Option<Durability>> {
        let upto = self.feed.seq();
        let noted = self.feed.note(self.mark());
        match self.file.flush()? {
            None => {
                self.feed.write_noted(noted);
                self.feed.mark_durable(upto);
                Ok(None)
            }
            Some(durable) => {
                let feed = Arc::clone(&self.feed);
                Ok(Some(Box::new(move || {
                    // The times first: a kill between them and the file's
                    // write leaves an entry its next open cuts rather than
                    // a record untimed. Neither order times a write wrongly.
                    feed.write_noted(noted);
                    // Spans of the request this runs for, when it is
                    // traced: the disk's part and the replicas' apart.
                    let syncing = crate::trace::span("fsync");
                    durable()?;
                    drop(syncing);
                    feed.mark_durable(upto);
                    if !UNWAITED.with(|u| u.get()) {
                        // A simulation's scheduler holds the answer instead,
                        // deciding by `Feed::sent_by` as the streams it
                        // steps send: on its one thread none could while
                        // this waited.
                        #[cfg(fennec_sim)]
                        sim::hand(&feed, upto);
                        #[cfg(not(fennec_sim))]
                        {
                            let sending = crate::trace::span("replication.wait_sent");
                            feed.wait_sent(upto, SENT_WAIT);
                            drop(sending);
                        }
                    }
                    Ok(())
                })))
            }
        }
    }
    /// Passed on, the feed told nothing: it comes after the last sync, which
    /// told it, and a durability still running tells it as before.
    #[cfg(not(target_arch = "wasm32"))]
    fn close_log(&mut self) {
        self.note_now();
        self.file.close_log()
    }
    /// It keeps them, through its feed ([`Feed::note`]) -- where the build
    /// keeps any: in a 32-bit one and Windows's a note is nothing, and the
    /// file's open removes the times whatever this answers
    /// (`fs::forget_times_unless_kept`).
    #[cfg(not(target_arch = "wasm32"))]
    fn keeps_times(&self) -> bool {
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn appended_end(&self) -> Option<u64> {
        self.file.appended_end()
    }
}

/// The records' times before the file's last write: the file's own drop,
/// after this, writes what it still holds.
impl Drop for Tee {
    fn drop(&mut self) {
        self.note_now();
    }
}

/// The history a history record holds, `[8][0][length][history]`; `None`
/// for any other record.
fn history_in(record: &[u8]) -> Option<History> {
    let body = fennec_core::engine::record_body(record, fennec_core::history::RECORD)?;
    History::decode(body).ok()
}

/// Opens a file for a server that has replicas, or is one, with its writes
/// going through a [`Tee`] to a feed of `buffer` bytes.
///
/// The file is fsynced as it is: a process that died leaves bytes it wrote
/// but never synced, and those are the first a replica could be sent. A
/// last record it cut short is cut off first, as `fs::open` does; it was
/// never synced, so no replica was sent it.
pub fn open(path: &str, buffer: usize) -> fennec_core::error::Result<(Database, Arc<Feed>)> {
    open_with(path, buffer, true)
}

/// [`open`], mapped like any other file or -- `mapped` false, `fennec-server
/// --no-mmap` -- read into memory.
pub fn open_with(
    path: &str,
    buffer: usize,
    mapped: bool,
) -> fennec_core::error::Result<(Database, Arc<Feed>)> {
    open_as(path, buffer, mapped, false, None)
}

/// [`open_with`] as a server opens its file: the vectors the open would
/// link into a graph are left for [`crate::link::beside`] to link
/// (`fennec_core::fs::open_serving`).
pub fn open_serving(
    path: &str,
    buffer: usize,
    mapped: bool,
) -> fennec_core::error::Result<(Database, Arc<Feed>)> {
    open_as(path, buffer, mapped, true, None)
}

/// [`open_serving`], the file's sink put in `within` before the feed's goes
/// around it: a tenant's, holding `<file>.lock` (`fennec_abi::lock::Holding`)
/// -- let go when the database is, whoever holds it last: a tenant's
/// follower holds it beside the registry -- and telling what names the file
/// of each image before its rename ([`Sink::on_swap`]).
pub fn open_serving_within(
    path: &str,
    buffer: usize,
    mapped: bool,
    within: impl FnOnce(Box<dyn Sink>) -> fennec_core::error::Result<Box<dyn Sink>>,
) -> fennec_core::error::Result<(Database, Arc<Feed>)> {
    open_as(path, buffer, mapped, true, Some(Box::new(within)))
}

fn open_as(
    path: &str,
    buffer: usize,
    mapped: bool,
    serving: bool,
    within: Option<Box<fennec_core::fs::Wrap<'_>>>,
) -> fennec_core::error::Result<(Database, Arc<Feed>)> {
    let feed = Feed::new(buffer);
    let made = Arc::clone(&feed);
    let wrap: Box<fennec_core::fs::Wrap<'_>> = Box::new(move |mut file| {
        file.sync_existing()?;
        let file = match within {
            Some(within) => within(file)?,
            None => file,
        };
        Ok(Box::new(Tee::new(file, made)) as Box<dyn Sink>)
    });
    let db = match serving {
        true => fennec_core::fs::open_serving(path, mapped, wrap)?,
        false => fennec_core::fs::open_with(path, mapped, wrap)?,
    };
    feed.set_lineage(&db.history().lineage);
    #[cfg(all(unix, target_pointer_width = "64"))]
    feed.back_with(fennec_core::fs::resolved(std::path::Path::new(path)));
    feed.start_opened(db.change_seq())?;
    Ok((db, feed))
}

/// Puts a server's file's history where its flags say before anyone is
/// served -- one rule, where the database server and the router each kept a
/// copy. `--replica-of` has the file follow: a replica marks its file as one
/// before it has heard from its primary. A replica's file opens as a
/// primary only when `--promote` says so, and its history forks there, so
/// no replica of the old primary is streamed the new one's writes as if
/// they were its own; without either flag it is refused rather than opened
/// refusing every write. A primary gets a history of its own the first time
/// it has replicas -- the root history is every database's. `role` is what
/// a replica's file is to the server ("a replica's file", "a standby's
/// directory"), `takes` what a primary takes ("writes").
///
/// A primary's run is settled after ([`settle_run`]) where `runs` says its
/// file is streamed -- a database server's, not the router's directory,
/// which only routers follow, by replication.
pub fn settle_history(
    db: &mut Database,
    path: &str,
    (role, takes): (&str, &str),
    replicating: bool,
    follows: bool,
    promote: bool,
    runs: bool,
) -> std::result::Result<(), String> {
    let following = db.history().following;
    let result = if follows {
        // The lineage as the file had it, before a fork the open made
        // where it did not stop clean: one no primary holds.
        db.follow(db.history_found().lineage)
    } else if promote && following {
        let id = fork_id(db.history(), fresh_id());
        // Its run noted on the new history, a server's file's.
        let r =
            db.fork(id)
                .and_then(|_| db.sync())
                .and_then(|_| if runs { db.note_run() } else { Ok(()) });
        if r.is_ok() {
            crate::log!(
                "promoted: {path} takes {takes} from change {} on, history {id:016x}",
                db.change_seq()
            );
        }
        r
    } else if following {
        return Err(format!(
            "{path} is {role}. Start it with --replica-of <primary> to go on following, \
             or with --promote to take {takes} -- its history forks there"
        ));
    } else {
        if promote {
            crate::log!("--promote: {path} is not {role}; it opens as it is");
        }
        match runs {
            true => settle_run(db, replicating).map(|forked| {
                if let Some(id) = forked.filter(|_| !db.stopped_clean()) {
                    crate::log!("{}", unclean_fork(path, db.change_seq(), id));
                }
            }),
            false if promote => Ok(()),
            false if replicating && db.history().lineage.is_empty() => {
                db.fork(fresh_id()).and_then(|_| db.sync())
            }
            false => Ok(()),
        }
    };
    result.map_err(|e| format!("could not settle {path}'s history: {e}"))
}

/// A primary's run, settled as a server opens its file to write it: a
/// history of its own where the file did not stop clean
/// (`Database::stopped_clean`) -- the open forked it already, before
/// anything it wrote (`Database::forked_on_open`), and a sink that is no
/// file's, a simulation's, forks here -- or where it is to have its first
/// replica and is on the root's, every database's; then the run noted
/// (`Database::note_run`), on disk before anything is served, its note
/// written again after each rewrite's image. The id of the history it
/// forked, where it forked.
///
/// A change stream is sent a write before its fsync -- under `--sync <ms>`
/// and `off` by design, under `always` in the moment between the append and
/// the fsync -- and a server that comes back from a power loss at an older
/// change numbers its next writes with the changes its streams already
/// had. Forked where the file came back, every change past it is another
/// history's, and a stream resumed past it is seeded again
/// (`sse::Opened::open`, `History::holds`); one at or before it resumes, as
/// a replica does across a promotion. The note keeps the file from ending
/// with the last stop's mark while this run writes it: a power loss that
/// takes all this run wrote then still leaves a file that did not stop
/// clean.
pub fn settle_run(db: &mut Database, replicating: bool) -> fennec_core::error::Result<Option<u64>> {
    if let Some(id) = db.forked_on_open() {
        db.note_run()?;
        return Ok(Some(id));
    }
    let forked = (!db.stopped_clean() || (replicating && db.history().lineage.is_empty()))
        .then(|| fork_id(db.history(), fresh_id()));
    if let Some(id) = forked {
        db.fork(id)?;
    }
    // The fork's record on disk with the note, by its one fsync.
    db.note_run()?;
    Ok(forked)
}

/// What a server says as it forks the history of a file that did not stop
/// clean.
pub fn unclean_fork(path: &str, seq: u64, id: u64) -> String {
    format!(
        "{path} did not stop clean: its history forks at change {seq} (history {id:016x}), \
         and a change stream resumed past it is seeded again"
    )
}

// ------------------------------------------------------------- the primary

/// A server's part in replication: the token replicas and operators
/// present, the feed it serves replicas from, and the primary it follows.
pub struct Replication {
    /// `None` for a server that keeps its feed for `/_changes` alone
    /// (`--cdc`): no replica is fed. Never an empty token, which an empty
    /// `Bearer` would match. Wiped as it is let go: a tenant's is a copy of
    /// its node's, made at each open and dropped as the tenant closes.
    token: Option<crate::crypto::Secret>,
    feed: Option<Arc<Feed>>,
    follower: Option<Arc<Follower>>,
    streams: Mutex<Vec<Stream>>,
    /// The last digest made for a replica's comparison, by history and
    /// change, and the one walk at a time (`/_replication/digest`).
    kept: crate::digest::Kept,
}

/// A replica being fed, as the primary's status lists it.
#[derive(Clone)]
struct Stream {
    key: u64,
    peer: String,
    sent: u64,
    image: bool,
}

impl Replication {
    pub fn new(
        token: Option<String>,
        feed: Option<Arc<Feed>>,
        follower: Option<Arc<Follower>>,
    ) -> Arc<Replication> {
        Arc::new(Replication {
            token: token.filter(|t| !t.is_empty()).map(Into::into),
            feed,
            follower,
            streams: Mutex::new(Vec::new()),
            kept: crate::digest::Kept::default(),
        })
    }

    /// Ends the streams replicas are reading, and stops the follower: the
    /// database is going (a tenant deleted or moved).
    pub fn close_streams(&self) {
        if let Some(feed) = &self.feed {
            feed.close();
        }
        if let Some(f) = &self.follower {
            f.halt();
        }
    }

    /// Undoes [`Self::close_streams`] when the database stays after all -- a
    /// tenant delete that gave up with 409. Left closed, the tenant went on
    /// taking writes its replicas were never sent, and a replica stopped
    /// following for good.
    pub fn reopen_streams(&self, follower_name: String) {
        if let Some(feed) = &self.feed {
            feed.reopen();
        }
        if let Some(f) = &self.follower {
            let following =
                f.db.read()
                    .unwrap_or_else(|e| e.into_inner())
                    .history()
                    .following;
            if following {
                if let Err(e) = f.start(follower_name) {
                    crate::log!("could not follow again: {e}");
                }
            }
        }
    }

    /// The follower, on a server that follows one: what a promotion goes
    /// through (`/_admin/tenants/<t>/promote` on a replica node).
    pub fn follower(&self) -> Option<&Arc<Follower>> {
        self.follower.as_ref()
    }

    fn authorized(&self, req: &Request) -> bool {
        let given = req
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        let ok = self
            .token
            .as_ref()
            .is_some_and(|t| ct_eq(given.as_bytes(), t.as_bytes()));
        if ok {
            crate::audit::verified();
        }
        ok
    }

    /// The writes kept for replicas, which `/_changes` reads too.
    pub fn feed(&self) -> Option<&Arc<Feed>> {
        self.feed.as_ref()
    }
}

/// `/_replication/...` of a file's server or a router's directory,
/// answered here: the stream, the status and the promotion. `None` means
/// the request was a stream, which took the connection over and has
/// ended.
pub fn handle(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    repl: &Replication,
    req: &Request,
) -> Option<Response> {
    answer(out, db, repl, req, promoting)
}

/// `/t/<tenant>/_replication/...` of a node of tenants: the stream and the
/// status, and no promotion. A tenant's copy is promoted by the node's
/// admin alone (`POST /_admin/tenants/<t>/promote`, `Tenants::promote_as`),
/// which a router's failover calls, held to the lease's fence and to the
/// lineage and history the router knows, its `.follows` forgotten, its
/// identity renewed, the node's stream told and the audit written. Here,
/// with the replication token every node of a region and every archiver
/// holds, the copy forked past all of it: the router counted it a standby
/// still, and without `--lease` it took writes beside its primary. The
/// path is 404 as any a node does not serve.
pub fn handle_tenant(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    repl: &Replication,
    req: &Request,
) -> Option<Response> {
    answer(out, db, repl, req, |_, req| unknown(req))
}

/// The routes every replication answers, the token asked first; `rest`
/// answers any other.
fn answer(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    repl: &Replication,
    req: &Request,
    rest: fn(&Replication, &Request) -> Response,
) -> Option<Response> {
    use crate::http::Method;
    if !repl.authorized(req) {
        return Some(
            Response::error(401, "invalid or missing replication token")
                .header("WWW-Authenticate", "Bearer"),
        );
    }
    match (req.method, req.segments().as_slice()) {
        (Method::Get, ["_replication"]) => {
            stream(out, db, repl, req);
            None
        }
        (Method::Get, ["_replication", "status"]) => Some(status(db, repl)),
        // What the copy holds, summed, for a replica comparing itself with
        // it at one change: the replication token reads every row through
        // the stream already, so it learns nothing new here. The change is
        // named before the walk, and the answer ends with the connection.
        (Method::Get, ["_replication", "digest"]) => {
            crate::digest::kept_answer(out, db, &repl.kept);
            None
        }
        _ => Some(rest(repl, req)),
    }
}

/// `POST /_replication/promote`: a file's server's and a router's
/// directory's, never a tenant's ([`handle_tenant`]). It reads nothing past
/// its path, and says so of what is sent beside it: a `dry_run`, or the
/// `lineage` a tenant's promotion is held to, was passed over and the
/// replica promoted, which nothing takes back.
fn promoting(repl: &Replication, req: &Request) -> Response {
    use crate::http::Method;
    match (req.method, req.segments().as_slice()) {
        (Method::Post, ["_replication", "promote"]) if !crate::admin::bare(req) => Response::error(
            400,
            "`POST /_replication/promote` takes no query string and no body",
        ),
        (Method::Post, ["_replication", "promote"]) => match &repl.follower {
            None => Response::error(409, "this server is not a replica"),
            Some(f) => match f.promote(fresh_id()) {
                Ok((seq, id)) => Response::json(
                    200,
                    format!("{{\"promoted\":true,\"seq\":{seq},\"history\":\"{id:016x}\"}}"),
                ),
                Err(e) => Response::error(500, &e.to_string()),
            },
        },
        _ => unknown(req),
    }
}

fn unknown(req: &Request) -> Response {
    Response::error(404, &format!("path `{}`", req.path))
}

impl Replication {
    /// A scrape's part of it: how many replicas a primary feeds, and how far
    /// a replica trails -- the same figures `/_replication/status` gives. A
    /// router's scrape takes its directory's.
    pub fn metrics(&self, out: &mut crate::metrics::Text, seq: u64) {
        if let Some(feed) = &self.feed {
            out.family("fennec_replicas", "gauge", "Replicas being fed now.");
            out.sample("fennec_replicas", &[], lock(&self.streams).len());
            out.family(
                "fennec_replication_sent_waits_timed_out_total",
                "counter",
                SENT_WAITS_HELP,
            );
            out.sample(
                "fennec_replication_sent_waits_timed_out_total",
                &[],
                feed.waited_out(),
            );
        }
        let Some(f) = &self.follower else {
            return;
        };
        let st = lock(&f.state).clone();
        out.family(
            "fennec_replica_connected",
            "gauge",
            "1 while this replica is connected to its primary.",
        );
        out.sample("fennec_replica_connected", &[], st.connected as u8);
        out.family(
            "fennec_replica_behind",
            "gauge",
            "Writes on the primary's disk this replica has not applied.",
        );
        out.sample(
            "fennec_replica_behind",
            &[],
            st.primary_durable.saturating_sub(seq),
        );
        out.family(
            "fennec_replica_lag_seconds",
            "gauge",
            "How old, by the primary's clock, the writes this replica holds were as it last read the stream -- writes waiting in the sockets between them included, which fennec_replica_behind cannot count -- or, once nothing has come for 3 s, are now.",
        );
        out.sample(
            "fennec_replica_lag_seconds",
            &[],
            st.lag.at(now_ms(), st.contact.map(|t| t.elapsed())) as f64 / 1000.0,
        );
        if let Some(t) = st.contact {
            out.family(
                "fennec_replica_last_contact_seconds",
                "gauge",
                "Since the primary was last heard from, a keep-alive included.",
            );
            out.sample(
                "fennec_replica_last_contact_seconds",
                &[],
                t.elapsed().as_secs_f64(),
            );
        }
        out.family(
            "fennec_replica_images_total",
            "counter",
            "Whole images taken from the primary: at the start, and after falling behind its buffer.",
        );
        out.sample("fennec_replica_images_total", &[], st.images);
        out.family(
            "fennec_replica_reconnects_total",
            "counter",
            "Connections to the primary made again after one was lost.",
        );
        out.sample("fennec_replica_reconnects_total", &[], st.reconnects);
        if !f.is_compared() {
            return;
        }
        comparisons_counted(
            out,
            [
                "fennec_replica_comparisons_total",
                "fennec_replica_comparisons_skipped_total",
                "fennec_replica_comparisons_mismatched_total",
            ],
        );
    }
}

/// `fennec_replication_sent_waits_timed_out_total`'s help: a file's scrape
/// and a router's sample a feed's count ([`Feed::waited_out`]), a node's
/// the process's ([`sent_waits_timed_out`]). One text, each family written
/// where it is sampled: a function the two called cost the release
/// `fennec-server` 384 bytes of `__text` more than the two inline (macOS
/// arm64).
pub(crate) const SENT_WAITS_HELP: &str = "Syncs -- a --sync always write's, a file's --sync <ms> pass's -- that waited their whole second for a replica's stream to send what they made durable; the stream is then not waited for until it catches up, and writes answered meanwhile may not be on that replica. A --dir node counts its tenants' together.";

/// The comparisons with a primary at one change (`--replica-compare`) as
/// the families `names` -- made, skipped, mismatched -- a file's replica's
/// and a node's copies' summed, each name written out whole for the scan
/// of the names the code declares (`tests/api_golden.rs`).
pub(crate) fn comparisons_counted(out: &mut crate::metrics::Text, names: [&str; 3]) {
    let helps = [
        "Comparisons of a replica's digest with its primary's at one change (--replica-compare).",
        "Comparisons passed over: the replica stood past the change its primary named, or did not reach it within a period.",
        "Comparisons that found a replica holding other rows than its primary at one change: re-seed it.",
    ];
    for ((name, help), n) in names.iter().zip(helps).zip(comparisons()) {
        out.family(name, "counter", help);
        out.sample(name, &[], n);
    }
}

fn status(db: &Arc<RwLock<Database>>, repl: &Replication) -> Response {
    let (seq, history, following) = {
        let g = db.read().unwrap_or_else(|e| e.into_inner());
        (g.change_seq(), g.history().current(), g.history().following)
    };
    let mut out = format!(
        "{{\"role\":\"{}\",\"seq\":{seq},\"history\":\"{history:016x}\"",
        if following { "replica" } else { "primary" }
    );
    if let Some(feed) = &repl.feed {
        out.push_str(&format!(",\"durable\":{},\"replicas\":[", feed.durable()));
        // Copied out, so that the feed's lock is never taken inside the
        // list's.
        let streams = lock(&repl.streams).clone();
        for (i, s) in streams.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"peer\":");
            fennec_core::json::escape_into(&mut out, &s.peer);
            out.push_str(&format!(
                ",\"sent\":{},\"image\":{},\"waited\":{}}}",
                s.sent,
                s.image,
                feed.waits_for(s.key)
            ));
        }
        out.push(']');
    }
    if let Some(f) = &repl.follower {
        let st = lock(&f.state).clone();
        out.push_str(",\"primary\":");
        fennec_core::json::escape_into(&mut out, f.upstream.url());
        out.push_str(&format!(
            ",\"connected\":{},\"primary_durable\":{},\"behind\":{},\"lag_ms\":{},\"last_contact_ms\":{},\"images\":{},\"reconnects\":{}",
            st.connected,
            st.primary_durable,
            st.primary_durable.saturating_sub(seq),
            st.lag.at(now_ms(), st.contact.map(|t| t.elapsed())),
            st.contact.map_or(-1, |t| t.elapsed().as_millis() as i64),
            st.images,
            st.reconnects,
        ));
        if let Some(e) = &st.error {
            out.push_str(",\"error\":");
            fennec_core::json::escape_into(&mut out, e);
        }
        if let Some(c) = f.last_compared() {
            out.push_str(&format!(
                ",\"compared\":{{\"seq\":{},\"at_ms\":{},\"result\":\"{}\"}}",
                c.seq,
                c.at_ms,
                c.outcome.word()
            ));
        }
    }
    out.push('}');
    Response::json(200, out)
}

/// A message of the stream into `out`: its `tag`, its body's length in
/// eight bytes, then the body, `parts` end to end.
#[doc(hidden)]
pub fn message(out: &mut impl Write, tag: u8, parts: &[&[u8]]) -> io::Result<()> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut head = [0u8; 9];
    head[0] = tag;
    head[1..].copy_from_slice(&(len as u64).to_le_bytes());
    out.write_all(&head)?;
    for p in parts {
        out.write_all(p)?;
    }
    Ok(())
}

/// An image's message: its head, `before`, then the image written as it
/// is read ([`PinnedImage::write_to`]) -- its documents from the database's
/// file and segments as they stood at the pin, never gathered. Built whole
/// in the primary's memory, an image was a second copy of the database
/// there, and one larger than that memory was killed at its first follow
/// (docs/design/replication.md#an-image-sent-as-it-is-read).
pub(crate) fn image_message(
    out: &mut impl Write,
    tag: u8,
    before: &[&[u8]],
    image: &PinnedImage,
) -> io::Result<()> {
    let len = before.iter().map(|p| p.len() as u64).sum::<u64>() + image.len();
    let mut head = [0u8; 9];
    head[0] = tag;
    head[1..].copy_from_slice(&len.to_le_bytes());
    out.write_all(&head)?;
    for p in before {
        out.write_all(p)?;
    }
    image.write_to(out)
}

/// The least an image a server sends -- a follow's, a backup's, an
/// archive's, a node stream's, a move's -- goes out at, in bytes a second,
/// past [`SILENCE`]: its time is that and a second more for every 64 KiB
/// its receiver took ([`Pace`]), and past it the server ends the stream.
/// A pin holds the image until it is out -- each collection's id index (12
/// bytes a row), up to 8 MB of the open segment copied, and the disk of a
/// file a compact renamed over since -- and the socket's write timeout
/// alone bounds only a receiver taking nothing: one taking a few bytes
/// within each held it for as long as it liked. 512 kbit/s is far below a
/// receiver that can keep a copy -- a replica, a backup, an archiver or a
/// move's target, each writing to a disk; a 254 MB image went out in 40 ms
/// on loopback and is taken in under a second -- and holds a 1 GiB image,
/// a node's largest, to some 4.6 hours. A bound nearer a working link's
/// rate would end a slow replica's image for good, sent again and pinned
/// again at every try, which costs the primary more than one slow send.
const IMAGE_RATE: u64 = 64 << 10;

/// [`Pace`]'s grace in milliseconds and its bytes a second: [`SILENCE`]
/// and [`IMAGE_RATE`], but where a test set its own ([`set_image_pace`]).
static PACE: [AtomicU64; 2] = [
    AtomicU64::new(SILENCE.as_millis() as u64),
    AtomicU64::new(IMAGE_RATE),
];

/// Holds every image this process sends or takes to `grace` and `rate`
/// bytes a second ([`Pace`]): a test's, whose receiver reads slower than
/// it in seconds rather than hours.
#[doc(hidden)]
pub fn set_image_pace(grace: Duration, rate: u64) {
    PACE[0].store(grace.as_millis() as u64, Ordering::Relaxed);
    PACE[1].store(rate.max(1), Ordering::Relaxed);
}

/// An image going out: when it began, and how many of its bytes its
/// connection took.
pub(crate) struct Pace {
    began: Instant,
    sent: u64,
}

impl Pace {
    pub(crate) fn new() -> Pace {
        Pace {
            began: Instant::now(),
            sent: 0,
        }
    }

    /// Whether `sent` bytes in `took` kept the pace: [`IMAGE_RATE`] past
    /// [`SILENCE`]. What the sender ends an image by, and what its receiver
    /// says a cut came from.
    fn kept(sent: u64, took: Duration) -> bool {
        let (grace, rate) = (
            PACE[0].load(Ordering::Relaxed),
            PACE[1].load(Ordering::Relaxed),
        );
        let earned = grace.saturating_add(sent.saturating_mul(1000) / rate);
        took.as_millis() as u64 <= earned
    }

    /// Before each write of the image to `conn`, in the writer under the
    /// stream's buffer, where a slow receiver's write blocks: past its
    /// pace, the image is ended, said in the log, and the stream with it.
    fn check(&self, conn: &crate::conn::Conn) -> io::Result<()> {
        let took = self.began.elapsed();
        if Pace::kept(self.sent, took) {
            return Ok(());
        }
        let peer = conn.peer_addr().map(|a| a.to_string()).unwrap_or_default();
        let words = slower();
        crate::log!(
            "replication: the image to {peer} ended, {} of its bytes taken in {} s: {words}",
            self.sent,
            took.as_secs(),
        );
        Err(io::Error::new(io::ErrorKind::TimedOut, words))
    }

    /// `n` more of the image's bytes taken.
    fn took(&mut self, n: usize) {
        self.sent += n as u64;
    }
}

/// What an image taken too slowly is ended with: the sender's log line, and
/// its receiver's words for the cut ([`taken_of`]).
fn slower() -> String {
    let rate = PACE[1].load(Ordering::Relaxed);
    format!(
        "a server ends an image taken slower than {} KiB a second",
        rate >> 10
    )
}

/// A stream's connection as its buffer writes it: an image held to its
/// pace while one goes out (`image`), each write of it looked at before it
/// may block. The follow's stream and a move's export write through it --
/// one writer type, whose code the binary holds once -- and the node's
/// stream through its own (`node_stream`'s `Out`).
pub(crate) struct Sending<'a> {
    pub(crate) conn: &'a crate::conn::Conn,
    pub(crate) image: Option<Pace>,
}

impl Write for Sending<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut conn = self.conn;
        paced(&mut self.image, conn, || conn.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.conn)
    }
}

/// [`Pace::check`] and [`Pace::took`] around a write of `pace`'s image
/// through `write`: the node stream's.
pub(crate) fn paced(
    pace: &mut Option<Pace>,
    conn: &crate::conn::Conn,
    write: impl FnOnce() -> io::Result<usize>,
) -> io::Result<usize> {
    if let Some(p) = pace {
        p.check(conn)?;
    }
    let n = write()?;
    if let Some(p) = pace {
        p.took(n);
    }
    Ok(n)
}

/// `values` as a message carries them, eight bytes each, little-endian.
#[doc(hidden)]
pub fn u64s(values: &[u64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Records -- or an image, whose records follow its magic and counter --
/// as they are where the follower reads checked ones, and as a version
/// before checksums wrote them where it does not.
pub(crate) fn plain_unless(sums: bool, bytes: Vec<u8>) -> fennec_core::error::Result<Vec<u8>> {
    match sums {
        true => Ok(bytes),
        false if bytes.starts_with(&fennec_core::engine::MAGIC[..]) => {
            fennec_core::engine::plain_image(&bytes)
        }
        false => fennec_core::engine::plain_records(&bytes),
    }
}

/// What a stream is asked for, as `GET /_replication`'s query asks it:
/// where its reader stands -- `since` changes in, on `history` -- and
/// whether it wants an image whatever the positions say (`image`), or that
/// image `alone`, the stream ending once it is out: a server's own archive
/// takes one so, on a pair of its own, while its writes' stream goes on
/// ([`serve_self`]).
#[derive(Clone, Copy, Debug)]
pub struct Asking {
    pub since: u64,
    pub history: u64,
    pub image: bool,
    pub alone: bool,
}

/// A stream's request, read: [`Asking`], and what its reader is.
struct Asked {
    asking: Asking,
    /// Its reader reads checked records (`sums=1`).
    sums: bool,
    /// A promotion could take a write from it ([`Feed::standby_sent`]).
    standby: bool,
    /// The server's own archive's ([`serve_self`]): no peer the status
    /// lists, and no end at the shutdown's [`crate::conn::ending`].
    own: bool,
}

/// Feeds a replica: a hello, an image when it needs one, then the writes as
/// they reach the disk. It takes the connection over and returns when the
/// replica goes away or has to start again.
fn stream(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    repl: &Replication,
    req: &Request,
) {
    let Some(feed) = &repl.feed else {
        let _ = Response::error(409, "this server feeds no replicas").write(out, false, false);
        return;
    };
    let param = |k: &str| {
        req.query
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    };
    let asking = Asking {
        since: param("since").and_then(|v| v.parse().ok()).unwrap_or(0),
        history: param("history")
            .and_then(|v| u64::from_str_radix(v, 16).ok())
            .unwrap_or(0),
        image: param("image") == Some("1"),
        alone: false,
    };
    let asked = Asked {
        asking,
        // A follower that reads checked records says so. One that does not
        // -- an older binary, which refuses the first -- is sent each record
        // as a version before checksums wrote it, the image too, so that a
        // rolling upgrade keeps it following
        // ([`fennec_core::engine::plain_records`]).
        sums: param("sums") == Some("1"),
        // An archiver says so, and a read replica: no promotion takes a
        // write from either's stream, so no hook's answer waits for it
        // ([`Feed::standby_sent`]).
        standby: param("archive") != Some("1") && param("reader") != Some("1"),
        own: false,
    };
    send(out, db, feed, Some(repl), asked);
}

/// The stream a server archives itself from (`fennec-server --archive-to`):
/// [`stream`]'s own body over `conn`, the server's end of a loopback pair
/// it made -- no listener, no token, no request read -- marked an
/// archiver's and read with sums, its reader [`Receiver::of_own`]. Never
/// listed among the replicas the status and `fennec_replicas` count, and
/// never ended by the shutdown's [`crate::conn::ending`]: the shutdown
/// waits for its archive to take what it synced last, then stops the
/// reader, whose going away ends this. Returns as [`stream`] does.
pub fn serve_self(conn: TcpStream, db: &Arc<RwLock<Database>>, feed: &Arc<Feed>, asking: Asking) {
    let conn = crate::conn::Conn::Plain(conn);
    let asked = Asked {
        asking,
        sums: true,
        standby: false,
        own: true,
    };
    send(&mut &conn, db, feed, None, asked);
}

/// A stream's body, a replica's ([`stream`]) or the server's own archive's
/// ([`serve_self`]): `listed` where the status lists it.
fn send(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    feed: &Arc<Feed>,
    listed: Option<&Replication>,
    asked: Asked,
) {
    let Asking {
        since,
        history,
        image: force,
        alone,
    } = asked.asking;
    let force = force || alone;
    let (sums, standby) = (asked.sums, asked.standby);
    // The shutdown's end of the streams, but the server's own archive's,
    // which its shutdown ends once the archive took what it synced last.
    let ending: fn() -> bool = match asked.own {
        true => || false,
        false => crate::conn::ending,
    };

    judged!(db, feed, since, history, force, sums => seq, lineage, epoch, image, tail);
    let image = match image.transpose() {
        Ok(i) => i,
        Err(e) => {
            let _ = Response::error(500, &e.to_string()).write(out, false, false);
            return;
        }
    };
    // An image goes out once the primary's disk holds all of it.
    if image.is_some() {
        let deadline = Instant::now() + DURABLE_WAIT;
        while let Some(turn) = image_waits(feed, seq, epoch, deadline, &SystemClocks) {
            match turn {
                Turn::Wait(wait) => wait.on(feed, ending),
                _ => {
                    let _ = Response::error(503, "the primary's disk has not caught up")
                        .write(out, false, false);
                    return;
                }
            }
        }
    }

    let _ = out.set_write_timeout(Some(SILENCE));
    let mut head = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-fennec-replication\r\n\
         Cache-Control: no-cache, no-transform\r\nConnection: close\r\n\
         X-Accel-Buffering: no\r\n",
    );
    crate::request_id::with(|id| {
        if !id.is_empty() {
            head.push_str(crate::request_id::HEADER);
            head.push_str(": ");
            head.push_str(id);
            head.push_str("\r\n");
        }
    });
    crate::audit::push_verified(&mut head);
    head.push_str("\r\n");
    let key = fresh_id();
    if let Some(repl) = listed {
        lock(&repl.streams).push(Stream {
            key,
            peer: out.peer_addr().map(|a| a.to_string()).unwrap_or_default(),
            sent: seq,
            image: image.is_some(),
        });
    }
    let _gone = listed.map(|repl| Unlist(repl, key));

    hello_body!(hello, image.is_some(), seq, feed, lineage);
    let sending = Sending {
        conn: out,
        image: None,
    };
    let mut w = io::BufWriter::with_capacity(MESSAGE + 64, sending);
    let opened = w.write_all(head.as_bytes()).and_then(|_| {
        message(&mut w, b'H', &[&hello])?;
        if let Some(image) = &image {
            // Held to its pace until it is out, its last bytes flushed.
            w.get_mut().image = Some(Pace::new());
            image_message(&mut w, b'I', &[], image)?;
        }
        w.flush()
    });
    w.get_mut().image = None;
    drop(image);
    // An image asked for alone ends here, never a stream a write waits for.
    if opened.is_err() || alone {
        return;
    }

    // A durable write waits for this stream from here on: what it held
    // before, the image's, it already has. Never for the server's own
    // archive's: both ends of its stream are this process's, so a write it
    // was sent is held by nothing a crash of the server spares, and the
    // wait bought no answer anything. Under `--sync always`, one client in
    // Docker, it cost a durable write 44 us at the median (0.162 to 0.206
    // ms) and 23% of a client's writes a second.
    if !asked.own {
        feed.sending_standby(key, seq, standby);
    }
    let _stopped = Stopped(feed, key);
    // The one shutdown wakes the stream to end it, its end over TLS a
    // `close_notify`.
    out.on_ending({
        let feed = Arc::clone(feed);
        move || feed.nudge()
    });
    // The hello told the replica where this disk stands.
    let mut turns = Turns::new(key, seq, epoch, sums, tail, &SystemClocks);
    loop {
        match turns.turn(feed, &SystemClocks, ending) {
            Turn::Writes {
                first,
                last,
                times,
                records,
            } => {
                let n = times.len() as u64;
                let sent = message(&mut w, b'W', &[&u64s(&[first, n]), &u64s(&times), &records])
                    .and_then(|_| w.flush());
                if sent.is_err() {
                    return;
                }
                turns.wrote(feed, last);
                if let Some(repl) = listed {
                    if let Some(s) = lock(&repl.streams).iter_mut().find(|s| s.key == key) {
                        s.sent = last;
                    }
                }
            }
            Turn::Alive(body) => {
                if message(&mut w, b'K', &[&body])
                    .and_then(|_| w.flush())
                    .is_err()
                {
                    return;
                }
                turns.told(&SystemClocks);
            }
            Turn::Wait(wait) => wait.on(feed, ending),
            Turn::End(why) => {
                if let Some(why) = why {
                    let _ = message(&mut w, b'E', &[why.as_bytes()]).and_then(|_| w.flush());
                }
                return;
            }
        }
    }
}

/// What a stream does next ([`Turns::turn`]); a turn's I/O and its waits
/// are its caller's.
#[doc(hidden)]
pub enum Turn {
    /// Send the writes `first` to `last`, a record each time of `times` in
    /// `records`, in a `W`, then say so ([`Turns::wrote`]).
    Writes {
        first: u64,
        last: u64,
        times: Vec<u64>,
        records: Vec<u8>,
    },
    /// Send this keep-alive's body in a `K`, then say so ([`Turns::told`]).
    Alive(Vec<u8>),
    /// Wait, then turn again.
    Wait(Wait),
    /// End the stream, in an `E` saying why where there are words: none
    /// for the shutdown's end.
    End(Option<&'static str>),
}

/// What a stream waits for ([`Wait::on`]).
#[doc(hidden)]
pub enum Wait {
    /// A write after `after` on the disk, the feed starting over or the
    /// shutdown: every write on disk is sent, and an `ALIVE` at most passes
    /// before it says so.
    Write { after: u64, epoch: u64 },
    /// The disk holding an image's change: a write after `after` on it, or
    /// 100 ms, before it is looked at again ([`image_waits`]).
    Disk { after: u64, epoch: u64 },
}

impl Wait {
    /// The wait, on `feed`: a thread's, which a simulation's scheduler
    /// stands in for. Inlined into the stream's loop, as the waits were
    /// before the split: called, it cost the stream 54 instructions a turn
    /// more (`examples/repl_turns.rs` `send` under callgrind, aarch64 musl:
    /// 3 496 a message where the loop before the split took 3 410).
    #[inline(always)]
    pub(crate) fn on(self, feed: &Feed, ending: fn() -> bool) {
        match self {
            Wait::Write { after, epoch } => feed.wait_unless(after, epoch, ALIVE, ending),
            Wait::Disk { after, epoch } => feed.wait(after, epoch, Duration::from_millis(100)),
        }
    }
}

/// Whether an image of change `seq` waits before it goes out: `None` once
/// the primary's disk holds all of it, [`Wait::Disk`] until then, and an
/// end past `deadline`, which its caller answers 503. The image's own turn,
/// before the stream's head, its time read through `clocks` once the disk
/// is short of it.
pub(crate) fn image_waits(
    feed: &Feed,
    seq: u64,
    epoch: u64,
    deadline: Instant,
    clocks: &impl Clocks,
) -> Option<Turn> {
    if feed.durable() >= seq {
        return None;
    }
    if clocks.moment() > deadline {
        return Some(Turn::End(Some("the primary's disk has not caught up")));
    }
    // Short of `seq`, so `seq` is above 0.
    #[allow(clippy::arithmetic_side_effects)]
    let after = seq - 1;
    Some(Turn::Wait(Wait::Disk { after, epoch }))
}

/// What a stream decides its turns by, once its hello (and an image) is
/// out: where it stands and what it did last. The decision of each turn
/// ([`Self::turn`]) does no I/O -- the writes, the waits and the status
/// list are its caller's ([`send`]) -- so a stream's turns can be taken
/// from a thread on a socket, one at a time by a simulation over a
/// network of its own, or counted by the perf gate with no socket
/// (`examples/gate.rs`'s `repl-send`), which is why it is public.
#[doc(hidden)]
pub struct Turns {
    /// The stream's key among the feed's senders.
    key: u64,
    /// The last write sent.
    cursor: u64,
    /// The feed's start the stream follows: another is the primary
    /// starting over.
    epoch: u64,
    /// The reader reads checked records ([`plain_unless`]).
    sums: bool,
    /// Records read from the file where the ring let go of the place
    /// ([`FileTail`]).
    tail: Option<FileTail>,
    /// Where the file was last looked in for a place the ring let go of:
    /// once a place, so a gap there ends the stream.
    looked: Option<u64>,
    /// When the replica was last told where this disk stands.
    told: Instant,
    /// What the last turn had its caller do, which the next looks at
    /// first.
    last: Did,
}

/// What a stream's last turn did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Did {
    /// Nothing to look back on: a keep-alive, an end of the file's records,
    /// or the stream's first turn.
    Nothing,
    /// Sent writes ([`Turns::wrote`]).
    Wrote,
    /// Waited for a write, having sent every one on disk.
    Waited,
}

impl Turns {
    /// A stream that has told its replica of change `cursor` on the feed's
    /// start `epoch` -- its hello, at `clocks`' moment -- reading `tail`
    /// from the file first where it is given.
    pub fn new(
        key: u64,
        cursor: u64,
        epoch: u64,
        sums: bool,
        tail: Option<FileTail>,
        clocks: &impl Clocks,
    ) -> Turns {
        Turns {
            key,
            cursor,
            epoch,
            sums,
            looked: tail.as_ref().map(|_| cursor),
            tail,
            told: clocks.moment(),
            last: Did::Nothing,
        }
    }

    /// The stream's next turn on `feed`, `ending()` the shutdown's end of
    /// it.
    pub fn turn(&mut self, feed: &Feed, clocks: &impl Clocks, ending: fn() -> bool) -> Turn {
        match std::mem::replace(&mut self.last, Did::Nothing) {
            // Behind, a stream says where the disk stands every `ALIVE`
            // too, after the writes it sends: said only once it had caught
            // up, a replica up to the feed's buffer behind -- its reads
            // slower than the writes, its socket full -- heard of no write
            // it had not been sent, and its `behind`, a node's
            // `fennec_copies_behind`, a promotion's answer and the router's
            // line read 0. A replica of every release reads a keep-alive
            // between any two messages. Asked once `feed.sent` let the
            // writes waiting on this one go ([`Self::wrote`]), and sent in
            // a flush of its own: in the `W`'s flush, a `--sync always`
            // write waited on the clock and, every `ALIVE`, on the
            // keep-alive's bytes too. A stream that has sent every write on
            // disk is not behind and says nothing.
            Did::Wrote
                if clocks.moment().saturating_duration_since(self.told) >= ALIVE
                    && feed.durable() > self.cursor =>
            {
                return Turn::Alive(alive(feed, clocks));
            }
            // Waited out an `ALIVE` with nothing to send: said so.
            Did::Waited if feed.durable() <= self.cursor => {
                return Turn::Alive(alive(feed, clocks));
            }
            _ => {}
        }
        loop {
            if ending() {
                return Turn::End(None);
            }
            let next = match self.tail.as_mut() {
                Some(t) if t.epoch == feed.epoch() => match t.next(feed.durable(), MESSAGE) {
                    Some((first, lasts, times, records)) => {
                        Next::Records(first, lasts[lasts.len() - 1], times, records)
                    }
                    // Its end, a gap or the disk: the ring from here.
                    None => {
                        self.tail = None;
                        feed.next(self.cursor, self.epoch, MESSAGE)
                    }
                },
                Some(_) => Next::Moved,
                None => feed.next(self.cursor, self.epoch, MESSAGE),
            };
            return match next {
                Next::Records(first, last, times, records) => {
                    match plain_unless(self.sums, records) {
                        Ok(records) => Turn::Writes {
                            first,
                            last,
                            times,
                            records,
                        },
                        Err(_) => Turn::End(Some("a record the feed holds does not read")),
                    }
                }
                Next::Nothing => {
                    feed.sent(self.key, self.cursor, true);
                    self.last = Did::Waited;
                    Turn::Wait(Wait::Write {
                        after: self.cursor,
                        epoch: self.epoch,
                    })
                }
                Next::Behind => {
                    // The ring let go of the place: the file may hold it
                    // still.
                    if self.looked != Some(self.cursor) {
                        self.looked = Some(self.cursor);
                        if let Some(t) = feed
                            .file_tail(self.cursor, true)
                            .filter(|t| t.epoch == self.epoch)
                        {
                            self.tail = Some(t);
                            continue;
                        }
                    }
                    Turn::End(Some(
                        "fell behind the primary's buffer: connect again for an image",
                    ))
                }
                Next::Moved => Turn::End(Some("the primary started over: connect again")),
                Next::Gone => Turn::End(Some("the database is closing")),
            };
        }
    }

    /// The writes up to `last` were sent: the writes waiting on this stream
    /// for them go ([`Feed::sent`]).
    pub fn wrote(&mut self, feed: &Feed, last: u64) {
        self.cursor = last;
        feed.sent(self.key, last, false);
        self.last = Did::Wrote;
    }

    /// A keep-alive was sent, at `clocks`' moment.
    pub fn told(&mut self, clocks: &impl Clocks) {
        self.told = clocks.moment();
    }
}

/// A keep-alive's body: the feed's last write, the last on disk -- what a
/// replica's `behind` is counted to -- and the time. The clock is read
/// first: the disk read after it holds every write it held then, so a copy
/// holding that write is current as of the stamp ([`Lag::alive`]). Read
/// the other way, a write landed between the two was on the disk by the
/// stamp and not in the message, and a copy without it was taken as
/// current as of that time.
fn alive(feed: &Feed, clocks: &impl Clocks) -> Vec<u8> {
    let said = clocks.at_ms();
    u64s(&[feed.seq(), feed.durable(), said])
}

/// Takes a finished stream off what durable writes wait for.
struct Stopped<'a>(&'a Feed, u64);
impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        self.0.stopped(self.1);
    }
}

/// Takes a finished stream off the status list.
struct Unlist<'a>(&'a Replication, u64);
impl Drop for Unlist<'_> {
    fn drop(&mut self) {
        lock(&self.0.streams).retain(|s| s.key != self.1);
    }
}

// ------------------------------------------------------ the receiving side

/// A primary to be fed from: its address, and the token it asks for.
#[derive(Clone)]
pub struct Upstream {
    url: String,
    pub addr: String,
    /// What the stream hangs off: nothing for a file, `/t/<tenant>` for one
    /// tenant of a node that replicates its tenants.
    pub(crate) base: String,
    /// Wiped as it is dropped: a tenant's follower is let go as the tenant
    /// moves, and its clones with it.
    pub token: crate::crypto::Secret,
    /// The stream is an archiver's or a backup's (`archive=1`): no
    /// promotion takes a write from it, so the primary's hooks do not wait
    /// for it ([`Feed::standby_sent`]).
    archiving: bool,
}

/// A message of the stream, decoded.
pub enum Message {
    /// Where the stream starts: `seq`, and the primary's disk at `durable`
    /// at `time_ms` by its clock. An [`Message::Image`] follows when
    /// `image` is set.
    Hello {
        image: bool,
        seq: u64,
        durable: u64,
        time_ms: u64,
        lineage: Vec<(u64, u64)>,
    },
    /// An image of this many bytes, which follow on the stream unread: the
    /// receiver takes them as they come ([`Receiver::take_image`]) before
    /// it reads another message. Read whole, an image was the database in
    /// the memory of whatever took it -- a replica, `fennec backup`, an
    /// archiver -- and one larger than that memory never followed.
    Image(u64),
    /// Writes numbered on from `first`, each with the time it was appended.
    Writes {
        first: u64,
        times: Vec<u64>,
        records: Vec<u8>,
    },
    /// The primary's disk at `durable` at `time_ms` by its clock.
    Alive {
        durable: u64,
        time_ms: u64,
    },
    End(String),
}

impl Upstream {
    /// `url` is the primary's address, `http://host:port` or
    /// `https://host:port`, and for one tenant of a node
    /// `http://host:port/t/<tenant>`. Over `https://` the stream is TLS,
    /// the primary's certificate held to the process's CAs
    /// ([`crate::dial::trust_ca`], `--tls-ca`) before the token is sent.
    pub fn new(url: &str, token: String) -> std::result::Result<Upstream, String> {
        let (addr, base) = crate::dial::split_url(url)
            .map_err(|e| format!("a primary is http://host:port or https://host:port: {e}"))?;
        Ok(Upstream {
            url: url.trim_end_matches('/').to_string(),
            addr,
            base,
            token: token.into(),
            archiving: false,
        })
    }

    /// This upstream, its stream marked an archiver's: the primary's hooks
    /// wait for no stream a promotion could not take a write from.
    pub fn archiving(mut self) -> Upstream {
        self.archiving = true;
        self
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Checks an address given as `--replica-of`: `http://host:port`, and
    /// nothing after it. A path is how a tenant's own stream is reached
    /// (`/t/<tenant>`), never what an operator names -- and one typed by
    /// mistake was followed, against a 404 forever, rather than refused at
    /// start.
    pub fn check_node(url: &str) -> std::result::Result<(), String> {
        if !Upstream::new(url, String::new())?.base.is_empty() {
            return Err(format!(
                "--replica-of names a node, http://host:port or https://host:port, not a path \
                 on one: `{url}`"
            ));
        }
        Ok(())
    }

    /// Opens the stream for a database `since` changes in on `history`;
    /// `image` asks for one whatever the positions say.
    pub fn open(&self, since: u64, history: u64, image: bool) -> io::Result<Receiver> {
        let s = Link::new(connect(&self.addr)?);
        self.request(s, since, history, image, false, None)
    }

    /// [`Upstream::open`] over `s`, a connection to the primary made
    /// already: the request, and the answer's head. Where `stop` is given,
    /// every read of the socket looks at it first ([`Watched`]).
    fn request(
        &self,
        mut s: Link,
        since: u64,
        history: u64,
        image: bool,
        reading: bool,
        stop: Option<Arc<AtomicBool>>,
    ) -> io::Result<Receiver> {
        s.tcp().set_read_timeout(Some(SILENCE))?;
        s.tcp().set_write_timeout(Some(SILENCE))?;
        // An archiver's stream and a read replica's say what they are: no
        // promotion takes a write from either, so no hook's answer waits
        // for them ([`Feed::standby_sent`]).
        let request = format!(
            "GET {}/_replication?since={since}&history={history:016x}&sums=1{}{}{} HTTP/1.1\r\n\
             Host: {}\r\nAuthorization: Bearer {}\r\n\r\n",
            self.base,
            if image { "&image=1" } else { "" },
            if self.archiving { "&archive=1" } else { "" },
            if reading { "&reader=1" } else { "" },
            crate::dial::authority(&self.addr),
            self.token.as_str()
        );
        s.write_all(request.as_bytes())?;
        s.flush()?;
        let conn = s.socket();
        let r = BufReader::with_capacity(MESSAGE + 64, Watched { s, stop });
        let r = past_head(r, "the primary")?;
        Ok(Receiver { r, conn })
    }
}

/// What follows `who`'s answer's head on `r`: the stream, where it is the
/// stream's 200, and the refusal in its own words otherwise, 64 KiB of them
/// read at most, shown as a peer's words are ([`peer_words`]). Out of the
/// chunks a proxy put it into: no primary names any, and one that speaks
/// HTTP/1.1 between the two -- a platform's front, a service mesh, Caddy --
/// puts a body of no length into them, so behind it a replica and an
/// archive never came up, and `fennec backup https://..` was refused, the
/// first chunk's size read as a message of a kind none is sent of.
#[deny(clippy::arithmetic_side_effects)]
pub fn past_head<R: BufRead>(mut r: R, who: &'static str) -> io::Result<Body<R>> {
    let head = read_head(&mut r)?;
    let mut r = Body::of(r, head.chunked, who);
    if head.status == 200 {
        return Ok(r);
    }
    let most = match (head.length, head.chunked) {
        (_, true) => 64 << 10,
        (Some(n), false) => n.min(64 << 10),
        (None, false) => 0,
    };
    let mut body = Vec::new();
    while body.len() < most {
        let got = match r.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            got => got?,
        };
        if got.is_empty() {
            if !head.chunked {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            break;
        }
        // Less than `most`, the loop's.
        #[allow(clippy::arithmetic_side_effects)]
        let n = got.len().min(most - body.len());
        body.extend_from_slice(&got[..n]);
        r.consume(n);
    }
    Err(io::Error::other(format!(
        "{who} answered {}: {}",
        head.status,
        peer_words(&body)
    )))
}

/// The most of a peer's words a log line or `/_replication/status`'s
/// `error` shows ([`peer_words`]): a refusal's sentence whole, a JSON
/// error's with its braces.
pub(crate) const SHOWN: usize = 200;

/// A peer's bytes as a log line and `/_replication/status`'s `error` show
/// them: the first [`SHOWN`] characters, escaped as Rust writes a string --
/// a newline `\n`, an escape character `\u{1b}`, a quote `\"` -- inside
/// quotes, and how many bytes there were where that is not all of them.
/// An `E` message's text (up to [`SHORT`], any bytes) and a refusal's body
/// (64 KiB) went in as they came: whoever answers at a primary's address,
/// or stands on a plain-HTTP hop before it, wrote lines of its own into
/// the log -- a newline and the next line's prefix, a terminal's escapes --
/// and a mebibyte into it and into the status at every reconnect. The one
/// way every reader of a peer's stream shows its words: a replica's, an
/// archiver's, a backup's and a node archiver's -- and a router its nodes'
/// answers, in a log line and the errors it answers with
/// ([`peer_words_within`]).
pub fn peer_words(bytes: &[u8]) -> String {
    peer_words_within(bytes, SHOWN)
}

/// [`peer_words`], showing the first `most` characters: a router shows a
/// node's refusal whole, whose sentence runs past [`SHOWN`] to what an
/// operator does about it -- cut at 200, a failover's refusal of a copy of
/// another lineage lost its last 113 bytes and the `force` it names.
#[deny(clippy::arithmetic_side_effects)]
pub fn peer_words_within(bytes: &[u8], most: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars();
    let shown: String = chars.by_ref().take(most).collect();
    let mut out = format!("{shown:?}");
    if chars.next().is_some() {
        out.push_str(&format!(
            " (the first {most} characters of {} bytes)",
            bytes.len()
        ));
    }
    out
}

/// The primary's connection, a follower's read only while it is not
/// halted: on Windows a halt's cut ends a read already waiting but not one
/// begun after it, and a primary sending a byte at a time -- each in
/// `SILENCE` -- kept that read, and the halt, going for as long as it
/// liked. Looked at before each read of the socket: an atomic's load
/// beside a system call.
struct Watched {
    s: Link,
    stop: Option<Arc<AtomicBool>>,
}

impl Read for Watched {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst)) {
            return Err(io::Error::other("halted"));
        }
        self.s.read(out)
    }
}

/// The primary's connection as a stream holds it: its socket one handle,
/// shared with whoever cuts the stream ([`Link::socket`]), never a `dup`.
/// On Windows a `try_clone` is `WSADuplicateSocketW`, a `SOCKET` of its own
/// whose Winsock state is its own -- a timeout set through one bounds none
/// of the session's reads (`fennec_tls::TlsStream`) -- and a halt's cut
/// through the duplicate a session took as it dialed once reached nothing
/// the primary's side saw: the halt had set its flag and shut the
/// duplicate, and 20 s later the relay before the primary had seen no end
/// (`windows (http)` run 47526926985,
/// `a_halt_ends_a_follower_held_between_two_reads`). Cut through the
/// session's own handle, the shutdown is the one its reads and writes go
/// through, as a `dup`'s is on Unix, where it shares the socket whole.
enum Link {
    /// A plain connection, its socket in an `Arc` read through `&TcpStream`.
    Plain(Arc<TcpStream>),
    /// A TLS session, whose socket is shared already
    /// ([`fennec_tls::TlsStream::socket`]).
    #[cfg(feature = "tls")]
    Tls(Box<fennec_tls::TlsStream>),
}

impl Link {
    fn new(s: crate::dial::Stream) -> Link {
        match s {
            crate::dial::Stream::Plain(s) => Link::Plain(Arc::new(s)),
            #[cfg(feature = "tls")]
            crate::dial::Stream::Tls(t) => Link::Tls(t),
            #[cfg(not(feature = "tls"))]
            crate::dial::Stream::Tls(t) => match t {},
        }
    }

    /// The socket, for its options: the one the stream reads and writes.
    fn tcp(&self) -> &TcpStream {
        match self {
            Link::Plain(s) => s,
            #[cfg(feature = "tls")]
            Link::Tls(t) => t.get_ref(),
        }
    }

    /// The socket as a handle to keep beside the stream, for a cut from
    /// another thread: the stream's own, closed once the stream and every
    /// such handle are gone.
    fn socket(&self) -> Arc<TcpStream> {
        match self {
            Link::Plain(s) => Arc::clone(s),
            #[cfg(feature = "tls")]
            Link::Tls(t) => t.socket(),
        }
    }
}

impl Read for Link {
    #[inline]
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Link::Plain(s) => (&**s).read(out),
            #[cfg(feature = "tls")]
            Link::Tls(t) => t.read(out),
        }
    }
}

impl Write for Link {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Link::Plain(s) => (&**s).write(buf),
            #[cfg(feature = "tls")]
            Link::Tls(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Link::Plain(_) => Ok(()),
            #[cfg(feature = "tls")]
            Link::Tls(t) => t.flush(),
        }
    }
}

/// An open stream, and its socket, which a halt shuts down.
pub struct Receiver {
    r: Body<BufReader<Watched>>,
    conn: Arc<TcpStream>,
}

impl Receiver {
    /// The stream [`serve_self`] serves, read off `s`, the server's other end
    /// of the pair: its head read as a primary's, a refusal in its words, and
    /// every read bounded by [`SILENCE`] as a primary's stream is.
    pub fn of_own(s: TcpStream) -> io::Result<Receiver> {
        let s = Link::Plain(Arc::new(s));
        s.tcp().set_read_timeout(Some(SILENCE))?;
        s.tcp().set_write_timeout(Some(SILENCE))?;
        let conn = s.socket();
        let r = BufReader::with_capacity(MESSAGE + 64, Watched { s, stop: None });
        let r = past_head(r, "the server's own stream")?;
        Ok(Receiver { r, conn })
    }

    /// A handle to cut the stream from another thread: a read waiting on
    /// it returns -- through a TLS session too, which reads the socket's
    /// end as the stream's. The stream's own socket, never a `dup`
    /// ([`Link`]).
    pub fn handle(&self) -> Arc<TcpStream> {
        Arc::clone(&self.conn)
    }

    #[deny(clippy::arithmetic_side_effects)]
    pub fn receive(&mut self) -> io::Result<Message> {
        let (tag, len) = kind_head(&mut self.r, primary_sends)?;
        if tag == b'I' {
            return Ok(Message::Image(len));
        }
        decode(tag, kind_body(&mut self.r, tag, len)?)
    }

    /// The image a [`Message::Image`] announced, its `len` bytes copied
    /// into `out` as they come, every record held to its sum as it streams
    /// past ([`take_image`]).
    pub fn take_image(&mut self, len: u64, out: &mut dyn Write) -> io::Result<()> {
        take_image(&mut self.r, len, out)
    }
}

/// An image's `len` bytes off `r`, each written into `out` as it comes, and
/// every record held to its sum as it streams past
/// (`fennec_core::engine::check_reader`, `fennec verify`'s check, a stretch
/// held at a time): what a replica, `fennec backup` and an archiver take an
/// image with, and a node a move's (`Tenants::import_from`). Read into
/// memory whole and checked after (`check_records`), an image was the
/// database in the taker's memory, twice and more for a replica, which
/// loaded it into a database of its own there too: one larger than that
/// memory never followed, never backed up, never moved. A stream that ends
/// before `len` is cut short (`UnexpectedEof`), the reader's other errors
/// -- a halt, a timeout -- and `out`'s as they came, damage refused in
/// words; what went into `out` before a refusal is no image.
pub(crate) fn take_image(r: &mut dyn Read, len: u64, out: &mut dyn Write) -> io::Result<()> {
    taken_of(r, len, out).0
}

/// [`take_image`], and how many of the image's bytes it left on the
/// stream unread: a node's archiver passes them over before the next
/// message where a tenant's image is refused part way (`node_archive`).
/// Over a `dyn Read`, one type of its own whatever the stream: as a `dyn
/// Read` for the check, each type copying from was a reader's every
/// method made again, some 2.5 KB of fennec-server's code a type.
#[deny(clippy::arithmetic_side_effects)]
pub fn taken_of(r: &mut dyn Read, len: u64, out: &mut dyn Write) -> (io::Result<()>, u64) {
    /// The stream, the image's `left` bytes of it alone, copied into
    /// `out` as they are read; `ended` where it ran out before them.
    struct Copied<'a> {
        r: &'a mut dyn Read,
        left: u64,
        out: &'a mut dyn Write,
        ended: bool,
    }
    impl Read for Copied<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let most = usize::try_from(self.left).map_or(buf.len(), |l| l.min(buf.len()));
            if most == 0 {
                return Ok(0);
            }
            let n = self.r.read(&mut buf[..most])?;
            if n == 0 {
                self.ended = true;
                return Ok(0);
            }
            // A read fills `most` bytes at the most, which is at most `left`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.left -= n as u64;
            }
            self.out.write_all(&buf[..n])?;
            Ok(n)
        }
    }
    let began = Instant::now();
    let mut copied = Copied {
        r,
        left: len,
        out,
        ended: false,
    };
    let checked = fennec_core::engine::check_reader(&mut copied);
    let left = copied.left;
    if copied.ended {
        // Taken slower than a sender holds an image to, the cut is said to
        // be its end ([`Pace`]), which the sender's log says too. `left`
        // only went down from `len`.
        #[allow(clippy::arithmetic_side_effects)]
        let (got, took) = (len - left, began.elapsed());
        let mut words = format!("an image cut short of its {len} bytes");
        if !Pace::kept(got, took) {
            words = format!("{words}, {got} taken in {} s: {}", took.as_secs(), slower());
        }
        return (
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, words)),
            left,
        );
    }
    let r = match checked {
        Ok(_) => Ok(()),
        Err(fennec_core::error::Error::Io(e)) => Err(io::Error::other(e)),
        Err(e) => Err(io::Error::other(format!(
            "the image of {len} bytes does not hold: {e}"
        ))),
    };
    (r, left)
}

/// An image's `len` bytes off `r`, read and let go of: a stream read for
/// its messages alone ([`read_answer`] with no copy).
#[deny(clippy::arithmetic_side_effects)]
pub fn passed_over(r: &mut impl Read, len: u64) -> io::Result<()> {
    if io::copy(&mut r.take(len), &mut io::sink())? < len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("a `I` message cut short of its {len} bytes"),
        ));
    }
    Ok(())
}

/// An image arrived: written into the file beside the copy's own, its
/// follow record after it, synced; or, for a copy whose sink has no file,
/// in memory.
enum Arrived {
    Side(fennec_core::fs::SideFile),
    Whole(Vec<u8>),
}

/// An image a hello promised at change `seq` on `lineage`, its `len` bytes
/// off `r`, taken for a copy whose image side is `side`
/// (`Database::image_side`): written into a file there as it comes and
/// checked as it streams ([`take_image`]), then the record saying the copy
/// follows `lineage` appended and the file synced -- the image the copy's
/// file becomes, whole, before anything of the copy changes. Its heap a
/// constant: the stream's buffer and the check's. Refused, the file goes
/// as it drops. A copy whose sink has no file takes it in memory, grown as
/// it comes: the fuzzer's, and a test's -- a server's copy is a file's, a
/// tenant's too.
#[deny(clippy::arithmetic_side_effects)]
fn arrived(
    r: &mut dyn Read,
    len: u64,
    lineage: &[(u64, u64)],
    side: Option<std::path::PathBuf>,
) -> io::Result<Arrived> {
    let follows = History {
        lineage: lineage.to_vec(),
        following: true,
    }
    .record();
    match side {
        Some(path) => {
            let mut side = fennec_core::fs::SideFile::create(&path).map_err(io::Error::other)?;
            take_image(r, len, &mut side)?;
            side.write_all(&follows)?;
            side.sync().map_err(io::Error::other)?;
            Ok(Arrived::Side(side))
        }
        None => {
            let mut bytes = Vec::new();
            take_image(r, len, &mut bytes)?;
            bytes.extend_from_slice(&follows);
            Ok(Arrived::Whole(bytes))
        }
    }
}

/// A primary's message, from its kind and its body: a replica's, an
/// archiver's and a backup's reading alike.
#[deny(clippy::arithmetic_side_effects)]
fn decode(tag: u8, body: Vec<u8>) -> io::Result<Message> {
    let bad = || io::Error::other("the primary sent a message it should not");
    Ok(match tag {
        b'H' => {
            if body.len() < 26 || body[0] != VERSION {
                return Err(io::Error::other("the primary speaks another protocol"));
            }
            Message::Hello {
                image: body[1] == 1,
                seq: u64_at(&body, 2),
                durable: u64_at(&body, 10),
                time_ms: u64_at(&body, 18),
                lineage: History::decode(&body[26..])
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .lineage,
            }
        }
        b'W' => {
            let n = body.get(8..16).ok_or_else(bad)?;
            let n = u64::from_le_bytes(n.try_into().unwrap());
            // Its times before its records, held to the bytes the message
            // holds: `16 + 8 * n` wrapped in a release build for a count of
            // 2^61, and the times were collected 2^61 of them -- a panic of
            // the follower's thread, and of `fennec archive`, which aborts
            // on one, the process.
            let records = usize::try_from(n)
                .ok()
                .and_then(|n| n.checked_mul(8))
                .and_then(|b| b.checked_add(16))
                .filter(|&at| at <= body.len())
                .ok_or_else(|| {
                    io::Error::other(format!(
                        "the primary's message counts {n} writes, more than its {} bytes hold",
                        body.len()
                    ))
                })?;
            Message::Writes {
                first: u64_at(&body, 0),
                times: (16..records)
                    .step_by(8)
                    .map(|at| u64_at(&body, at))
                    .collect(),
                records: body[records..].to_vec(),
            }
        }
        b'K' if body.len() >= 24 => Message::Alive {
            durable: u64_at(&body, 8),
            time_ms: u64_at(&body, 16),
        },
        // Its words go into a log line and the status's `error`: cut and
        // escaped, never as they came.
        b'E' => Message::End(peer_words(&body)),
        _ => return Err(bad()),
    })
}

/// A primary's answer read off `r` as a replica reads it -- [`past_head`],
/// then each message held to its kind's bound ([`kind_head`]) and
/// decoded as [`Receiver::receive`] decodes it -- until one is refused or
/// the bytes end: how many messages it read, and what ended it. Given a
/// `copy`, an image its hello promised is taken as a follower takes one:
/// checked and loaded ([`loaded`]), then adopted by the copy -- its file
/// rewritten, its stores pointed at it (`Database::repoint`), its
/// statements bound again (`rebind`) -- and the copy made to follow the
/// hello's lineage. The fuzzer's `stream` target (`crates/fennec-fuzz`),
/// which hands it what a stand-in at a primary's address could send, and a
/// copy mapped as a server's is.
#[doc(hidden)]
#[deny(clippy::arithmetic_side_effects)]
pub fn read_answer(r: &mut impl BufRead, copy: Option<&mut Database>) -> (usize, io::Error) {
    let mut n = 0;
    match read_each(r, &mut n, copy) {
        Err(e) => (n, e),
        Ok(never) => match never {},
    }
}

#[deny(clippy::arithmetic_side_effects)]
fn read_each(
    r: &mut impl BufRead,
    n: &mut usize,
    mut copy: Option<&mut Database>,
) -> io::Result<std::convert::Infallible> {
    let r = &mut past_head(r, "the primary")?;
    let mut promised: Option<(u64, Vec<(u64, u64)>)> = None;
    loop {
        let (tag, len) = kind_head(r, primary_sends)?;
        if tag == b'I' {
            let Some(copy) = copy.as_deref_mut() else {
                passed_over(r, len)?;
                // One a message read, its 9-byte head at least: 2^64 of
                // them are more bytes than a stream carries.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    *n += 1;
                }
                continue;
            };
            let Some((seq, lineage)) = promised.take() else {
                return Err(io::Error::other(
                    "the primary sent an image it did not promise",
                ));
            };
            let image = arrived(r, len, &lineage, copy.image_side())?;
            // One a message read, as above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *n += 1;
            }
            let fresh = loaded(image, copy.is_mapped(), seq)?;
            fresh.adopt_by(copy).map_err(io::Error::other)?;
            copy.follow(lineage).map_err(io::Error::other)?;
            continue;
        }
        let message = decode(tag, kind_body(r, tag, len)?)?;
        // One a message read, as above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *n += 1;
        }
        if copy.is_none() {
            continue;
        }
        if let Message::Hello {
            image: true,
            seq,
            lineage,
            ..
        } = message
        {
            promised = Some((seq, lineage));
        }
    }
}

/// A replica's side: connects to the primary, applies what it is sent, and
/// connects again when the stream ends -- until it is promoted.
/// What a follower tells of each hello.
pub enum Said {
    /// Taken: the replica holds a prefix of the primary's history.
    Taken,
    /// Refused as another tenant's: the primary is not of `expected`, the
    /// lineage this copy was told it follows.
    Refused { expected: u32 },
}

type Hello = Box<dyn Fn(Said) + Send + Sync>;

/// [`Follower::cut`]'s codes beside the OS's own, which are positive.
const NOT_CUT: i32 = i32::MIN;
const CUT_OK: i32 = 0;
const NO_SOCKET: i32 = -1;
const NO_CODE: i32 = -2;

pub struct Follower {
    upstream: Upstream,
    db: Arc<RwLock<Database>>,
    /// This server's own feed, when it has replicas of its own.
    feed: Option<Arc<Feed>>,
    /// Push each write applied to disk before the next: `--sync always`,
    /// whose fsyncs happen on the write path the replica's writes bypass.
    sync_each: bool,
    state: Mutex<State>,
    /// Set by a halt; the session's reads look at it ([`Watched`]).
    stop: Arc<AtomicBool>,
    /// The session's socket, which a halt shuts down: the session's own
    /// handle, never a `dup` ([`Link`]).
    conn: Mutex<Option<Arc<TcpStream>>>,
    /// What the last halt's cut came to ([`Follower::cut`]): `CUT_OK`,
    /// `NO_SOCKET`, the OS's code for the error its shutdown answered,
    /// `NO_CODE` for one without, or `NOT_CUT` before a halt. A code, worded
    /// only when asked, is 192 bytes of `fennec-server`'s text (macOS,
    /// arm64); words made at the halt were 704, the `io::Result` kept behind
    /// a mutex 576, for what a test reads.
    cut: AtomicI32,
    /// Whether the thread has ended, set however it ends ([`Ends`]): what
    /// a halt waits on.
    ended: (Mutex<bool>, Condvar),
    /// Told each time the primary has said hello and the replica holds a
    /// prefix of its history -- its image adopted, or its place in that
    /// history found: a tenant's read replica answers marked reads from
    /// then on ([`crate::tenants::Tenant::ready`]) -- and where the primary
    /// is of another lineage than the one this copy was told it follows,
    /// and refused ([`Said`]).
    hello: Mutex<Option<Hello>>,
    /// The lineage the primary must be of ([`Follower::expect_lineage`]):
    /// another's is a tenant made again under the name, whose image this
    /// copy never takes.
    expect: Mutex<Option<u32>>,
    /// Set once a primary of another lineage was refused: the follower
    /// stops, the copy holding what it held, answering no marked read.
    refused: AtomicBool,
    /// A read replica's copy ([`Follower::read_replica`]): its stream says
    /// so, and no hook's answer waits for it, since no failover promotes
    /// one.
    reading: AtomicBool,
    /// A comparison with the primary at one change ([`Follower::stand_at`]).
    standing: standing::Standing,
    /// The look past a socket's reads ([`Follower::halted`]) at which a
    /// test has the halt come: a halt set at that moment, which no event a
    /// test can wait on otherwise marks.
    #[cfg(test)]
    halt_at: Mutex<Option<&'static str>>,
    /// A test's hold on the session's reads ([`Follower::read_held`]):
    /// held, the next read waits until let go; paced, each waits that long
    /// first -- a copy reading slower than its primary writes, the writes
    /// between them waiting in the sockets.
    #[cfg(test)]
    reads: Mutex<(bool, Option<Duration>)>,
    /// A test's slow load: how long the session waits once an image has
    /// arrived, its primary writing on meanwhile.
    #[cfg(test)]
    image_held: Mutex<Duration>,
}

#[derive(Clone, Default)]
struct State {
    connected: bool,
    /// The last write on the primary's disk, as it last said.
    primary_durable: u64,
    contact: Option<Instant>,
    /// How far the copy trails its primary in time.
    lag: Lag,
    images: u64,
    reconnects: u64,
    error: Option<String>,
}

/// How long a copy hears nothing, a keep-alive's [`ALIVE`] and a second to
/// spare, before its lag counts the quiet: a stream with nothing to send
/// says so every `ALIVE`, so a copy that heard nothing for longer is cut
/// off, its primary stalled or its own reads held, and what its primary
/// wrote meanwhile it cannot tell.
const OVERDUE: Duration = Duration::from_secs(3);

/// How long a copy waits on its stream, every message before read, for a
/// keep-alive to be one it can set the clocks side by side with: the
/// stream says one only once `ALIVE` has passed with nothing sent, so one
/// that came in less, or was there already, may have waited in the sockets
/// behind writes the copy was still reading, and its stamp is as late as
/// they were.
const UNQUEUED: Duration = Duration::from_millis(ALIVE.as_millis() as u64 / 2);

/// How long a [`Lag`]'s skew is learned over before an older one is let
/// go: a clock stepped, or drifting, on either side moves it within two of
/// these of a stream that has nothing to send. Five keep-alives a span at
/// the least, the quickest of five to ten is taken; and a span older than
/// two, or the floor of the connection before, is let go only once two
/// samples after it are held, a hello one of them. So a message held up on
/// its way -- a retransmit, a thread not run, a keep-alive the copy waited
/// for behind writes it had just read -- is never the floor alone, but on
/// a follower's first connection -- each start of a copy, each open of a
/// following tenant -- until its first keep-alive, which a primary written
/// more often than every `ALIVE` never sends: its hello is all there is.
/// Two such messages each held up hide the lesser of their delays.
const SKEW_SPAN_MS: u64 = 10 * 1000;

/// How far a copy trails its primary in time, from the stamps its stream
/// carries: each write's time, a hello's and a keep-alive's, the primary's
/// clock as each was appended or said
/// (docs/design/replication.md#a-copys-lag). `behind` counts writes from
/// what the stream last said of the disk, which comes after the writes
/// before it: writes waiting in the sockets between the two -- a primary's
/// send buffer and a copy's receive buffer, mebibytes each on Linux -- are
/// sent as the primary sees it and unheard of as the copy does, and both
/// read 0. P6's soak had a copy 4.4 to 6.3 s behind for 20 s, its `behind`
/// 0 throughout and its primary's `sent` its `durable`. Read late, those
/// writes are old by their own stamps: the copy reads its lag off each.
///
/// The two clocks are set side by side only by messages that waited behind
/// no write: a hello, read as it comes, before any image, and a keep-alive
/// the copy holding its primary's last write waited [`UNQUEUED`] for. A
/// write's stamp never is: a backlog that lasts would be taken for the
/// clocks' difference and read 0 -- a 5 s lag did from its 20th minute,
/// and an image's 30 s load, its hello's clock read after it, read 0 too.
/// Nor is one such message alone, where another is to be had
/// ([`SKEW_SPAN_MS`]).
#[derive(Clone, Copy, Default)]
struct Lag {
    /// The primary's time, ms, as of which the copy holds every write its
    /// disk held: the newest write applied, or a hello or keep-alive that
    /// found it holding the disk's last.
    current: u64,
    /// `current` is a hello's stamp, where the copy held less than its
    /// primary's disk and could not tell since when -- a first connection
    /// after a restart, an image of a disk that had gone on -- a later
    /// time than the true one: the first write read, older, replaces it.
    guessed: bool,
    /// The last write on the primary's disk, and the time, as the last
    /// hello or keep-alive that found the copy short of it said them: once
    /// the copy holds that write it is current as of that time, though
    /// the newest write it read is older -- a copy restarted behind by
    /// writes an hour old, its primary idle since, read their hour until
    /// the next keep-alive.
    owed: Option<(u64, u64)>,
    /// The lag, ms, as the last message read left it.
    read: u64,
    /// The least of (this clock as a message that waited behind none was
    /// read, less the primary's stamp on it), ms, over this span and the
    /// one before: the clocks' difference and the quickest way across,
    /// which every age is counted past. Learned anew on each connection,
    /// whose primary and way across are its own, the one before's kept in
    /// `before` until two samples confirm it. Wide, so no stamp a primary
    /// sends overflows it.
    floor: Option<i128>,
    before: Option<i128>,
    /// `before` is older than the span before `floor`'s, or another
    /// connection's: kept only until two samples after it are held --
    /// `floor`'s span's two, or its one and the next connection's hello,
    /// which keeps `floor` as `before` in its place.
    /// Let go at once, a busy spell past two spans left the first
    /// keep-alive after it the floor alone, and one the copy waited for
    /// behind writes it had just read -- its thread stalled, its segment
    /// sent again -- took their backlog for the clocks' difference: an
    /// hour of writes read 4 s late read 0.
    stale: bool,
    /// How many samples `floor`'s span holds, two at the most.
    samples: u8,
    /// When `floor`'s span began, by this clock.
    span: u64,
}

// Every stamp here is the primary's word, read off its stream.
#[deny(clippy::arithmetic_side_effects)]
impl Lag {
    /// A new connection's hello, read at `heard` by this clock before any
    /// image, stamped `stamp` by the primary's, and taken in at `now`, an
    /// image loaded between, its primary's disk at `durable` and the copy
    /// holding `held`: the clocks set side by side by it, beside the
    /// connection before's until a keep-alive or the next hello confirms
    /// it -- one 800 ms late on its way, its stream busy for an hour
    /// behind, read 3 s as 2.2. The copy is current as of the hello where
    /// it holds the disk's last write; an image's, where it does not, or
    /// one that never knew when it held what it holds, is guessed to be, a
    /// first write's time, a message later, telling.
    fn connected(
        &mut self,
        heard: u64,
        stamp: u64,
        now: u64,
        durable: u64,
        held: u64,
        image: bool,
    ) {
        // A floor not yet confirmed -- `stale`, one sample since the floor
        // before it -- has its second in this hello: the floor before goes,
        // and the connection before's one sample stays beside this one.
        // Kept by a `least` with the older, it stayed for good where no
        // keep-alive came -- a primary never `ALIVE` without a write sends
        // none -- and a floor from before its clock stepped back 10 s read
        // a current copy 10 s behind at every reconnect, an hour on.
        self.before = match self.stale {
            true => self.floor,
            false => least(self.floor, self.before),
        };
        self.stale = self.before.is_some();
        // Two `u64`s apart: an `i128` holds it.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.floor = Some(heard as i128 - stamp as i128);
        }
        self.samples = 1;
        self.span = heard;
        self.owed = None;
        if durable <= held {
            (self.current, self.guessed) = (stamp, false);
        } else {
            // A hello before the latest stamp taken: the primary's clock
            // went back since. Kept, that stamp was the copy's `current`
            // through the `max`es after it until the clock passed it again
            // -- a step back of 88 minutes read a copy 9 s behind as 0, at
            // every reconnect behind, for as long (fennec-sim's R-step-3).
            if image || self.current == 0 || stamp < self.current {
                (self.current, self.guessed) = (stamp, true);
            }
            self.owed = Some((durable, stamp));
        }
        self.read = self.age(now);
    }

    /// Writes read at `at`, the newest of them appended at `newest`, the
    /// copy holding `held` after them: it holds every write its primary's
    /// disk did then, and as of a hello or keep-alive whose last write it
    /// now holds.
    fn wrote(&mut self, at: u64, newest: u64, held: u64) {
        self.current = match self.guessed {
            true => newest,
            false => self.current.max(newest),
        };
        self.guessed = false;
        if let Some((_, stamp)) = self.owed.filter(|&(durable, _)| held >= durable) {
            self.current = self.current.max(stamp);
            self.owed = None;
        }
        self.read = self.age(at);
    }

    /// A keep-alive read at `at`, stamped `stamp`, its primary's disk at
    /// `durable` and the copy holding `held`: current as of it where the
    /// copy holds the disk's last write, and the clocks set side by side
    /// by it too where the copy, every message before read, waited for it
    /// ([`UNQUEUED`]). One finding the copy short says nothing of the
    /// writes before it: sent as the stream fell behind its disk -- a flush
    /// blocked for seconds, which the copy waited out -- it would hide them.
    fn alive(&mut self, at: u64, stamp: u64, durable: u64, held: u64, waited: Duration) {
        if durable <= held {
            if waited >= UNQUEUED {
                self.side_by_side(at, stamp);
            }
            // Every stamp taken before it is at or before it -- a write's
            // read as it was appended, before the keep-alive read its clock
            // and then its disk -- but where the primary's clock went back:
            // then a `max` held the stamp before the step as `current` for
            // as long as the step, and the step is followed here.
            self.current = stamp;
            self.guessed = false;
            self.owed = None;
        } else {
            // Short of the disk after the clock went back, as a hello is.
            if stamp < self.current {
                (self.current, self.guessed) = (stamp, true);
            }
            self.owed = Some((durable, stamp));
        }
        self.read = self.age(at);
    }

    /// A message that waited behind none, read at `at` and stamped `stamp`:
    /// the least kept over two spans, a span older than that let go once
    /// two samples after it are held -- a stream busy since has sent none,
    /// and a clock stepped meanwhile is followed at the second.
    fn side_by_side(&mut self, at: u64, stamp: u64) {
        // Two `u64`s apart: an `i128` holds it.
        #[allow(clippy::arithmetic_side_effects)]
        let across = at as i128 - stamp as i128;
        let since = at.abs_diff(self.span);
        if self.floor.is_none() || since >= SKEW_SPAN_MS {
            (self.before, self.stale) = match since < 2 * SKEW_SPAN_MS {
                true => (self.floor, false),
                false => (least(self.floor, self.before), true),
            };
            (self.floor, self.samples, self.span) = (None, 0, at);
        }
        self.floor = least(self.floor, Some(across));
        // At most 2: no place sets it higher.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.samples = (self.samples + 1).min(2);
        }
        if self.stale && self.samples == 2 {
            (self.before, self.stale) = (None, false);
        }
    }

    /// How old what the copy holds is at `at`, by the primary's clock: its
    /// time then, this clock less the floor, past `current`.
    fn age(&self, at: u64) -> u64 {
        let Some(floor) = least(self.floor, self.before) else {
            return 0;
        };
        // `floor` is two `u64`s apart, and the sum three `u64`s at the most
        // apart: an `i128` holds it.
        #[allow(clippy::arithmetic_side_effects)]
        let age = (at as i128 - floor - self.current as i128).clamp(0, u64::MAX as i128) as u64;
        age
    }

    /// The lag at `at`, `quiet` since the stream was last heard: as the
    /// last message read left it, or, past [`OVERDUE`], the age of what
    /// the copy holds now.
    fn at(&self, at: u64, quiet: Option<Duration>) -> u64 {
        match quiet {
            Some(q) if q > OVERDUE => self.read.max(self.age(at)),
            _ => self.read,
        }
    }
}

/// The lesser of two floors, either of which may be missing.
fn least(a: Option<i128>, b: Option<i128>) -> Option<i128> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Follower {
    pub fn new(
        url: &str,
        token: String,
        db: Arc<RwLock<Database>>,
        feed: Option<Arc<Feed>>,
        sync_each: bool,
    ) -> std::result::Result<Arc<Follower>, String> {
        Ok(Arc::new(Follower {
            upstream: Upstream::new(url, token)?,
            db,
            feed,
            sync_each,
            state: Mutex::new(State::default()),
            stop: Arc::new(AtomicBool::new(false)),
            conn: Mutex::new(None),
            cut: AtomicI32::new(NOT_CUT),
            // Nothing to wait for until `run` starts.
            ended: (Mutex::new(true), Condvar::new()),
            hello: Mutex::new(None),
            expect: Mutex::new(None),
            refused: AtomicBool::new(false),
            reading: AtomicBool::new(false),
            standing: standing::Standing::default(),
            #[cfg(test)]
            halt_at: Mutex::new(None),
            #[cfg(test)]
            reads: Mutex::new((false, None)),
            #[cfg(test)]
            image_held: Mutex::new(Duration::ZERO),
        }))
    }

    /// Whether a halt came, looked at past the socket's reads too ([`Watched`]
    /// looks before each of them): as an image has arrived, and once it is
    /// loaded, before the copy is changed. A halt during an image's check and
    /// load -- seconds to minutes for gigabytes -- waited for them and the
    /// adoption after them; a promotion, a release under the tenant's slot,
    /// every `get` of the tenant behind it and the node's shutdown waited
    /// with it. Walked away from, the copy holds what it held, and follows on
    /// from there once started again. The check runs as the image streams,
    /// a halt met at its next read ([`Watched`]); one that comes during the
    /// load still waits for it -- nothing looks inside `load` -- and is met
    /// at the second look, before the adoption.
    fn halted(&self, _at: &'static str) -> bool {
        #[cfg(test)]
        self.halt_here(_at);
        self.stop.load(Ordering::SeqCst)
    }

    /// A test's halt, come at `at` (`halt_at`): the flag alone, the socket
    /// not cut -- as a halt's cut is to a read begun after it on Windows.
    #[cfg(test)]
    fn halt_here(&self, at: &'static str) {
        if *lock(&self.halt_at) == Some(at) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Holds the session before its next read as a test asks
    /// ([`Follower::reads`]), a halt letting it go.
    #[cfg(test)]
    fn read_held(&self) {
        loop {
            let (held, pace) = *lock(&self.reads);
            if !held || self.stop.load(Ordering::SeqCst) {
                if let Some(pace) = pace {
                    std::thread::sleep(pace);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Marks this copy a read replica's, or not, from its next stream on:
    /// a primary waits for no read replica to hold a hook's event before
    /// its 2xx ([`Feed::standby_sent`]), a failover never promoting one.
    pub fn read_replica(&self, on: bool) {
        self.reading.store(on, Ordering::Relaxed);
    }

    /// Whether this is a read replica's copy, which no failover promotes.
    pub fn is_read_replica(&self) -> bool {
        self.reading.load(Ordering::Relaxed)
    }

    /// Has `f` called each time the primary says hello and the replica
    /// holds a prefix of its history, before any of its writes is applied,
    /// and where the primary is refused as of another lineage.
    pub fn on_hello(&self, f: Hello) {
        *lock(&self.hello) = Some(f);
    }

    /// Has the follower take nothing from a primary whose lineage is not
    /// `lineage` -- a read replica told which tenant it copies: a tenant
    /// deleted and made again under its name, on the very node it followed,
    /// had the copy take the new one's image, another owner's data in a
    /// region nobody had chosen for it. `None` takes any, as a node's
    /// standby and a tenant's own replica do.
    pub fn expect_lineage(&self, lineage: Option<u32>) {
        *lock(&self.expect) = lineage;
        self.refused.store(false, Ordering::SeqCst);
    }

    /// Whether a primary of another lineage was refused.
    pub fn refused(&self) -> bool {
        self.refused.load(Ordering::SeqCst)
    }

    /// Follows until promoted. Every stream that ends is connected again,
    /// sooner after a clean end than after a failure, a session's panic
    /// among them ([`Self::session_caught`]); the thread's end is said
    /// however it comes ([`Ends`]).
    pub fn run(&self) {
        *lock(&self.ended.0) = false;
        let _ends = Ends(&self.ended);
        self.refused.store(false, Ordering::SeqCst);
        // An image a crash or a kill left part taken beside the copy's file
        // ([`arrived`]) went as the file was opened to be written
        // (`fennec_core::fs`'s `FileSink::create`), a copy's or a primary's.
        let mut force_image = false;
        let mut pause = Duration::from_millis(100);
        while !self.stop.load(Ordering::SeqCst) {
            let r = self.session_caught(&mut force_image);
            {
                let mut st = lock(&self.state);
                st.connected = false;
                if let Err(e) = &r {
                    if !self.stop.load(Ordering::SeqCst) {
                        st.error = Some(e.to_string());
                    }
                }
            }
            // A replica whose own disk failed takes nothing more; it answers
            // reads from what it holds, as a primary does after one.
            let failed = self
                .db
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .failure()
                .map(String::from);
            if let Some(f) = failed {
                crate::log!("replica stopped: {f}");
                break;
            }
            // Another tenant of the name: nothing it sends is this copy's.
            if self.refused.load(Ordering::SeqCst) {
                if let Err(e) = &r {
                    crate::log!("replica stopped: {e}");
                }
                break;
            }
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            if let Err(e) = &r {
                crate::log!("replication: {e}; connecting again");
            }
            lock(&self.state).reconnects += 1;
            let until = Instant::now() + pause;
            while Instant::now() < until && !self.stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
            }
            pause = if r.is_ok() {
                Duration::from_millis(100)
            } else {
                (pause * 2).min(Duration::from_secs(5))
            };
        }
    }

    /// A session, a panic anywhere in it its failure in words: the framing,
    /// an image's check and load, a hello's callback. Caught only around
    /// `apply`, one elsewhere ended the thread with nothing set -- the copy
    /// serving what it held for good, `running` saying it ran, and a halt
    /// waiting for it for ever, a tenant's slot held meanwhile by a release
    /// or a follow, and every `get` of the tenant, and the node's shutdown,
    /// waiting behind it. One that changed nothing of the copy is a session
    /// that failed, connected again after the back-off; one that left the
    /// copy part way through a change -- an image's adoption, a flush --
    /// failed the database first ([`Changing`]), and the loop stops on it.
    fn session_caught(&self, force_image: &mut bool) -> io::Result<()> {
        match std::panic::catch_unwind(AssertUnwindSafe(|| self.session(force_image))) {
            Ok(r) => r,
            Err(p) => Err(io::Error::other(format!(
                "a panic in the session: {}",
                crate::schedule::panic_words(&*p)
            ))),
        }
    }

    /// A session with the primary: its I/O -- the dial, the request and
    /// each message read -- around the steps that take each message in the
    /// order it comes ([`Self::took_hello`], [`Self::took_image`],
    /// [`Self::took_writes`], [`Self::took_alive`]), on the system's
    /// clocks. The halt is looked at here between messages, and by the
    /// image's step as it arrives and once it is loaded.
    #[deny(clippy::arithmetic_side_effects)]
    fn session(&self, force_image: &mut bool) -> io::Result<()> {
        let (since, history) = {
            let g = self.db.read().unwrap_or_else(|e| e.into_inner());
            (g.change_seq(), g.history().current())
        };
        // The connect is walked away from at a halt: a promotion halts the
        // follower before it forks, and one in the middle of reconnecting
        // to a dead primary waited out that connect -- its 5 s, and a
        // name's lookup besides -- and the failover with it.
        let s = Link::new(crate::dial::connect_unless(
            &self.upstream.addr,
            CONNECT,
            &self.stop,
        )?);
        // Handed to `halt` before the request goes out, so a primary that
        // takes the connection and never answers is cut as a stream is, not
        // waited for to the head's SILENCE. The socket beneath a TLS
        // session: shut down, a read through the session meets its end.
        // The session's own handle, never a `dup` ([`Link`]): on Windows a
        // duplicate is a `SOCKET` with state of its own, and a cut through
        // one taken here once reached nothing the primary's side saw.
        *lock(&self.conn) = Some(s.socket());
        if self.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let reading = self.reading.load(Ordering::Relaxed);
        let stop = Some(Arc::clone(&self.stop));
        let mut stream = self
            .upstream
            .request(s, since, history, *force_image, reading, stop)?;
        let greeted = self.took_hello(stream.receive()?, since, &SystemClocks)?;
        // The last write the copy holds: an image's, or where it stood. A
        // keep-alive saying the disk is no further finds it current.
        let mut held = greeted.seq;
        if greeted.image {
            let Message::Image(len) = stream.receive()? else {
                return Err(io::Error::other("the primary promised an image"));
            };
            if !self.took_image(greeted, &mut stream.r, len, force_image, &SystemClocks)? {
                return Ok(());
            }
        }

        loop {
            // A halt is looked at between messages, as an archiver looks at
            // its stop, never left to the socket's cut alone: on Windows the
            // cut -- through a duplicate of the socket until 2026-12-05,
            // [`Link`] -- ended a read already waiting, but a read begun
            // after it read on, the primary's keep-alive every `ALIVE`
            // keeping it short of its `SILENCE`. A follower between two
            // reads at the halt -- landing a write, its fsync -- followed on
            // for good, and the halt waited for it for good: five runs of
            // Windows CI hung so. One that looked just before the cut ends
            // after its next message.
            if self.halted("between messages") {
                return Ok(());
            }
            // A halt after the look, its cut missed by the read: met by the
            // read's own look ([`Watched`]), which a test holds here.
            #[cfg(test)]
            self.halt_here("in a message");
            #[cfg(test)]
            self.read_held();
            // What a keep-alive is waited for, every message before it read
            // and applied ([`Lag::alive`]).
            let listening = Instant::now();
            match stream.receive()? {
                Message::Writes {
                    first,
                    times,
                    records,
                } => {
                    held = self.took_writes(first, &times, &records, force_image, &SystemClocks)?;
                }
                Message::Alive { durable, time_ms } => {
                    self.took_alive(durable, time_ms, held, listening, &SystemClocks);
                }
                Message::End(why) => return Err(io::Error::other(why)),
                _ => return Err(io::Error::other("the primary sent a message it should not")),
            }
        }
    }

    /// A primary's hello taken, read at the moment `clocks` say: refused
    /// where the primary is of another lineage than the copy was told it
    /// follows ([`Self::expect_lineage`]); where it promises no image, the
    /// copy -- standing where it stood at `since` as it asked -- follows
    /// its history and is connected. Where it promises one,
    /// [`Self::took_image`] takes it next. `Err` ends the session.
    ///
    /// A step of [`Self::session`], whose I/O and halts are the session's,
    /// so that a simulation hands it messages of its own on clocks of its
    /// own (`docs/design/replication.md`, *The follower's steps and the
    /// stream's turn*).
    #[doc(hidden)]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn took_hello(
        &self,
        hello: Message,
        since: u64,
        clocks: &impl Clocks,
    ) -> io::Result<Greeted> {
        let Message::Hello {
            image,
            seq,
            durable,
            time_ms,
            lineage,
        } = hello
        else {
            return Err(io::Error::other("the primary did not say hello"));
        };
        // Read as it came, the first message of its connection: behind no
        // write, the clocks are set side by side by it -- read after an
        // image, its load taken for their difference, a copy 30 s behind
        // as it caught up read 0.
        let heard = clocks.at_ms();
        let expected = *lock(&self.expect);
        if let Some(want) = expected {
            let theirs = lineage.first().map(|&(id, _)| (id >> 32) as u32);
            if theirs != Some(want) {
                self.refused.store(true, Ordering::SeqCst);
                if let Some(hello) = lock(&self.hello).as_ref() {
                    hello(Said::Refused { expected: want });
                }
                return Err(io::Error::other(format!(
                    "the primary is of lineage {}, not {}: another tenant of the name, which \
                     this copy takes nothing from",
                    theirs.map_or("none".into(), lineage_text),
                    lineage_text(want)
                )));
            }
        }
        let mut greeted = Greeted {
            image,
            seq,
            durable,
            time_ms,
            heard,
            lineage,
        };
        if !image {
            {
                let _changing = Changing(&self.db, "took its primary's history");
                let mut g = crate::held::write(&self.db);
                if g.change_seq() != since {
                    return Err(io::Error::other("the replica moved while it connected"));
                }
                // The copy's from here: a hello promising no image is
                // taken whole by this step.
                g.follow(std::mem::take(&mut greeted.lineage))
                    .map_err(io::Error::other)?;
            }
            self.connected(&greeted, clocks);
        }
        Ok(greeted)
    }

    /// The image `greeted` promised, its `len` bytes read off `r`, taken:
    /// written into the file beside the copy's as it comes and checked as
    /// it streams ([`arrived`]), loaded, then adopted -- the copy following
    /// the primary's history and this server's feed started on it -- and
    /// the copy connected at the moment `clocks` say once it is. A halt is
    /// looked at as the image has arrived and once it is loaded
    /// ([`Self::halted`]): `false` where one came, the copy holding what it
    /// held. `Err` ends the session.
    ///
    /// A step of [`Self::session`], as [`Self::took_hello`] is.
    #[doc(hidden)]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn took_image(
        &self,
        mut greeted: Greeted,
        r: &mut dyn Read,
        len: u64,
        force_image: &mut bool,
        clocks: &impl Clocks,
    ) -> io::Result<bool> {
        // Where the image goes and how the copy holds its documents,
        // asked under the read lock, let go before a byte of it comes.
        let (side, mapped) = {
            let g = self.db.read().unwrap_or_else(|e| e.into_inner());
            (g.image_side(), g.is_mapped())
        };
        // Written into the file beside the copy's as it comes, checked
        // as it streams, with no lock held: reads, and the copy's own
        // upkeep, go on meanwhile ([`arrived`]).
        let image = arrived(r, len, &greeted.lineage, side)?;
        // A halt is looked at as the image has arrived and once it is
        // loaded ([`Self::halted`]): what is left to wait for once the
        // copy changes is the adoption, the file's rename.
        if self.halted("an image arrived") {
            return Ok(false);
        }
        #[cfg(test)]
        std::thread::sleep(*lock(&self.image_held));
        // Loaded before the lock is taken: reads go on meanwhile.
        let fresh = loaded(image, mapped, greeted.seq)?;
        if self.halted("an image loaded") {
            return Ok(false);
        }
        {
            let _changing = Changing(&self.db, "adopted its primary's image");
            let mut g = crate::held::write(&self.db);
            fresh.adopt_by(&mut g).map_err(io::Error::other)?;
            g.follow(std::mem::take(&mut greeted.lineage))
                .map_err(io::Error::other)?;
            if let Some(feed) = &self.feed {
                // The image's history, which `follow` appends no record
                // for where it is the one the image held.
                feed.set_lineage(&g.history().lineage);
                feed.start(g.change_seq());
            }
            // One an image taken, each its head and its bytes read: 2^64 of
            // them never come.
            #[allow(clippy::arithmetic_side_effects)]
            {
                lock(&self.state).images += 1;
            }
            *force_image = false;
        }
        self.connected(&greeted, clocks);
        Ok(true)
    }

    /// The copy holding a prefix of its primary's history -- its image
    /// adopted, or its place in that history found -- at the moment
    /// `clocks` say: connected in its status, its lag set by the hello
    /// ([`Lag::connected`]), and the hello's callback told.
    #[deny(clippy::arithmetic_side_effects)]
    fn connected(&self, greeted: &Greeted, clocks: &impl Clocks) {
        {
            let mut st = lock(&self.state);
            st.connected = true;
            st.primary_durable = greeted.durable;
            st.contact = Some(clocks.moment());
            st.error = None;
            st.lag.connected(
                greeted.heard,
                greeted.time_ms,
                clocks.at_ms(),
                greeted.durable,
                greeted.seq,
                greeted.image,
            );
        }
        if let Some(hello) = lock(&self.hello).as_ref() {
            hello(Said::Taken);
        }
    }

    /// A `W` message taken: its `records`, the first of their writes
    /// numbered `first`, each appended at its primary at the time `times`
    /// holds for it, landed on the copy under the write lock
    /// ([`Self::land`], a waiting comparison's pin among them), the times
    /// handed to this server's feed ([`Feed::sent_times`]), flushed and
    /// synced where each message is (`sync_each`, `--sync always`), and
    /// the copy's lag read off them at the moment `clocks` say once they
    /// are ([`Lag::wrote`]). The change the copy holds after them; `Err`
    /// ends the session, `force_image` set where the next must ask for an
    /// image.
    ///
    /// A step of [`Self::session`], as [`Self::took_hello`] is.
    #[doc(hidden)]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn took_writes(
        &self,
        first: u64,
        times: &[u64],
        records: &[u8],
        force_image: &mut bool,
        clocks: &impl Clocks,
    ) -> io::Result<u64> {
        // The apply's own panic is caught below, the engine having put back
        // or failed what it held; one past it -- the times, the flush, the
        // fsync -- fails the copy.
        let _changing = Changing(&self.db, "landed its primary's writes");
        let mut g = crate::held::write(&self.db);
        // The copy's change counter is never `u64::MAX`: an open refuses
        // it, and a write that would leave it there (`engine::numbered`).
        #[allow(clippy::arithmetic_side_effects)]
        if first != g.change_seq() + 1 {
            *force_image = true;
            return Err(io::Error::other(format!(
                "the primary sent write {first}, the replica is at {}",
                g.change_seq()
            )));
        }
        // A panic applying them is caught here, the lock held: the engine
        // put back the records not landed, or failed the database where one
        // reached the sink. Let through, it ended the follower's thread
        // with nothing in the log -- the copy serving what it held, taking
        // nothing more, and a promotion's halt waiting for a thread gone.
        let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.land(&mut g, first, records)
        }));
        // Each record that landed, the times its primary appended it at,
        // before the lock goes and before the flush makes it sendable:
        // entered in this server's feed, it was stamped with this clock as
        // it was applied, and a copy of this one, its `/_changes` and an
        // archive cut from it read each write a replication lag late -- a
        // restore to a moment leaving out writes the primary had answered.
        // Counted from the message's own records, a `writes_in` each, this
        // read a third caller of it, which had the release build's LTO
        // stop inlining it into `Feed::push`: a call more on every write a
        // primary makes. The apply's count of records it landed needs
        // none.
        if let Some(feed) = &self.feed {
            let landed = match &applied {
                Ok(Ok(n)) => Some(*n),
                _ => None,
            };
            feed.sent_times(first, landed, times);
        }
        let failed = match applied {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(p) => Some(format!("a panic: {}", crate::schedule::panic_words(&*p))),
        };
        if let Some(e) = failed {
            *force_image = true;
            return Err(io::Error::other(format!("could not apply a write: {e}")));
        }
        let at = g.change_seq();
        let durable = if self.sync_each {
            g.flush().map_err(io::Error::other)?
        } else {
            None
        };
        drop(g);
        // The fsync runs without the lock, as a primary's does.
        if let Some(durable) = durable {
            if let Err(e) = durable() {
                self.db.write().unwrap_or_else(|p| p.into_inner()).fail(&e);
                return Err(io::Error::other(e.to_string()));
            }
        }
        let mut st = lock(&self.state);
        st.primary_durable = st.primary_durable.max(at);
        st.contact = Some(clocks.moment());
        // Read off the writes as they became readable here: a clock's read
        // a message, beside its apply. Never the clocks' difference: a
        // backlog that lasts would be.
        if let Some(newest) = times.iter().copied().max() {
            st.lag.wrote(clocks.at_ms(), newest, at);
        }
        Ok(at)
    }

    /// A keep-alive taken: its primary's disk at `durable` as of its stamp
    /// `time_ms`, the copy holding `held` and listening for it since
    /// `listening`, every message before it read and applied -- read at
    /// the moment `clocks` say ([`Lag::alive`]).
    ///
    /// A step of [`Self::session`], as [`Self::took_hello`] is.
    #[doc(hidden)]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn took_alive(
        &self,
        durable: u64,
        time_ms: u64,
        held: u64,
        listening: Instant,
        clocks: &impl Clocks,
    ) {
        let waited = clocks.moment().saturating_duration_since(listening);
        let mut st = lock(&self.state);
        st.primary_durable = durable;
        st.contact = Some(clocks.moment());
        st.lag.alive(clocks.at_ms(), time_ms, durable, held, waited);
    }

    /// Runs the follower on a thread of its own, named `name` -- and again
    /// after [`Self::halt`], from where it stopped. Nothing is started when
    /// it is running already. The three servers started it each their own
    /// way, and a tenant's dropped a failed start without a word: a replica
    /// that never followed, refusing writes, with nothing in the log.
    pub fn start(self: &Arc<Self>, name: String) -> io::Result<()> {
        let mut ended = lock(&self.ended.0);
        if !*ended {
            return Ok(());
        }
        self.stop.store(false, Ordering::SeqCst);
        *ended = false;
        drop(ended);
        let run = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name(name)
            .spawn(move || run.run());
        if let Err(e) = spawned {
            *lock(&self.ended.0) = true;
            return Err(e);
        }
        Ok(())
    }

    /// Stops following and starts taking writes, on a history of its own,
    /// forked where the replica stands: of its lineage, `fresh`'s bottom
    /// half under its top half ([`fork_id`]). Returns that change and the
    /// history's id.
    pub fn promote(&self, fresh: u64) -> fennec_core::error::Result<(u64, u64)> {
        self.halt();
        let mut g = crate::held::write(&self.db);
        let id = fork_id(g.history(), fresh);
        g.fork(id)?;
        g.sync()?;
        // A primary's run from here (`settle_run`): its note after each
        // rewrite's image.
        g.note_run()?;
        Ok((g.change_seq(), id))
    }

    /// [`Self::promote`], and what the copy knew of its primary as it was
    /// promoted ([`Heard`]): whether it was connected as the promotion
    /// began, and, once its follower stopped, how far behind its primary's
    /// disk it stood and how long before it last heard from it.
    pub fn promote_heard(&self, fresh: u64) -> fennec_core::error::Result<(u64, u64, Heard)> {
        let connected = lock(&self.state).connected;
        let (seq, id) = self.promote(fresh)?;
        let st = lock(&self.state).clone();
        Ok((
            seq,
            id,
            Heard {
                connected,
                behind: st.primary_durable.saturating_sub(seq),
                last_contact_ms: st.contact.map(|t| t.elapsed().as_millis() as u64),
            },
        ))
    }

    /// Stops following and stays a replica: started again, it follows on
    /// from where it stopped. Waits for the thread's end, which the thread
    /// says however it ends ([`Ends`]), as an event. What bounds the wait
    /// is what the thread does once the flag is set: a read of the primary
    /// ends at the cut -- on Unix at once, on Windows at once where it
    /// waited already (as seen when the cut went through a duplicate of
    /// the socket, [`Link`]), and one begun after it at its next byte,
    /// which the read looks at the flag before ([`Watched`]), or `SILENCE` (10 s),
    /// the deadline every read has, from a primary gone silent; a connect
    /// is walked away from within 10 ms (`dial::connect_unless`), the
    /// back-off within 20; an image that has arrived is walked away from
    /// before its check and load and again before its adoption
    /// ([`Self::halted`]), a check and load already under way waited for
    /// -- minutes for many gigabytes -- and walked away from after; else
    /// one message landing under the write lock, and its fsync, or an
    /// adoption begun: the image's file, written and synced as it came,
    /// renamed into the copy's place and its directory synced. A promotion and a tenant's release, which halt, end within that,
    /// and so do a `get` of the tenant and the node's shutdown, which wait
    /// for the tenant's slot a release holds as it halts.
    pub fn halt(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.standing_halted();
        // What the shutdown answered is kept, not dropped: a cut that
        // reached nothing on Windows once left no word of whether it was
        // refused or answered and lost, and the test waiting for it names
        // this when it never comes. A refusal is no failure here: the
        // session's looks at the flag end it either way.
        let cut = match lock(&self.conn).take().map(|s| s.shutdown(Shutdown::Both)) {
            Some(Ok(())) => CUT_OK,
            Some(Err(e)) => e.raw_os_error().unwrap_or(NO_CODE),
            None => NO_SOCKET,
        };
        self.cut.store(cut, Ordering::Relaxed);
        let mut ended = lock(&self.ended.0);
        while !*ended {
            ended = self.ended.1.wait(ended).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// What the last halt's cut came to, in words -- what its shutdown
    /// answered, or that the session held no socket -- or `None` before
    /// one: for a test that waits for the cut to say what the halt did
    /// when it never comes.
    pub fn cut(&self) -> Option<String> {
        Some(match self.cut.load(Ordering::Relaxed) {
            NOT_CUT => return None,
            CUT_OK => "the shutdown answered Ok".into(),
            NO_SOCKET => "no socket to cut".into(),
            NO_CODE => "the shutdown answered an error with no OS code".into(),
            code => format!(
                "the shutdown answered {}",
                io::Error::from_raw_os_error(code)
            ),
        })
    }

    /// Whether the follower's thread is running: started, and not halted.
    pub fn running(&self) -> bool {
        !*lock(&self.ended.0)
    }

    /// Whether the replica is connected, and how far behind the primary's
    /// disk it is, for tests and measurement.
    pub fn progress(&self) -> (bool, u64) {
        let st = lock(&self.state);
        (st.connected, st.primary_durable)
    }

    /// Images taken so far.
    pub fn images(&self) -> u64 {
        lock(&self.state).images
    }

    /// How far, in milliseconds, the copy trails its primary in time
    /// ([`Lag`]): `lag_ms` in `/_replication/status`.
    pub fn lag_ms(&self) -> u64 {
        let st = lock(&self.state);
        // A simulation's contact is a moment of the clocks its scheduler
        // handed the thread, which `elapsed` would read against the
        // system's.
        #[cfg(fennec_sim)]
        return st.lag.at(
            now_ms(),
            st.contact
                .map(|t| fennec_core::time::instant().saturating_duration_since(t)),
        );
        #[cfg(not(fennec_sim))]
        st.lag.at(now_ms(), st.contact.map(|t| t.elapsed()))
    }
}

/// A primary's hello as a copy took it ([`Follower::took_hello`]): what
/// its session goes on with, and the image it promised, which
/// [`Follower::took_image`] takes.
#[doc(hidden)]
pub struct Greeted {
    /// An image comes next.
    pub image: bool,
    /// The change the primary stands at: where the copy stood, or its
    /// image's.
    pub seq: u64,
    /// The last write on the primary's disk.
    durable: u64,
    /// The primary's clock as it said hello.
    time_ms: u64,
    /// The copy's as it read the hello.
    heard: u64,
    /// The primary's history, which the copy follows once it holds its
    /// image; taken by the step that follows it.
    lineage: Vec<(u64, u64)>,
}

/// What a copy knew of its primary as it was promoted
/// ([`Follower::promote_heard`]), by the names `/_replication/status`
/// gives them: the admin's promotion answers them and a router's failover
/// logs them. A failover promotes a copy where it stands: a durable write
/// waits a [`SENT_WAIT`] at most for the streams keeping up and none for
/// one lagging, reconnecting or failed, so what a copy promoted not
/// connected, or behind, was never sent is lost -- a write its primary
/// answered among it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// Connected to its primary as the promotion began: true until a read
    /// of the stream fails. A primary's process killed ends the stream with
    /// it; its machine lost or cut off leaves the copy connected until
    /// `SILENCE` (10 s) passes with nothing heard, which a lease's lapse
    /// comes before: `last_contact_ms` past a keep-alive's [`ALIVE`] says
    /// it was not hearing from it.
    pub connected: bool,
    /// Writes on its primary's disk, as its primary last said, it had not
    /// applied: each of them lost to the promotion. A stream says so every
    /// [`ALIVE`], behind or caught up.
    pub behind: u64,
    /// How long before the promotion its primary was last heard from, a
    /// keep-alive's every [`ALIVE`] included; `None` where it was not since
    /// the copy was opened.
    pub last_contact_ms: Option<u64>,
}

impl Heard {
    /// Its fields as an answer's JSON writes them, each after a comma:
    /// `last_contact_ms` -1 for never, as the status gives it.
    pub fn json(&self) -> String {
        format!(
            ",\"connected\":{},\"behind\":{},\"last_contact_ms\":{}",
            self.connected,
            self.behind,
            self.last_contact_ms.map_or(-1, |ms| ms as i64)
        )
    }
}

/// A primary's image made the database a copy adopts: every record held
/// to its sum as it arrived ([`take_image`]), which an open does not ask
/// of an image's -- one damaged on the way would be this file's whole --
/// with the record saying it follows on its lineage after it
/// ([`arrived`]), loaded, and held to the change its hello said, `seq`.
/// The image's own history is its primary's, taking writes, and the record
/// `follow` appends after the rename went with a kill before a write
/// behind: the restart opened the copy as a primary's file, following
/// nothing (`Tenants::open_as`); with it in the bytes that replace the
/// file, `follow` appends nothing. Taken into the file beside the copy's,
/// it is loaded from there as the copy is held (`Database::from_side`):
/// mapped, its documents stay in the file, which the adoption renames into
/// the copy's place, and the load builds only what an open of it would.
/// An image at another change than its hello said is no primary's: refused
/// before it replaces anything, where a `debug_assert` stood, a panic in a
/// debug build that a peer's bytes reached. The follower's path and the
/// `stream` fuzz target's ([`read_answer`]).
#[deny(clippy::arithmetic_side_effects)]
fn loaded(image: Arrived, mapped: bool, seq: u64) -> io::Result<Loaded> {
    let loaded = match image {
        Arrived::Side(mut side) => {
            let fresh = Database::from_side(&mut side, mapped).map_err(io::Error::other)?;
            Loaded::Side(fresh, side)
        }
        Arrived::Whole(bytes) => {
            let mut fresh = Database::new();
            fresh.load(&bytes).map_err(io::Error::other)?;
            Loaded::Whole(fresh, bytes)
        }
    };
    let at = match &loaded {
        Loaded::Side(fresh, _) | Loaded::Whole(fresh, _) => fresh.change_seq(),
    };
    if at != seq {
        return Err(io::Error::other(format!(
            "the primary's image is at change {at}, its hello at {seq}"
        )));
    }
    Ok(loaded)
}

/// An image loaded ([`loaded`]), to be adopted.
enum Loaded {
    Side(Database, fennec_core::fs::SideFile),
    Whole(Database, Vec<u8>),
}

impl Loaded {
    /// Adopted by `copy`: the file it was taken into renamed into the
    /// copy's place (`Database::adopt_side`), or the bytes written there
    /// (`Database::adopt`).
    fn adopt_by(self, copy: &mut Database) -> fennec_core::error::Result<()> {
        match self {
            Loaded::Side(fresh, side) => copy.adopt_side(fresh, side),
            Loaded::Whole(fresh, bytes) => copy.adopt(fresh, &bytes),
        }
    }
}

/// Says a follower's thread ended as it drops: at the loop's end and in a
/// panic's unwinding alike, where a line at the end of `run` was skipped
/// and a halt waited for ever on a thread gone.
struct Ends<'a>(&'a (Mutex<bool>, Condvar));

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        *lock(&self.0 .0) = true;
        self.0 .1.notify_all();
    }
}

/// Held while a session changes the copy past what the engine puts back
/// on its own: an image adopted and its history followed, this server's
/// feed started on it, a message's times, its flush and its fsync. A panic
/// unwinding through it -- after the write lock it was made before -- left
/// the file, the memory and the feed not known to agree, and fails the
/// database in words ([`Database::fail`]): no write lands on the copy and
/// no promotion forks it, its status says why, and the follower stops, as
/// after its disk failed. Opened again, the copy is its file's.
struct Changing<'a>(&'a RwLock<Database>, &'static str);

impl Drop for Changing<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let why = fennec_core::error::Error::Io(format!(
                "a panic as the follower {}: the copy's file and memory may disagree, and it \
                 takes nothing more until it is opened again",
                self.1
            ));
            self.0.write().unwrap_or_else(|p| p.into_inner()).fail(&why);
        }
    }
}

/// A connection to a primary's address, `https://` dialed over TLS, its
/// handshake within [`CONNECT`] too.
pub fn connect(addr: &str) -> io::Result<crate::dial::Stream> {
    crate::dial::connect(addr, CONNECT)
}

/// What a peer's answer says in its head ([`read_head`]).
pub(crate) struct Head {
    pub(crate) status: u16,
    /// Its body's length, where it has one.
    pub(crate) length: Option<usize>,
    /// Its body is in chunks: a proxy's, for no primary names any.
    pub(crate) chunked: bool,
    /// Its `Fennec-Seq`: the change a primary's digest is of, named before
    /// its walk ([`crate::digest::kept_answer`]).
    pub(crate) seq: Option<u64>,
}

/// An answer's status line and what its body's reader asks of the rest. The head
/// is held to the bound the server holds a request's to
/// ([`crate::http::MAX_HEADER_BYTES`], 64 KiB), its lines read by the
/// server's own reader with what is left of it ([`crate::http::read_line`]):
/// the status line, each header line and so the count of them -- a line
/// two bytes at the least -- within it, a line past it refused as its
/// bytes come, a buffer's fill past it at the most. The status line was
/// read to its newline however long, and a header line measured only once
/// its newline came: a stand-in sending a line with no end grew a
/// replica's memory with every byte, for as long as it sent one in each
/// `SILENCE`.
#[deny(clippy::arithmetic_side_effects)]
pub(crate) fn read_head(r: &mut impl BufRead) -> io::Result<Head> {
    use crate::http::{Line, MAX_HEADER_BYTES};
    let mut left = MAX_HEADER_BYTES;
    let long = || {
        io::Error::other(format!(
            "the answer's head ran past {MAX_HEADER_BYTES} bytes"
        ))
    };
    let mut next = |line: &mut Vec<u8>| -> io::Result<usize> {
        line.clear();
        let n = crate::http::read_line(r, line, left).map_err(|e| match e {
            Line::Io(e) => e,
            Line::Long => long(),
        })?;
        left = left.checked_sub(n).ok_or_else(long)?;
        Ok(n)
    };
    let mut line = Vec::new();
    next(&mut line)?;
    let first = String::from_utf8_lossy(&line);
    let status = first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| io::Error::other(format!("not an HTTP answer: {}", peer_words(&line))))?;
    let mut head = Head {
        status,
        length: None,
        chunked: false,
        seq: None,
    };
    loop {
        if next(&mut line)? == 0 {
            return Err(io::Error::other("the answer's head did not end"));
        }
        let l = String::from_utf8_lossy(&line);
        let l = l.trim_end();
        if l.is_empty() {
            return Ok(head);
        }
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim(), v.trim());
            if k.eq_ignore_ascii_case("content-length") {
                head.length = v.parse().ok();
            } else if k.eq_ignore_ascii_case("fennec-seq") {
                head.seq = v.parse().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && !v.eq_ignore_ascii_case("identity")
            {
                // Read as a message, a coding of another kind was "of a
                // kind none is sent of".
                if head.chunked || !v.eq_ignore_ascii_case("chunked") {
                    return Err(io::Error::other(format!(
                        "an answer in the transfer coding {}, where chunked alone is read: a \
                         proxy wrote it again",
                        peer_words(v.as_bytes())
                    )));
                }
                head.chunked = true;
            }
        }
    }
}

/// What a primary sends of each kind of message, at the most ([`stream`]):
/// an image and writes [`LONGEST`], a hello, a keep-alive and an end
/// [`SHORT`]; `None` for a kind it never sends.
fn primary_sends(tag: u8) -> Option<u64> {
    match tag {
        b'I' | b'W' => Some(LONGEST),
        b'H' | b'K' | b'E' => Some(SHORT),
        _ => None,
    }
}

/// A primary's message off its stream, held to its kind's bound
/// ([`read_kind`]).
#[cfg(test)]
pub(crate) fn read_message(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    read_kind(r, primary_sends)
}

/// A message off a stream, its kind and its body: held to the bound
/// `longest` gives its kind before a byte of the body is read -- a kind it
/// gives none refused -- and read into memory as it comes. The length is
/// the peer's word: allocated whole before a byte came, a terabyte
/// announced in nine bytes was asked of the allocator, which Linux's
/// overcommit refuses, and a refused allocation aborts the process -- a
/// node with every tenant it holds, its supervisor's restart following the
/// same stream. The body is first given [`FIRST`] at the most, a steady
/// stream's message whole in one allocation of its length, and doubles,
/// to its length and no further, as its bytes fill it: memory follows what
/// came. A growth holds the bytes that came and the buffer twice as long
/// the allocator moves them into, three times what came at the most, and
/// a message read whole has held twice its length at the most: measured
/// (`tests/message_peak.rs`, a growth counted as the move it may be), the
/// allocator's high-water mark for writes of 40 MiB was 80 MiB, twice it,
/// the records decoded beside the body, for one a byte past [`FIRST`]
/// doubled twice twice it less a byte, and for a terabyte announced and 3
/// MiB sent 6 MiB, three times the [`FIRST`] that had come as it grew. An
/// image is read so by none: it is taken as it comes ([`take_image`],
/// [`kind_head`] its head alone). Each allocation is asked with
/// `try_reserve_exact`, a refusal an error naming the kind, the length and
/// the bytes asked for: a refused allocation aborts the process -- a node
/// with every tenant it holds, `fennec archive` and `fennec backup`, which
/// abort on a panic too -- and a stand-in sends what it likes, the length
/// its kind allows.
#[deny(clippy::arithmetic_side_effects)]
pub fn read_kind(r: &mut impl Read, longest: fn(u8) -> Option<u64>) -> io::Result<(u8, Vec<u8>)> {
    let (tag, len) = kind_head(r, longest)?;
    Ok((tag, kind_body(r, tag, len)?))
}

/// [`read_kind`]'s first half: a message's kind and its length, held to
/// the bound `longest` gives its kind, its body not read -- an image's,
/// which is taken as it comes ([`take_image`]).
#[deny(clippy::arithmetic_side_effects)]
pub fn kind_head(r: &mut impl Read, longest: fn(u8) -> Option<u64>) -> io::Result<(u8, u64)> {
    let mut head = [0u8; 9];
    r.read_exact(&mut head)?;
    let (tag, len) = (head[0], u64::from_le_bytes(head[1..].try_into().unwrap()));
    let Some(most) = longest(tag) else {
        return Err(io::Error::other(format!(
            "a message of a kind none is sent of ({tag})"
        )));
    };
    if len > most {
        return Err(io::Error::other(format!(
            "a `{}` message of {len} bytes, past the {most} one of its kind holds",
            tag as char
        )));
    }
    Ok((tag, len))
}

/// [`read_kind`]'s second half: the body of a `tag` message of `len` bytes,
/// read into memory as it comes.
#[deny(clippy::arithmetic_side_effects)]
pub(crate) fn kind_body(r: &mut impl Read, tag: u8, len: u64) -> io::Result<Vec<u8>> {
    let kind = tag as char;
    let cut = |e: io::Error| match e.kind() {
        io::ErrorKind::UnexpectedEof => io::Error::new(
            e.kind(),
            format!("a `{kind}` message cut short of its {len} bytes"),
        ),
        _ => e,
    };
    let len = usize::try_from(len).map_err(|_| {
        io::Error::other(format!(
            "a `{kind}` message of {len} bytes, more than this machine addresses"
        ))
    })?;
    let mut body = Vec::new();
    grown(&mut body, len.min(FIRST), kind, len)?;
    r.read_exact(&mut body).map_err(cut)?;
    while body.len() < len {
        let have = body.len();
        grown(&mut body, len.min(have.saturating_mul(2)), kind, len)?;
        r.read_exact(&mut body[have..]).map_err(cut)?;
    }
    Ok(body)
}

/// `body` made `to` bytes long, zeroed past what it held, the allocator
/// asked for no more than that and its refusal an error in words: a
/// `kind` message of `len` bytes, and the bytes asked for.
#[deny(clippy::arithmetic_side_effects)]
fn grown(body: &mut Vec<u8>, to: usize, kind: char, len: usize) -> io::Result<()> {
    // `kind_body` grows `body` and never shrinks it: `to` is at least its
    // length.
    #[allow(clippy::arithmetic_side_effects)]
    let more = to - body.len();
    body.try_reserve_exact(more).map_err(|_| {
        io::Error::new(
            io::ErrorKind::OutOfMemory,
            format!(
                "a `{kind}` message of {len} bytes: the allocator refused the {to} asked for \
                 it"
            ),
        )
    })?;
    body.resize(to, 0);
    Ok(())
}

/// The eight bytes at `at`, which the caller found `b` holds.
// A place with 8 bytes past it in a slice: below `isize::MAX`. Taken as
// `b[at..].first_chunk()`, the sum's way out, it was two instructions more
// a call on x86_64, and `decode` two more a message.
#[allow(clippy::arithmetic_side_effects)]
pub fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fork keeps the top half of the first history its database took:
    /// its lineage, by which a client tells an older term of the same
    /// tenant from a tenant made again under the name. One begun from the
    /// root takes the fresh id whole, and no fork takes an id the lineage
    /// holds.
    #[test]
    fn a_fork_keeps_its_lineage_and_a_history_from_the_root_starts_one() {
        use fennec_core::history::History;
        let root = History::default();
        assert_eq!(fork_id(&root, 0x1234_5678_9abc_def0), 0x1234_5678_9abc_def0);
        let made = root.forked(0xaaaa_bbbb_0000_0001, 0);
        let promoted = fork_id(&made, 0x1111_2222_3333_4444);
        assert_eq!(promoted, 0xaaaa_bbbb_3333_4444);
        let again = made.forked(promoted, 10);
        assert_eq!(fork_id(&again, 0x9999_9999_3333_4444) >> 32, 0xaaaa_bbbb);
        // A bottom half the lineage holds already: the next one free.
        assert_eq!(
            fork_id(&again, 0x9999_9999_3333_4444),
            0xaaaa_bbbb_3333_4445
        );
        // 0's bottom half is 1, which the first history holds.
        assert_eq!(fork_id(&again, 0), 0xaaaa_bbbb_0000_0002);
    }

    /// A server's run (`settle_run`): its file stopped clean -- new, or a
    /// stop's `close_log` -- keeps its history and is noted; one a crash
    /// left forks at the change it came back at, so a stream resumed past
    /// it is seeded again; and a primary with replicas gets a history of
    /// its own from the root's either way.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_run_forks_only_where_its_file_did_not_stop_clean() {
        let (d, path) = scratch("run");
        let open = || fennec_core::fs::open_serving(&path, true, Box::new(Ok)).unwrap();
        // A server's stop: synced, marked, the process gone.
        let stop = |mut db: Database| {
            db.close_log();
            std::mem::forget(db);
        };
        let mut db = open();
        assert_eq!(settle_run(&mut db, false).unwrap(), None, "a new file");
        run(&mut db, "create collection t (n int)");
        run(&mut db, "put t {n: 1}");
        stop(db);
        let mut db = open();
        assert_eq!(settle_run(&mut db, false).unwrap(), None, "a clean stop");
        assert!(db.history().lineage.is_empty(), "a clean stop's history");
        run(&mut db, "put t {n: 2}");
        db.write_out().unwrap();
        // Killed: what it wrote past its last fsync may be gone.
        std::mem::forget(db);
        let mut db = open();
        let at = db.change_seq();
        let id = settle_run(&mut db, false).unwrap().expect("a crash forks");
        assert_eq!(db.history().lineage, vec![(id, at)]);
        stop(db);
        let mut db = open();
        assert_eq!(settle_run(&mut db, true).unwrap(), None, "kept to its stop");
        assert_eq!(db.history().lineage, vec![(id, at)]);
        stop(db);
        let _ = std::fs::remove_dir_all(&d);
        // The root's, replicated: a history of its own from a clean stop.
        let (d, path) = scratch("run-replicated");
        let mut db = fennec_core::fs::open_serving(&path, true, Box::new(Ok)).unwrap();
        assert!(settle_run(&mut db, true).unwrap().is_some());
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
        // A power loss tore the run's last write, and a start cut it and
        // was killed before it settled its run -- an address not yet bound,
        // `exit::now` -- then a tool opened the file and closed it: the next
        // start still holds no stream's cursor past where the file came
        // back, its fork the first open's (`Database::forked_on_open`).
        let (d, path) = scratch("run-unsettled");
        let open = || fennec_core::fs::open_serving(&path, true, Box::new(Ok)).unwrap();
        let mut db = open();
        settle_run(&mut db, false).unwrap();
        run(&mut db, "create collection t (n int)");
        run(&mut db, "put t {n: 1}");
        db.write_out().unwrap();
        let at = db.change_seq();
        run(&mut db, "put t {n: 2}");
        db.write_out().unwrap();
        std::mem::forget(db);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(f.metadata().unwrap().len() - 3).unwrap();
        drop(f);
        let db = open();
        assert!(db.cut_on_open().is_some(), "the torn write was not cut");
        assert_eq!(db.forked_on_open(), Some(db.history().current()));
        std::mem::forget(db);
        drop(fennec_core::fs::open(&path).unwrap());
        let mut db = open();
        settle_run(&mut db, false).unwrap();
        assert!(
            !db.history().holds(0, at + 1, db.change_seq() + 1),
            "a stream past where the file came back resumes: {:?}",
            db.history()
        );
        assert_eq!(db.history().lineage.first().map(|e| e.1), Some(at));
        stop(db);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What every write's `Feed::push` touches under the ring's lock -- its
    /// chunks, their sizes and its last write -- lies within 128 bytes of
    /// the lock, as it did before a feed kept times. The lock passes from
    /// writer to writer with the database's, and so does every cache line
    /// it touches: with the times' writer, 136 bytes, laid out in the ring
    /// ahead of them, they lay 144-232 bytes past it, a line or two more,
    /// and a primary under `--sync 250` wrote about 3% fewer rows. What a
    /// feed adds goes beside the ring ([`Feed::file`]).
    #[test]
    fn push_stays_within_128_bytes_of_the_ring_lock() {
        let feed = Feed::new(1 << 20);
        let lock_at = &feed.ring as *const Mutex<Ring> as usize;
        let r = lock(&feed.ring);
        let end = |at: usize, len: usize| at + len - lock_at;
        for (field, past) in [
            (
                "chunks",
                end(
                    &r.chunks as *const _ as usize,
                    std::mem::size_of_val(&r.chunks),
                ),
            ),
            ("bytes", end(&r.bytes as *const _ as usize, 8)),
            ("cap", end(&r.cap as *const _ as usize, 8)),
            ("chunk", end(&r.chunk as *const _ as usize, 8)),
            ("seq", end(&r.seq as *const _ as usize, 8)),
        ] {
            assert!(
                past <= 128,
                "the ring's {field} ends {past} bytes past its lock's start"
            );
        }
    }

    /// What keeps the times is reached through one pointer, never held in
    /// the feed: held there, its 200 bytes took the feed from main's 208
    /// to 408 (Linux aarch64), and a primary under `--sync 250` wrote 2.6%
    /// fewer rows than main's with no write doing more ([`Feed::file`]).
    /// And the feed stays in the allocator class main's is in: musl's
    /// (a release's) puts a block of `n` bytes in the smallest class of
    /// `n + 4` or more, and main's feed, 208 bytes and its `Arc`'s 16, is
    /// in the 240-byte class. A feed of 224 bytes -- the times behind a
    /// `OnceLock<Box<_>>` -- went to the 288-byte class, and a primary
    /// under `--sync 250` wrote 1.3% fewer rows, as the file's sink out of
    /// its class cost 3-5% (`the_file_sink_keeps_mains_size`, fennec-core).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn the_times_stay_out_of_the_feed() {
        let feed = Feed::new(1 << 20);
        let held = std::mem::size_of_val(&feed.file);
        assert!(held <= 8, "the feed holds {held} bytes of its times");
        // Where the platform's locks are main's alike: a futex word each.
        #[cfg(target_os = "linux")]
        {
            let block = std::mem::size_of::<Feed>() + 2 * std::mem::size_of::<usize>();
            assert!(
                block + 4 <= 240,
                "the feed's block is {block} bytes, past the allocator class main's is in"
            );
        }
    }

    /// Two writes of one millisecond, each flushed under the lock as
    /// `--sync always` does, their durabilities run after it in the other
    /// order, a later write, the primary opened again: the records read
    /// from its file keep the times the ring gave them. Their two notes
    /// wrote one entry, extended in place, and the older copy written last
    /// gave the first write the later write's time
    /// (`times::Writer::writes`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn two_durabilities_of_one_millisecond_run_in_the_other_order() {
        let d = std::env::temp_dir().join(format!("fennec-two-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("p.fennec");
        let path = path.to_str().unwrap();
        let run = |db: &mut Database, sql: &str| {
            db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        };
        let pairs = |t: Tail| -> Vec<(u64, u64)> {
            match t {
                Tail::Records { lasts, times, .. } => lasts.into_iter().zip(times).collect(),
                _ => Vec::new(),
            }
        };
        let (mut db, feed) = open(path, 1 << 20).unwrap();
        run(&mut db, "create collection c (n int)");
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        let mut hit = None;
        for i in 0..500 {
            let s0 = db.change_seq();
            run(&mut db, &format!("put c {{n: {i}}}"));
            let d1 = db.flush().unwrap().unwrap();
            run(&mut db, &format!("put c {{n: {}}}", i + 1000));
            let d2 = db.flush().unwrap().unwrap();
            d2().unwrap();
            d1().unwrap();
            let got = pairs(feed.changes_after(s0, usize::MAX));
            if got.len() == 2 && got[0].1 == got[1].1 {
                hit = Some((s0, got));
                break;
            }
        }
        let (s0, ring) = hit.expect("two writes in one millisecond");
        std::thread::sleep(std::time::Duration::from_millis(30));
        run(&mut db, "put c {n: 9999}");
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        let later = pairs(feed.changes_after(s0 + 2, usize::MAX));
        drop(db);
        drop(feed);
        let (_db, feed) = open(path, 1 << 20).unwrap();
        let file = pairs(feed.file_changes(s0, usize::MAX).expect("records"));
        assert_eq!(
            file[..2],
            ring[..],
            "ring {ring:?} later {later:?} file {file:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A page of `/_changes` read from the file leaves where it ended for
    /// the page after it, which walks the file from there
    /// (`Notes::places`); a file put in the place takes them away.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_page_from_the_file_leaves_its_end_for_the_next() {
        let d = std::env::temp_dir().join(format!("fennec-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("p.fennec");
        let path = path.to_str().unwrap();
        let run = |db: &mut Database, sql: &str| {
            db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        };
        {
            let (mut db, _feed) = open(path, 1 << 20).unwrap();
            run(&mut db, "create collection c (n int)");
            for i in 0..10 {
                run(&mut db, &format!("put c {{n: {i}}}"));
            }
            db.sync().unwrap();
        }
        let (_db, feed) = open(path, 1 << 20).unwrap();
        let places = |feed: &Feed| -> Vec<u64> {
            let n = lock(&feed.file.get().unwrap().notes);
            n.places.iter().map(|p| p.at.seq).collect()
        };
        let page = |since: u64| match feed.file_changes(since, 1) {
            Some(Tail::Records { first, lasts, .. }) => (first, *lasts.last().unwrap()),
            _ => panic!("no page from the file after {since}"),
        };
        let (first, last) = page(0);
        assert_eq!(first, 1);
        assert!(places(&feed).contains(&last), "{:?}", places(&feed));
        let (first, next) = page(last);
        assert_eq!(first, last + 1);
        assert!(places(&feed).contains(&next), "{:?}", places(&feed));
        feed.replaced();
        assert!(places(&feed).is_empty());
        // A read begun before the file was replaced keeps no place in the
        // one after it.
        let f = feed.file.get().unwrap();
        let (epoch, file) = (feed.epoch(), lock(&f.notes).file);
        let at = fennec_core::engine::TailAt { pos: 8, seq: 1 };
        feed.replaced();
        reached(f, at, &[0; 8], epoch, file);
        assert!(places(&feed).is_empty(), "{:?}", places(&feed));
        let now = lock(&f.notes).file;
        reached(f, at, &[0; 8], epoch, now);
        assert_eq!(places(&feed), [1]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A place is a hint, held to the 8 bytes before it: one whose bytes
    /// the file does not hold there is passed over, the page read from the
    /// image's end as with none.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_place_the_file_does_not_hold_is_passed_over() {
        let d = std::env::temp_dir().join(format!("fennec-place-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("p.fennec");
        let path = path.to_str().unwrap();
        {
            let (mut db, _feed) = open(path, 1 << 20).unwrap();
            db.execute(&fennec_ql::parse_one("create collection c (n int)").unwrap())
                .unwrap();
            for i in 0..10 {
                db.execute(&fennec_ql::parse_one(&format!("put c {{n: {i}}}")).unwrap())
                    .unwrap();
            }
            db.sync().unwrap();
        }
        let (_db, feed) = open(path, 1 << 20).unwrap();
        let page = |since: u64| match feed.file_changes(since, usize::MAX) {
            Some(Tail::Records {
                first,
                lasts,
                times,
                bytes,
            }) => (first, lasts, times, bytes),
            _ => panic!("no page from the file after {since}"),
        };
        let f = feed.file.get().unwrap();
        let want = page(4);
        assert_eq!((want.0, want.1.len()), (5, 7));
        // Where the record after write 5 begins, as the page after it
        // reached it.
        page(5);
        let real = *lock(&f.notes)
            .places
            .iter()
            .find(|p| p.at.seq == 5)
            .unwrap();
        // That place said to follow write 4, its bytes not the file's:
        // read from, the page after write 4 would start a record late.
        let epoch = feed.epoch();
        let mut n = lock(&f.notes);
        n.places.clear();
        n.places.push_back(Place {
            at: fennec_core::engine::TailAt {
                pos: real.at.pos,
                seq: 4,
            },
            tail: real.tail ^ 1,
            epoch,
        });
        drop(n);
        assert_eq!(page(4), want);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Times that cannot be opened end (`FileTimes::end`): whatever is at
    /// their name removed, so no reader takes what an open or a note left
    /// of them half done, and the database's writes go on.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn times_that_cannot_be_written_are_removed_and_the_writes_go_on() {
        let d = std::env::temp_dir().join(format!("fennec-times-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("p.fennec");
        // A link at their name: the writer opens none (`O_NOFOLLOW`).
        let times = fennec_core::times::path_for(&path);
        std::os::unix::fs::symlink(d.join("elsewhere"), &times).unwrap();
        let (mut db, feed) = open(path.to_str().unwrap(), 1 << 20).unwrap();
        assert!(
            std::fs::symlink_metadata(&times).is_err(),
            "the times' name still taken"
        );
        assert!(lock(&feed.file.get().unwrap().notes).times.is_none());
        db.execute(&fennec_ql::parse_one("create collection c (n int)").unwrap())
            .unwrap();
        db.execute(&fennec_ql::parse_one("put c {n: 1}").unwrap())
            .unwrap();
        db.sync().unwrap();
        assert_eq!(db.change_seq(), 2);
        assert!(std::fs::symlink_metadata(&times).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A note's `pwrite` fails, as on a full disk, when its durability
    /// runs it after the lock (`Feed::write_noted`): the times end -- their
    /// file removed, the feed's writer let go of -- and the write the note
    /// came before goes on to the file. For an error of the writer the
    /// feed then holds alone: a note a writer handed out before a replaced
    /// file opened the times anew, failing after it, is no news of those,
    /// which stay. Taken for theirs, the removal took away times just
    /// opened, and every replica behind after the next restart an image.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_note_that_cannot_be_written_ends_the_times_of_its_writer_alone() {
        let (d, path) = scratch("note-fails");
        let times = fennec_core::times::path_for(std::path::Path::new(&path));
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        let f = feed.file.get().unwrap();
        // The writer the feed holds, every `pwrite` of its notes failing
        // from here.
        let refuse = || {
            let mut n = lock(&f.notes);
            n.times.as_mut().expect("times").refuse_writes().unwrap();
        };
        run(&mut db, "create collection c (n int)");
        db.sync().unwrap();
        assert!(times.exists());

        // A note handed out, its durability stalled while the times are
        // opened anew: its error is the writer before's.
        refuse();
        run(&mut db, "put c {n: 1}");
        let late = db.flush().unwrap().expect("a durability to run");
        feed.replaced();
        late().expect("the write goes on");
        assert!(
            lock(&f.notes).times.is_some() && times.exists(),
            "a note of the writer before, failing late, ended the times opened after it"
        );

        // The same of the writer the feed holds: the times end.
        refuse();
        run(&mut db, "put c {n: 2}");
        let durable = db.flush().unwrap().expect("a durability to run");
        durable().expect("the write goes on");
        assert!(
            lock(&f.notes).times.is_none(),
            "a note that could not be written left its writer in place"
        );
        assert!(!times.exists(), "the times not removed");
        run(&mut db, "put c {n: 3}");
        db.sync().unwrap();
        assert_eq!(db.change_seq(), 4);
        assert!(!times.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What settles the times under the database's lock runs no fsync of
    /// them. A file renamed into the database's place -- a checkpoint's
    /// image here, `Feed::replaced` -- is named by no head, so the times
    /// begin beside it unsynced; and a feed started again beside the file
    /// its writer is open beside, as a follower's is once it has adopted
    /// an image and followed it, goes on with that writer
    /// (`times::Writer::again`). Opened anew there, it read the ring and
    /// synced its head with every writer and reader of the database
    /// waiting; made there, where none were, their directory is left to
    /// the file system. The open at a database's own, which holds no lock,
    /// does sync, once -- their directory where it made them, its head
    /// beside its own -- and the writes after all of it keep their times. It
    /// syncs beside a head that names another file too -- here a copy
    /// renamed into the place while the database was closed, as the file
    /// itself is under another number of its device: left unsynced, the
    /// head it begins over gives way at a power cut to the one before
    /// (`times::tests`'
    /// `times_begun_over_under_another_device_number_lend_no_lost_writes_time`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn what_settles_the_times_under_the_lock_syncs_none() {
        let synced = fennec_core::times::synced_here;
        let (d, path) = scratch("times-lock");
        let began = synced();
        {
            let (mut db, _feed) = open(&path, 1 << 20).unwrap();
            assert_eq!(
                synced(),
                began + 1,
                "times made where none were: their directory synced, once"
            );
            run(&mut db, "create collection c (n int)");
            for i in 0..5 {
                run(&mut db, &format!("put c {{n: {i}}}"));
            }
            db.sync().unwrap();
        }
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        assert_eq!(
            synced(),
            began + 2,
            "an open beside its own times syncs its head, once"
        );
        run(&mut db, "put c {n: 5}");
        db.sync().unwrap();
        // Both as under the lock: the image over the file, then the feed
        // begun at its last write -- the times gone from beside it, as an
        // end leaves them, so that they are made there.
        std::fs::remove_file(fennec_core::times::path_for(std::path::Path::new(&path))).unwrap();
        db.checkpoint().unwrap();
        feed.start(db.change_seq());
        assert_eq!(
            synced(),
            began + 2,
            "the times were synced where a file was replaced, made there, or its feed started \
             again"
        );
        let s = db.change_seq();
        run(&mut db, "put c {n: 6}");
        run(&mut db, "put c {n: 7}");
        db.sync().unwrap();
        let ring = stamps(feed.changes_after(s, usize::MAX));
        assert_eq!(ring.len(), 2, "{ring:?}");
        drop(db);
        drop(feed);
        let (db, feed) = open(&path, 1 << 20).unwrap();
        assert_eq!(feed.file_changes(s, usize::MAX).map(stamps), Some(ring));
        drop(db);
        drop(feed);
        let copy = d.join("copy.fennec");
        std::fs::copy(&path, &copy).unwrap();
        std::fs::rename(&copy, &path).unwrap();
        let before = synced();
        let (_db, feed) = open(&path, 1 << 20).unwrap();
        assert_eq!(
            synced(),
            before + 1,
            "an open beside a head naming another file left the one it began unsynced"
        );
        assert!(
            feed.file_changes(s, usize::MAX).is_none(),
            "times kept beside a file their head does not name"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(all(unix, target_pointer_width = "64"))]
    thread_local! {
        /// The fsyncs of a file as its open found it this thread had run
        /// when it last opened a feed's times ([`times_opened`]).
        static FILE_SYNCED_AT_TIMES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    /// A feed's times are opened (`FileTimes::times_from`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    pub(super) fn times_opened() {
        let synced = fennec_core::fs::existing_synced_here();
        FILE_SYNCED_AT_TIMES.with(|n| n.set(synced));
    }

    /// The times' first promise rests on the database's own fsync of its
    /// file at the open, before the times are opened (`times.rs`, *Settled
    /// at the open*): their head names the file by up to its first 4 KiB as
    /// it then stood and an entry by the bytes it was noted after, and the
    /// next open finds the file as this one did only where no power cut
    /// can take a byte of it. Taken out, a power cut could leave the file
    /// shorter than a head's print, the open after it took the head for
    /// another file's and began over unsynced, and once the bytes were
    /// made again the head before named the file again with the lost
    /// write's entry (the crash model with no such fsync: 3 of 200 000
    /// histories). A new file and one opened again.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn an_open_syncs_its_file_before_it_opens_the_times() {
        let (d, path) = scratch("synced-first");
        for again in [false, true] {
            let before = fennec_core::fs::existing_synced_here();
            let (mut db, _feed) = open(&path, 1 << 20).unwrap();
            assert!(
                FILE_SYNCED_AT_TIMES.with(|n| n.get()) > before,
                "the times opened before the file was synced, opened again {again}"
            );
            if !again {
                run(&mut db, "create collection c (n int)");
            }
            run(&mut db, "put c {n: 1}");
            db.sync().unwrap();
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An open whose times it can neither open nor remove fails rather
    /// than serves (`FileTimes::end`): served on beside them, never
    /// settled, it made durable writes a later open timed by their entries
    /// -- one made again byte for byte by the time of the attempt a kill
    /// lost. Here a directory at their name, which no open takes for a
    /// file and no unlink removes, root's either. And where they can be
    /// removed -- a link at their name -- their directory is synced
    /// before the database serves (`times::remove_durably`), its one sync;
    /// where none are there to remove and none can be made -- a writer's
    /// failed write unlinked them with no sync, and the directory refuses
    /// the create -- it is synced all the same, once, and the database
    /// serves with none. Unsynced, a power cut could undo that unlink
    /// once a write a kill lost was made again (`times::tests`'
    /// `times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves`).
    /// That last skipped where the directory refuses no create, as to root.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn an_open_whose_times_cannot_be_removed_fails_rather_than_serves() {
        let (d, path) = scratch("times-left");
        let times = fennec_core::times::path_for(std::path::Path::new(&path));
        drop(open(&path, 1 << 20).unwrap());
        std::fs::remove_file(&times).unwrap();
        std::fs::create_dir(&times).unwrap();
        std::fs::write(times.join("x"), b"").unwrap();
        let before = std::fs::read(&path).unwrap();
        let refused = match open(&path, 1 << 20) {
            Ok(_) => panic!("an open served beside times it could not remove"),
            Err(e) => e.to_string(),
        };
        let named = format!("cannot remove {}", times.display());
        assert!(refused.contains(&named), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "the file written");
        std::fs::remove_dir_all(&times).unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), &times).unwrap();
        let synced = fennec_core::times::synced_here();
        drop(open(&path, 1 << 20).unwrap());
        assert!(std::fs::symlink_metadata(&times).is_err());
        assert_eq!(
            fennec_core::times::synced_here(),
            synced + 1,
            "the removal left to the file system, or more synced"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = |m: u32| std::fs::set_permissions(&d, std::fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        if std::fs::write(d.join("probe"), b"").is_ok() {
            mode(0o755).unwrap();
            let _ = std::fs::remove_dir_all(&d);
            eprintln!(
                "an_open_whose_times_cannot_be_removed_fails_rather_than_serves: none to make \
                 skipped, the directory refuses no create here (root)"
            );
            return;
        }
        let synced = fennec_core::times::synced_here();
        let opened = open(&path, 1 << 20).map(|(mut db, feed)| {
            run(&mut db, "create collection c (n int)");
            (
                db.sync().is_ok(),
                feed.file_changes(0, usize::MAX).is_none(),
            )
        });
        let after = fennec_core::times::synced_here();
        mode(0o755).unwrap();
        assert_eq!(
            opened.map_err(|e| e.to_string()),
            Ok((true, true)),
            "served, its writes durable, with no times"
        );
        assert_eq!(
            after,
            synced + 1,
            "none there and none made: their directory synced once before it served"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A database whose file name leaves no room for `.times` beside it --
    /// 250 bytes, `.times` past the 255 a name may have -- serves with no
    /// times, as before they were kept, and keeps what it wrote: their
    /// create refused, the unlink at the open says no file of that name can
    /// be there (`ENAMETOOLONG`, std's `InvalidFilename`), which is none
    /// there, and needs no sync: nothing can come back under it
    /// (`times::remove_durably`). Taken for a removal that failed, every
    /// open of it was refused.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_file_whose_name_leaves_no_room_for_its_times_serves_with_none() {
        let (d, _) = scratch("long-name");
        let name = format!("{}.fennec", "a".repeat(243));
        assert_eq!(name.len(), 250);
        let path = d.join(name).to_str().unwrap().to_string();
        for again in [false, true] {
            let synced = fennec_core::times::synced_here();
            let (mut db, feed) = open(&path, 1 << 20).unwrap();
            assert_eq!(
                fennec_core::times::synced_here(),
                synced,
                "a sync of no times"
            );
            if !again {
                run(&mut db, "create collection c (n int)");
            }
            run(&mut db, "put c {n: 1}");
            db.sync().unwrap();
            assert!(feed.file_changes(0, usize::MAX).is_none(), "times kept");
        }
        let (db, _feed) = open(&path, 1 << 20).unwrap();
        let q = fennec_ql::parse_one("get c count").unwrap();
        let r = fennec_core::json::response_to_string(&db.query(&q, &[]).unwrap());
        assert!(r.contains(r#""count":2"#), "{r}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A directory of a test's own, made anew, and a database file's name
    /// in it.
    #[cfg(all(unix, target_pointer_width = "64"))]
    fn scratch(name: &str) -> (std::path::PathBuf, String) {
        let d = std::env::temp_dir().join(format!("fennec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("p.fennec").to_str().unwrap().to_string();
        (d, path)
    }

    #[cfg(all(unix, target_pointer_width = "64"))]
    fn run(db: &mut Database, sql: &str) {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }

    /// Each record's last write and its time; none where no records came.
    #[cfg(all(unix, target_pointer_width = "64"))]
    fn stamps(t: Tail) -> Vec<(u64, u64)> {
        match t {
            Tail::Records { lasts, times, .. } => lasts.into_iter().zip(times).collect(),
            _ => Vec::new(),
        }
    }

    /// The time the times beside the file at `path` hold for the record
    /// whose last write is `last`, where the file holds the record.
    #[cfg(all(unix, target_pointer_width = "64"))]
    fn time_in_file(path: &str, last: u64) -> Option<u64> {
        let file = std::fs::File::open(path).unwrap();
        let bytes = std::fs::read(path).unwrap();
        fennec_core::times::Times::read(&file, std::path::Path::new(path), last - 1, &bytes)?
            .of(last)
    }

    /// A primary killed in the middle of an append and opened again cuts
    /// the torn record off its file, and what it writes then is noted
    /// where the file's appends end after the cut (`Tee::mark`, the file
    /// sink's `appended_end`): opened once more, it reads those records
    /// from its file with the times its feed stamped them. Noted against
    /// the length the open found, the torn record's bytes in it, every
    /// entry of that open names bytes the file does not hold there and
    /// times nothing, and each replica behind is sent an image -- after
    /// the very kill the times are kept for. A cut marked, the process
    /// killed with no close's mark ending its records, and unmarked, a
    /// torn record after a close's mark.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn the_writes_of_an_open_that_cut_a_torn_record_keep_their_times() {
        for killed in [true, false] {
            let (d, path) = scratch(&format!("torn-times-{killed}"));
            let (mut db, feed) = open(&path, 1 << 20).unwrap();
            run(&mut db, "create collection c (n int)");
            run(&mut db, "put c {n: 1}");
            db.sync().unwrap();
            match killed {
                // Nothing of it runs from here: no close, no mark.
                true => std::mem::forget(db),
                false => drop(db),
            }
            drop(feed);
            let whole = std::fs::metadata(&path).unwrap().len();
            // A record cut short, 23 bytes: not a mark's 8, which a marked
            // cut would put the file's end back at.
            let torn = [&[3u8, 1, 100][..], &[0xab; 20]].concat();
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&torn)
                .unwrap();

            let (mut db, feed) = open(&path, 1 << 20).unwrap();
            // Killed, the file did not stop clean: the history the open
            // forked follows the cut's mark (`Database::fork_if_unclean`).
            let forked = db
                .forked_on_open()
                .map_or(0, |_| db.history().record().len() as u64);
            let cut = std::fs::metadata(&path).unwrap().len() - forked;
            assert_eq!(
                forked > 0,
                killed,
                "a fork where the file stopped clean, or none where not"
            );
            assert!(
                (whole..whole + torn.len() as u64).contains(&cut),
                "the torn record was not cut: {whole} bytes whole, {cut} after the open"
            );
            let s = db.change_seq();
            run(&mut db, "put c {n: 2}");
            db.sync().unwrap();
            let ring = stamps(feed.changes_after(s, usize::MAX));
            assert_eq!(ring.len(), 1, "{ring:?}");
            drop(db);
            drop(feed);

            let (_db, feed) = open(&path, 1 << 20).unwrap();
            let file = feed.file_changes(s, usize::MAX).map(stamps);
            assert_eq!(
                file,
                Some(ring),
                "the write made after the cut (killed: {killed}) is read from the file with no \
                 time, or another's"
            );
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// The writes after a checkpoint -- an image written over the file
    /// under the database's lock (`Sink::rewrite_with`) -- are noted where
    /// the new file's appends end, and the primary opened again reads them
    /// from its file with their times. A compact over HTTP goes beside the
    /// database (`Sink::adopt`), which
    /// `a_replica_behind_a_compacted_primarys_kill_goes_on_by_records`
    /// holds; this is the rewrite's own place.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn the_writes_after_a_checkpoint_keep_their_times() {
        let (d, path) = scratch("checkpoint-times");
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        run(&mut db, "create collection c (n int)");
        for i in 0..20 {
            run(&mut db, &format!("put c {{n: {i}}}"));
        }
        db.sync().unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        db.checkpoint().unwrap();
        let image = std::fs::metadata(&path).unwrap().len();
        assert_ne!(
            before, image,
            "an image as long as the file it replaced: the place would be right by chance"
        );
        let s = db.change_seq();
        run(&mut db, "put c {n: 100}");
        run(&mut db, "put c {n: 101}");
        db.sync().unwrap();
        let ring = stamps(feed.changes_after(s, usize::MAX));
        assert_eq!(ring.len(), 2, "{ring:?}");
        drop(db);
        drop(feed);

        let (_db, feed) = open(&path, 1 << 20).unwrap();
        let file = feed.file_changes(s, usize::MAX).map(stamps);
        assert_eq!(
            file,
            Some(ring),
            "the writes made after the checkpoint are read from the file with no time, or \
             another's"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The file's records are sent as far as the feed's durable write and
    /// no further, as the ring's are (`only_what_is_on_disk_is_sent`). A
    /// primary opened again under `--sync <ms>` has in its file a record
    /// its write behind the lock put there, its time beside it, which no
    /// fsync has covered: a reader behind its start is sent the records
    /// before it, and that one once an fsync has (`FileTail::next`'s
    /// `durable`). Sent before, a replica held a write a power cut then
    /// took from its primary.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_record_in_the_file_no_fsync_covered_is_not_sent_from_it() {
        let (d, path) = scratch("file-durable");
        {
            let (mut db, _feed) = open(&path, 1 << 20).unwrap();
            run(&mut db, "create collection c (n int, s text)");
            for i in 0..5 {
                run(&mut db, &format!("put c {{n: {i}, s: \"s\"}}"));
            }
            db.sync().unwrap();
        }
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        let started = db.change_seq();
        // Past the mark a write behind writes at (`fs::BEHIND_AT`).
        let big = format!("put c {{n: 9, s: \"{}\"}}", "w".repeat(100 << 10));
        run(&mut db, &big);
        let behind = db.write_behind().expect("a write past the buffer's mark");
        behind().unwrap();
        assert_eq!((feed.seq(), feed.durable()), (started + 1, started));
        assert!(
            time_in_file(&path, started + 1).is_some(),
            "the write behind left its record or its time out of the file: nothing is held here"
        );
        let last_sent = |feed: &Feed| {
            let sent = feed.file_changes(0, usize::MAX).map(stamps);
            sent.and_then(|s| s.last().map(|&(last, _)| last))
        };
        assert_eq!(
            last_sent(&feed),
            Some(started),
            "a record no fsync covered was sent from the file"
        );
        db.sync().unwrap();
        assert_eq!(feed.durable(), started + 1);
        assert_eq!(last_sent(&feed), Some(started + 1));
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A flush notes its writes' times under the database's lock and
    /// writes none there: the entries go into the times as its durability
    /// runs, after the lock (`Tee::flush`, `Feed::write_noted`). A `pwrite`
    /// changes the file's modification time, which waits on the journal an
    /// fsync's commit holds, and under the lock every writer waited with
    /// it: a primary under `--sync 250` wrote 2.9% and 10.4% fewer rows
    /// (docs/design/replication.md, *Written after the lock*).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_flushs_times_are_written_by_its_durability_after_the_lock() {
        let (d, path) = scratch("flush-times");
        let times = fennec_core::times::path_for(std::path::Path::new(&path));
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        run(&mut db, "create collection c (n int)");
        db.sync().unwrap();
        let s = db.change_seq();
        run(&mut db, "put c {n: 1}");
        let before = std::fs::read(&times).unwrap();
        // What a write's request runs holding the lock, and after it.
        let durable = db.flush().unwrap().expect("a durability");
        assert!(
            std::fs::read(&times).unwrap() == before,
            "the flush wrote to the times under the database's lock, before its durability ran"
        );
        durable().unwrap();
        let ring = stamps(feed.changes_after(s, usize::MAX));
        assert_eq!(ring.len(), 1, "{ring:?}");
        assert_eq!(
            time_in_file(&path, s + 1),
            Some(ring[0].1),
            "the durability left the write's time out of the times"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A write behind the lock is handed out with its times noted, none
    /// written: they go into the times as it runs, after the database's
    /// lock, before its write to the file (`Tee::write_behind`). Under
    /// `--sync <ms>` it is where nearly every entry is written, and under
    /// the lock it is the `pwrite` every writer waits on
    /// (`a_flushs_times_are_written_by_its_durability_after_the_lock`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_write_behinds_times_are_written_as_it_runs_after_the_lock() {
        let (d, path) = scratch("behind-times");
        let times = fennec_core::times::path_for(std::path::Path::new(&path));
        let (mut db, feed) = open(&path, 1 << 20).unwrap();
        run(&mut db, "create collection c (n int, s text)");
        db.sync().unwrap();
        let s = db.change_seq();
        // Past the mark a write behind writes at (`fs::BEHIND_AT`).
        let big = format!("put c {{n: 1, s: \"{}\"}}", "w".repeat(100 << 10));
        run(&mut db, &big);
        let before = std::fs::read(&times).unwrap();
        let behind = db.write_behind().expect("a write past the buffer's mark");
        assert!(
            std::fs::read(&times).unwrap() == before,
            "the times were written under the database's lock, before the write behind it ran"
        );
        behind().unwrap();
        let noted = time_in_file(&path, s + 1);
        assert!(noted.is_some(), "the write behind left its time unwritten");
        db.sync().unwrap();
        let ring = stamps(feed.changes_after(s, usize::MAX));
        assert_eq!(ring.len(), 1, "{ring:?}");
        assert_eq!(noted, Some(ring[0].1));
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
    }

    fn record(n: usize) -> Vec<u8> {
        // [kind][cid][length][body], the body one frame `n` bytes long:
        // [op][id][length][payload].
        let plen = if n - 3 < 128 { n - 3 } else { n - 4 };
        let mut body = vec![1u8, 1];
        fennec_core::codec::put_uvarint(&mut body, plen as u64);
        body.extend(std::iter::repeat_n(0xab, plen));
        assert_eq!(body.len(), n);
        let mut r = vec![3, 1];
        fennec_core::codec::put_uvarint(&mut r, n as u64);
        r.extend(body);
        r
    }

    /// A record of `frames` writes, as a statement of that many documents
    /// or a block to one collection is appended.
    fn frames(frames: usize) -> Vec<u8> {
        let mut body = Vec::new();
        for id in 1..=frames as u64 {
            body.extend_from_slice(&[1, id as u8, 1, 0xcd]);
        }
        let mut r = vec![3, 1];
        fennec_core::codec::put_uvarint(&mut r, body.len() as u64);
        r.extend(body);
        r
    }

    #[test]
    fn a_record_of_many_writes_is_sent_whole_and_numbered_as_its_last() {
        let feed = Feed::new(1 << 20);
        feed.start(10);
        let epoch = feed.epoch();
        feed.push(11, &record(4));
        feed.push(15, &frames(4));
        feed.push(16, &record(4));
        feed.mark_durable(16);
        match feed.next(11, epoch, MESSAGE) {
            Next::Records(first, last, times, bytes) => {
                assert_eq!((first, last, times.len()), (12, 16, 2));
                assert_eq!(bytes, [frames(4), record(4)].concat());
            }
            _ => panic!("records expected"),
        }
        // Inside the record is no place a replica stands.
        assert!(matches!(feed.next(13, epoch, MESSAGE), Next::Behind));
        // Durable only up to its last write, it waits for it.
        let feed = Feed::new(1 << 20);
        feed.start(0);
        feed.push(3, &frames(3));
        feed.mark_durable(2);
        assert!(matches!(feed.next(0, feed.epoch(), MESSAGE), Next::Nothing));
    }

    #[test]
    fn only_what_is_on_disk_is_sent() {
        let feed = Feed::new(1 << 20);
        feed.start(10);
        let epoch = feed.epoch();
        for seq in 11..=15 {
            feed.push(seq, &record(4));
        }
        // Appended, not yet durable: nothing to send.
        assert!(matches!(feed.next(10, epoch, MESSAGE), Next::Nothing));
        feed.mark_durable(13);
        match feed.next(10, epoch, MESSAGE) {
            Next::Records(first, _, times, bytes) => {
                assert_eq!(first, 11);
                assert_eq!(times.len(), 3);
                assert_eq!(bytes, record(4).repeat(3));
            }
            _ => panic!("records expected"),
        }
        assert!(matches!(feed.next(13, epoch, MESSAGE), Next::Nothing));
        // A mark past what was appended counts only what was.
        feed.mark_durable(99);
        assert_eq!(feed.durable(), 15);
    }

    #[test]
    fn the_syncers_durability_waits_for_no_stream() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-unwaited-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        let (mut db, feed) = open(path.to_str().unwrap(), 1 << 20).unwrap();
        db.execute(&fennec_ql::parse_one("create collection c (x int)").unwrap())
            .unwrap();
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        // A stream that sends nothing: a durable write's answer waits for
        // it, the syncer's durability does not.
        feed.sending(7, db.change_seq());
        let write = |db: &mut Database| {
            db.execute(&fennec_ql::parse_one("put c {x: 1}").unwrap())
                .unwrap();
            db.flush().unwrap().expect("a durability to run")
        };
        unwaited(write(&mut db)).unwrap();
        assert_eq!(feed.waited_out(), 0);
        let t0 = Instant::now();
        write(&mut db)().unwrap();
        assert!(t0.elapsed() >= SENT_WAIT);
        assert_eq!(feed.waited_out(), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The primary's status says which streams its durable writes wait for
    /// now, and its scrape how many writes waited out a stream: one that
    /// let a durable write wait its whole `SENT_WAIT` is `waited: false`,
    /// that write counted, until it has caught up; one held up elsewhere is
    /// waited for only once it is not.
    #[test]
    fn the_status_says_which_streams_a_durable_write_waits_for() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-waited-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        let (mut db, feed) = open(path.to_str().unwrap(), 1 << 20).unwrap();
        db.execute(&fennec_ql::parse_one("create collection c (x int)").unwrap())
            .unwrap();
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        let seq = db.change_seq();
        let db = Arc::new(RwLock::new(db));
        let repl = Replication::new(Some("t".into()), Some(Arc::clone(&feed)), None);
        // Listed and sending as a replica's stream is (`send`): 7 keeping
        // up but sending nothing, 8 held up elsewhere -- as only the node's
        // stream of every tenant is, which no status lists, but `waited`
        // is what a durable write waits for, held included.
        for key in [7, 8] {
            lock(&repl.streams).push(Stream {
                key,
                peer: format!("replica-{key}"),
                sent: seq,
                image: false,
            });
        }
        feed.sending(7, seq);
        let held = Arc::new(AtomicBool::new(true));
        feed.sending_as(8, seq, Some(&held), false);
        let look = || {
            let body = String::from_utf8(status(&db, &repl).body).unwrap();
            let waited: Vec<bool> = body
                .match_indices("\"waited\":")
                .map(|(i, k)| body[i + k.len()..].starts_with("true"))
                .collect();
            let mut text = crate::metrics::Text::new();
            repl.metrics(&mut text, seq);
            let text = text.finish();
            let waits: u64 = text
                .lines()
                .find_map(|l| l.strip_prefix("fennec_replication_sent_waits_timed_out_total "))
                .unwrap_or_else(|| panic!("no waits counted in {text}"))
                .parse()
                .unwrap();
            (waited, waits, body)
        };
        let (waited, waits, body) = look();
        assert_eq!((waited, waits), (vec![true, false], 0), "{body}");

        // A durable write waits its whole `SENT_WAIT` for 7, not for 8,
        // counted for the process too, as a `--dir` node's scrape reads it:
        // at least once, other tests' feeds sharing the count.
        let process = sent_waits_timed_out();
        let t0 = Instant::now();
        let durable = {
            let mut g = db.write().unwrap();
            g.execute(&fennec_ql::parse_one("put c {x: 1}").unwrap())
                .unwrap();
            g.flush().unwrap().expect("a durability to run")
        };
        durable().unwrap();
        assert!(t0.elapsed() >= SENT_WAIT);
        let (waited, waits, body) = look();
        assert_eq!((waited, waits), (vec![false, false], 1), "{body}");
        assert!(sent_waits_timed_out() > process);

        // 7 sends what the disk holds, caught up: waited for again, the
        // count kept.
        feed.sent(7, feed.durable(), true);
        let (waited, waits, body) = look();
        assert_eq!((waited, waits), (vec![true, false], 1), "{body}");
        held.store(false, Ordering::Relaxed);
        let (waited, waits, body) = look();
        assert_eq!((waited, waits), (vec![true, true], 1), "{body}");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A stream's `image` in the primary's status says how it began, not
    /// what it is sent now: a copy on a history of its own takes an image,
    /// and once the image went out and the stream is waited for as it
    /// keeps up, it still says `image: true`.
    #[test]
    fn a_stream_says_it_began_with_an_image_once_caught_up() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-began-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("primary.fennec");
        let (mut db, feed) = open(path.to_str().unwrap(), DEFAULT_BUFFER).unwrap();
        db.fork(fresh_id()).unwrap();
        db.execute(&fennec_ql::parse_one("create collection c (x int)").unwrap())
            .unwrap();
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        let repl = Replication::new(Some("t".into()), Some(feed), None);
        let server = Arc::new(
            crate::Server::new(
                Arc::clone(&db),
                crate::Config {
                    addr: "127.0.0.1:0".into(),
                    ..crate::Config::default()
                },
            )
            .with_replication(Arc::clone(&repl)),
        );
        let listener = server.bind().unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let _ = server.serve_on(listener);
        });
        let mut own = Database::new();
        own.fork(fresh_id()).unwrap();
        let (copy, f) = copy_over(&url, own);
        f.start("fennec-test-began".into()).unwrap();
        // The copy has loaded its image, and the primary's stream sends
        // from its feed: each its own event, polled for both.
        let copied = Replication::new(None, None, Some(Arc::clone(&f)));
        let deadline = Instant::now() + Duration::from_secs(60);
        let (body, said) = loop {
            let body = String::from_utf8(status(&db, &repl).body).unwrap();
            let said = String::from_utf8(status(&copy, &copied).body).unwrap();
            if body.contains("\"waited\":true") && field(&said, "images") >= 1 {
                break (body, said);
            }
            assert!(
                Instant::now() < deadline,
                "the copy took no image or its stream was never waited for: {body} {said}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(field(&said, "images"), 1, "{said}");
        assert_eq!(body.matches("\"peer\":").count(), 1, "{body}");
        assert!(body.contains("\"image\":true,\"waited\":true"), "{body}");
        f.halt();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_small_buffer_drops_the_oldest_and_sends_behind() {
        // 8 000 bytes, kept in chunks of 1 000: three records each.
        let feed = Feed::new(8_000);
        feed.start(0);
        let epoch = feed.epoch();
        let big = record(250);
        let n = 200;
        for seq in 1..=n {
            feed.push(seq, &big);
        }
        feed.mark_durable(n);
        assert!(!feed.serves(0));
        assert!(matches!(feed.next(0, epoch, MESSAGE), Next::Behind));
        // The newest chunk holds the last two writes (200 = 66 x 3 + 2), and
        // nine whole ones fit beside it: 9 x 759 + 506 = 7 337 bytes, where
        // a tenth would make 8 096.
        let oldest = (0..n).find(|&s| feed.serves(s)).unwrap();
        assert_eq!(oldest, n - 29);
        assert!(matches!(
            feed.next(oldest - 1, epoch, MESSAGE),
            Next::Behind
        ));
        let Next::Records(first, _, times, _) = feed.next(oldest, epoch, MESSAGE) else {
            panic!("records expected");
        };
        assert_eq!((first, times.len()), (oldest + 1, 29));
        // A message stops at its size, across the line between two chunks
        // as anywhere.
        let across = oldest + 2;
        let Next::Records(first, _, times, bytes) = feed.next(across, epoch, 4 * big.len()) else {
            panic!("records expected");
        };
        assert_eq!((first, times.len()), (across + 1, 4));
        assert_eq!(bytes, big.repeat(4));
        // Starting over ends every stream begun before.
        feed.start(n);
        assert!(matches!(feed.next(n - 10, epoch, MESSAGE), Next::Moved));
    }

    /// A follower's feed holds each record it applied at the time its
    /// primary sent with it: a block's record one time for its writes, a
    /// message landed whole each record's own, one of which only a prefix
    /// landed -- the records after a refused one put back, never handed to
    /// the sink -- its prefix's, and a write of the copy's own after them,
    /// promoted, its own clock's.
    #[test]
    fn a_followers_feed_holds_the_times_its_primary_sent() {
        let feed = Feed::new(1 << 20);
        feed.start(10);
        let epoch = feed.epoch();
        // A message of four records, a write, a block of four, a write and
        // a write: landed whole.
        feed.push(11, &record(4));
        feed.push(15, &frames(4));
        feed.push(16, &record(4));
        feed.push(17, &record(4));
        feed.sent_times(11, Some(4), &[100, 200, 300, 400]);
        // The same, of which three landed: the apply was refused at the
        // fourth.
        feed.push(18, &record(4));
        feed.push(22, &frames(4));
        feed.push(23, &record(4));
        feed.sent_times(18, None, &[500, 600, 700, 800]);
        let before = now_ms();
        feed.push(24, &record(4));
        feed.mark_durable(24);
        let Next::Records(first, last, times, _) = feed.next(10, epoch, MESSAGE) else {
            panic!("records expected");
        };
        assert_eq!((first, last), (11, 24));
        assert_eq!(times[..7], [100, 200, 300, 400, 500, 600, 700]);
        assert!(times[7] >= before, "{times:?}");
        // Times for none of the records here move nothing.
        let feed = Feed::new(1 << 20);
        feed.start(10);
        feed.push(11, &record(4));
        let stamped = lock(&feed.ring).chunks[0].times.clone();
        feed.sent_times(12, Some(2), &[1, 2]);
        feed.sent_times(12, None, &[1, 2]);
        assert_eq!(lock(&feed.ring).chunks[0].times, stamped);
    }

    /// A message whose first records the ring let go of as its later ones
    /// came in -- a buffer smaller than what one apply puts in it -- gives
    /// each record still kept its own time, never the time of the record
    /// that came first; an apply refused part way, which says nothing of
    /// how many landed, then gives none, the image the follower connects
    /// again for starting the feed over.
    #[test]
    fn a_followers_records_the_ring_kept_take_their_own_times() {
        // 8 000 bytes in chunks of 1 000, a record of 3 000 a chunk: four
        // of them leave the last two.
        let big = record(3_000);
        let fed = |landed: Option<usize>| {
            let feed = Feed::new(8_000);
            feed.start(0);
            for seq in 1..=4 {
                feed.push(seq, &big);
            }
            assert!(!feed.serves(1));
            feed.sent_times(1, landed, &[10, 20, 30, 40]);
            feed.mark_durable(4);
            let Next::Records(first, _, times, _) = feed.next(2, feed.epoch(), MESSAGE) else {
                panic!("records expected");
            };
            assert_eq!(first, 3);
            times
        };
        assert_eq!(fed(Some(4)), [30, 40]);
        let before = now_ms();
        let times = fed(None);
        assert!(times.iter().all(|&t| t >= before), "{times:?}");
    }

    /// A stand-in's stream: a message's head announcing `len` bytes, then
    /// `given` bytes of its body and the stream's end. It notes the longest
    /// read asked of it: the most of the body held in memory at once.
    struct Announcing {
        head: Vec<u8>,
        given: usize,
        read: usize,
        longest: usize,
    }

    impl Announcing {
        fn new(tag: u8, len: u64, given: usize) -> Announcing {
            let mut head = vec![tag];
            head.extend_from_slice(&len.to_le_bytes());
            Announcing {
                head,
                given,
                read: 0,
                longest: 0,
            }
        }
    }

    impl Read for Announcing {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.longest = self.longest.max(out.len());
            let all = self.head.len() + self.given;
            let n = out.len().min(all - self.read);
            for (i, b) in out[..n].iter_mut().enumerate() {
                let at = self.read + i;
                *b = self.head.get(at).copied().unwrap_or(0);
            }
            self.read += n;
            Ok(n)
        }
    }

    /// A message's body is held in memory as it comes, never as it was
    /// announced: a write of a terabyte announced and three mebibytes sent
    /// is refused as cut short, a few mebibytes held at the most. The
    /// terabyte was asked of the allocator before a byte came, which
    /// Linux's overcommit refuses -- and a refused allocation aborts the
    /// process, a node with every tenant it holds.
    /// A message's body is its length and no more: a steady stream's in
    /// one allocation of it, as it always was, and one past [`FIRST`] grown
    /// to it and no further. A kind no primary sends, and a length past its
    /// kind's bound, are refused before a byte of the body is read.
    #[test]
    fn a_message_is_held_in_its_length_and_its_kind_bound() {
        for len in [0, 24, MESSAGE + 4096, 2 * MESSAGE + 16, 5 * MESSAGE + 3] {
            let mut bytes = vec![b'W'];
            bytes.extend_from_slice(&(len as u64).to_le_bytes());
            bytes.extend(std::iter::repeat_n(7u8, len));
            let (tag, body) = read_message(&mut &bytes[..]).unwrap();
            assert_eq!((tag, body.len(), body.capacity()), (b'W', len, len));
            assert!(body.iter().all(|&b| b == 7));
        }
        let mut unknown = Announcing::new(b'Z', 8, 8);
        let e = read_message(&mut unknown).unwrap_err().to_string();
        assert!(e.contains("kind") && unknown.read == 9, "{e}");
        let mut long = Announcing::new(b'K', SHORT + 1, 8);
        let e = read_message(&mut long).unwrap_err().to_string();
        assert!(e.contains(&SHORT.to_string()) && long.read == 9, "{e}");
    }

    #[test]
    fn a_message_is_held_as_it_comes_not_as_it_was_announced() {
        let mut r = Announcing::new(b'W', 1 << 40, 3 << 20);
        let e = read_message(&mut r).unwrap_err();
        assert!(
            r.longest <= 8 << 20,
            "a read of {} bytes asked for, {} sent: {e}",
            r.longest,
            3 << 20
        );
    }

    /// A refused allocation is an error in words naming the message's
    /// kind, its length and the bytes asked for, the body as it was: asked
    /// with `reserve_exact`, the refusal aborted the process -- a node with
    /// every tenant, `fennec archive`, `fennec backup`. 2^62 bytes is past
    /// every machine's address space and within what a `Vec` may ask.
    #[test]
    fn a_refused_allocation_is_an_error_in_words() {
        let mut body = vec![7u8; 16];
        let asked = 1usize << 62;
        let e = grown(&mut body, asked, 'I', asked).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::OutOfMemory, "{e}");
        let words = e.to_string();
        assert!(
            words.contains("`I`") && words.contains(&asked.to_string()),
            "{words}"
        );
        assert_eq!(body, [7u8; 16]);
    }

    /// A peer's words reach a log line and the status's `error` cut and
    /// escaped: a text of a mebibyte holding a newline, an escape character
    /// and a quote -- an `E` message's, a refusal's body, a status line --
    /// is shown as its first [`SHOWN`] characters, escaped, and its length.
    #[test]
    fn a_peers_words_are_cut_and_escaped() {
        let mut text = b"closing\nfennec-http: forged line \x1b[2J \"quoted\" ".to_vec();
        text.resize(1 << 20, b'x');
        let plain = |w: &str| {
            assert!(!w.contains('\n') && !w.contains('\x1b'), "{w:?}");
            assert!(w.len() < 2 * SHOWN, "{} bytes shown", w.len());
            assert!(
                w.contains(r"closing\nfennec-http")
                    && w.contains(r"\u{1b}[2J")
                    && w.contains(r#"\"quoted\""#),
                "{w}"
            );
        };
        let Ok(Message::End(why)) = decode(b'E', text.clone()) else {
            panic!("an end");
        };
        plain(&why);
        assert!(
            why.contains(&(1usize << 20).to_string()),
            "the length: {why}"
        );
        let refusal = [
            format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n",
                text.len()
            )
            .as_bytes(),
            &text,
        ]
        .concat();
        let e = past_head(&refusal[..], "the primary")
            .map(|_| ())
            .unwrap_err();
        plain(&e.to_string());
        assert!(
            e.to_string().starts_with("the primary answered 403: "),
            "{e}"
        );
        // A status line of 60 KiB, within the head's bound, not an answer's.
        let mut head = b"\x1b[2J HTTP/1.1 ".to_vec();
        head.resize(60 << 10, b'x');
        head.extend_from_slice(b"\r\n\r\n");
        let e = read_head(&mut &head[..])
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            !e.contains('\n')
                && !e.contains('\x1b')
                && e.len() < 2 * SHOWN
                && e.contains(r"\u{1b}"),
            "{e:?}"
        );
        // Short and plain, a peer's words are themselves, quoted.
        assert_eq!(peer_words(b"invalid token"), r#""invalid token""#);
    }

    /// Chunks are read, and any other transfer coding is named: read as a
    /// message, `gzip, chunked` was "of a kind none is sent of". A length
    /// beside the chunks says nothing, `identity` is no coding, and a
    /// refusal's words come out of its chunks whole.
    #[test]
    fn a_coding_no_reader_takes_off_is_named() {
        let head = |fields: &str| {
            let wire = format!("HTTP/1.1 200 OK\r\n{fields}\r\n5\r\nhello\r\n0\r\n\r\n");
            let mut body = Vec::new();
            past_head(wire.as_bytes(), "the primary")
                .and_then(|mut r| r.read_to_end(&mut body))
                .map(|_| String::from_utf8(body).unwrap())
                .map_err(|e| e.to_string())
        };
        let chunked = "Transfer-Encoding: Chunked\r\n";
        assert_eq!(head(chunked).unwrap(), "hello");
        let both = format!("Content-Length: 3\r\n{chunked}");
        assert_eq!(head(&both).unwrap(), "hello");
        let as_it_is = head("Transfer-Encoding: identity\r\n").unwrap();
        assert_eq!(as_it_is, "5\r\nhello\r\n0\r\n\r\n");
        for (fields, named) in [
            ("Transfer-Encoding: gzip, chunked\r\n", r#""gzip, chunked""#),
            ("Transfer-Encoding: gzip\r\n", r#""gzip""#),
            (&chunked.repeat(2), r#""Chunked""#),
        ] {
            let e = head(fields).unwrap_err();
            assert!(e.contains(&format!("the transfer coding {named}")), "{e}");
        }
        let refusal = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 3\r\nTransfer-Encoding: \
                        chunked\r\n\r\n4\r\nnot \r\n5\r\nyours\r\n0\r\n\r\n";
        let e = (past_head(&refusal[..], "the primary").map(|_| ())).unwrap_err();
        assert_eq!(e.to_string(), r#"the primary answered 403: "not yours""#);
    }

    /// A stream's answer as a primary writes one: its head, a hello at
    /// `seq` -- an image to follow or not -- and `then`.
    fn answer(image: bool, seq: u64, then: &[u8]) -> Vec<u8> {
        let mut hello = vec![VERSION, image as u8];
        for v in [seq, seq, 0] {
            hello.extend_from_slice(&v.to_le_bytes());
        }
        let lineage = History {
            lineage: vec![((7u64 << 32) | 1, 0)],
            following: false,
        };
        hello.extend_from_slice(&lineage.encode());
        let mut out =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/x-fennec-replication\r\n\r\n".to_vec();
        out.extend_from_slice(&framed(b'H', &hello));
        out.extend_from_slice(then);
        out
    }

    /// A message as a primary frames one.
    fn framed(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![tag];
        m.extend_from_slice(&(body.len() as u64).to_le_bytes());
        m.extend_from_slice(body);
        m
    }

    /// A database's image with two rows, and the change it is at.
    fn two_rows() -> (Vec<u8>, u64) {
        let mut db = Database::new();
        for q in [
            "create collection c (x int)",
            "put c {x: 1}",
            "put c {x: 2}",
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        (db.snapshot(), db.change_seq())
    }

    /// A stand-in primary for one connection on a port of its own: the
    /// request read to the end of its head, `answer` written, then `then`
    /// handed the connection until it returns.
    fn primary(answer: Vec<u8>, then: impl FnOnce(&mut TcpStream) + Send + 'static) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match s.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => return,
                }
            }
            if s.write_all(&answer).is_ok() {
                then(&mut s);
            }
        });
        url
    }

    /// Holds a connection until `done`.
    fn held(done: Arc<AtomicBool>) -> impl FnOnce(&mut TcpStream) + Send + 'static {
        move |_: &mut TcpStream| {
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Set as it drops: what a stand-in's loop stops on, however the test
    /// ends.
    struct Done(Arc<AtomicBool>);

    impl Drop for Done {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// An empty database made to follow, and a follower of `url` for it.
    fn copy_of(url: &str) -> (Arc<RwLock<Database>>, Arc<Follower>) {
        copy_over(url, Database::new())
    }

    /// [`copy_of`] over `db`.
    fn copy_over(url: &str, mut db: Database) -> (Arc<RwLock<Database>>, Arc<Follower>) {
        let lineage = db.history().lineage.clone();
        db.follow(lineage).unwrap();
        let db = Arc::new(RwLock::new(db));
        let f = Follower::new(url, "t".into(), Arc::clone(&db), None, false).unwrap();
        (db, f)
    }

    /// Whether `f`'s thread ended within `within`, waited for as the event
    /// its end is ([`Ends`]).
    fn ended_within(f: &Follower, within: Duration) -> bool {
        let g = lock(&f.ended.0);
        let (g, _) = f
            .ended
            .1
            .wait_timeout_while(g, within, |ended| !*ended)
            .unwrap_or_else(|e| e.into_inner());
        *g
    }

    /// A number field of a status's JSON, as an operator's script reads it.
    fn field(json: &str, name: &str) -> i64 {
        let key = format!("\"{name}\":");
        let at = json
            .find(&key)
            .unwrap_or_else(|| panic!("no {name} in {json}"))
            + key.len();
        json[at..]
            .split(|c: char| c != '-' && !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{name} is no number in {json}"))
    }

    /// A copy whose reads are held while its primary writes on: the writes
    /// between them wait in the sockets, sent as the primary sees it and
    /// unheard of as the copy does, so its `behind` reads 0 -- P6's soak
    /// had a copy 4.4 to 6.3 s behind for 20 s so, its `behind` and
    /// `fennec_replica_behind` 0 throughout, its primary's `sent` its
    /// `durable`. Its lag reads them: held, past `OVERDUE` it counts the
    /// quiet; read slowly, as P6's copy read, each write is old by its own
    /// stamp as it is read, the copy hearing from its primary all along;
    /// caught up, a keep-alive sets it back. Without `Lag` the status has
    /// no `lag_ms`, and with one reading 0 the first look fails at its
    /// bound. Before them its first connection takes an image, loaded in
    /// 1.5 s as its primary writes on: the lag reads the load before a
    /// write is read -- with the hello's clock read once the image was
    /// loaded, its load taken for the clocks' difference, it read 0. Caught
    /// up, the lag is the newest write's age: with the follower's writes
    /// leaving it as the hello had it, every phase but that one passed.
    ///
    /// Each phase waits for the writes it needs, never for the writer's
    /// pace, which is its disk's: on Windows CI (run 49431001930,
    /// 2026-12-15) the writer made under 10 writes in the 4.3 s held, and
    /// the slow read's first look, which asserted 10 waiting, found the
    /// copy at write 34, 4.2 s old, its primary short of 44.
    #[test]
    fn a_lag_in_the_sockets_shows_in_the_copys_lag() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-repl-lag-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("primary.fennec");
        let (mut db, feed) = open(path.to_str().unwrap(), DEFAULT_BUFFER).unwrap();
        db.fork(fresh_id()).unwrap();
        db.execute(&fennec_ql::parse_one("create collection c (x int)").unwrap())
            .unwrap();
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        let server = Arc::new(
            crate::Server::new(
                Arc::clone(&db),
                crate::Config {
                    addr: "127.0.0.1:0".into(),
                    ..crate::Config::default()
                },
            )
            .with_replication(Replication::new(Some("t".into()), Some(feed), None)),
        );
        let listener = server.bind().unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let _ = server.serve_on(listener);
        });
        // A write every 10 ms, each durable before the next, as a client
        // under `--sync always` makes them.
        let stop = Arc::new(AtomicBool::new(false));
        let _stop = Done(Arc::clone(&stop));
        let writer = {
            let (db, stop) = (Arc::clone(&db), Arc::clone(&stop));
            std::thread::spawn(move || {
                let put = fennec_ql::parse_one("put c {x: 1}").unwrap();
                while !stop.load(Ordering::SeqCst) {
                    let durable = {
                        let mut g = db.write().unwrap();
                        g.execute(&put).unwrap();
                        g.flush().unwrap()
                    };
                    if let Some(d) = durable {
                        d().unwrap();
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
        };
        // On a history of its own, which its primary's does not continue:
        // its first connection takes an image.
        let mut own = Database::new();
        own.fork(fresh_id()).unwrap();
        own.execute(&fennec_ql::parse_one("create collection other (x int)").unwrap())
            .unwrap();
        let (copy, f) = copy_over(&url, own);
        let repl = Replication::new(None, None, Some(Arc::clone(&f)));
        let look = || {
            let st = String::from_utf8(status(&copy, &repl).body).unwrap();
            let seq = copy.read().unwrap().change_seq();
            let mut text = crate::metrics::Text::new();
            repl.metrics(&mut text, seq);
            let text = text.finish();
            let metric: f64 = text
                .lines()
                .find_map(|l| l.strip_prefix("fennec_replica_lag_seconds "))
                .unwrap_or_else(|| panic!("no fennec_replica_lag_seconds in {text}"))
                .parse()
                .unwrap();
            (st, metric)
        };
        let ahead = || {
            let primary = db.read().unwrap().change_seq();
            primary.saturating_sub(copy.read().unwrap().change_seq())
        };
        // Each wait bounded, the event it waits for named.
        fn bound(what: &'static str) -> impl Fn(&str) {
            let deadline = Instant::now() + Duration::from_secs(60);
            move |seen: &str| assert!(Instant::now() < deadline, "{what}: {seen}")
        }
        // The image loaded slowly, the reads after it held.
        let load = Duration::from_millis(1_500);
        *lock(&f.image_held) = load;
        *lock(&f.reads) = (true, None);
        f.start("fennec-test-lag".into()).unwrap();
        let within = bound("the copy never took its image");
        loop {
            let (st, metric) = look();
            if field(&st, "images") >= 1 && st.contains("\"connected\":true") {
                let (read, at) = (lock(&f.state).lag.read, field(&st, "lag_ms"));
                let least = load.as_millis() as u64 - 300;
                assert!(
                    read >= least && at >= least as i64 && metric * 1000.0 >= least as f64,
                    "an image loaded in {load:?}, the hello left the lag {read} ms, the status \
                     read {at} ms and the metric {metric}: {st}"
                );
                break;
            }
            within(&st);
            std::thread::sleep(Duration::from_millis(10));
        }
        // Caught up to where its primary stood as the reads were let go,
        // which a primary writing on does not move: the two equal needed a
        // look between a write the copy took and the next the primary
        // made, the writer's 10 ms sleep less the copy's apply. Its lag
        // there is the newest write's age, under a second, the hello's
        // 1.5 s gone: the second the slow read below waits for is then a
        // write's own -- with the writes leaving the lag as the hello had
        // it, the slow read's first look found the hello's, and passed.
        *lock(&f.reads) = (false, None);
        let stood = db.read().unwrap().change_seq() as i64;
        let within = bound("the copy never caught up, its lag the newest write's");
        loop {
            let (st, metric) = look();
            if field(&st, "seq") >= stood
                && field(&st, "behind") == 0
                && field(&st, "lag_ms") < 1000
                && metric < 1.0
            {
                break;
            }
            within(&st);
            std::thread::sleep(Duration::from_millis(10));
        }

        // Held: nothing is read, the writes wait in the sockets, and past
        // `OVERDUE` the lag is the quiet's, counted from what the copy
        // holds -- the quiet less the time it took the last write it read
        // to come, under a second here. Held until its primary is 20 writes
        // ahead as well, however slow the writer's disk -- 19 of them in
        // the sockets at least, the newest maybe on its way to the disk:
        // the slow read below finds 10 ahead still for ten reads, 2.5 s of
        // its looks, where 4 s held left a writer of one write in 400 ms
        // under 10 to find.
        *lock(&f.reads) = (true, None);
        let within = bound("held, the copy's lag never read the quiet, 20 writes ahead");
        loop {
            let (st, metric) = look();
            let quiet = field(&st, "last_contact_ms");
            if quiet > OVERDUE.as_millis() as i64 + 1000 && ahead() >= 20 {
                let lag = field(&st, "lag_ms");
                assert!(
                    lag >= quiet - 1000 && metric * 1000.0 >= (quiet - 1000) as f64,
                    "held {quiet} ms, the copy's lag read {lag} ms, its metric {metric}: {st}"
                );
                assert!(field(&st, "behind") <= 1, "{st}");
                break;
            }
            within(&format!("{} writes ahead, {st}", ahead()));
            std::thread::sleep(Duration::from_millis(20));
        }

        // Read a write each 250 ms, behind the writes held: the copy hears
        // from its primary all along, its `behind` 0 -- the stream, keeping
        // up with its disk into the sockets, tells it nothing -- and each
        // write it reads seconds old, its primary 10 or more ahead still.
        *lock(&f.reads) = (false, Some(Duration::from_millis(250)));
        let within = bound("read slowly, the copy's lag never read the writes' age, 10 ahead");
        loop {
            let (st, metric) = look();
            let heard = field(&st, "last_contact_ms");
            if heard < 1000 && field(&st, "lag_ms") >= 1000 && metric >= 1.0 && ahead() >= 10 {
                assert!(
                    field(&st, "behind") <= 1,
                    "the stream told the copy of writes in its sockets: {st}"
                );
                break;
            }
            within(&format!("{} writes ahead, {st}", ahead()));
            std::thread::sleep(Duration::from_millis(20));
        }

        // Let go, the writes stopped: caught up, a keep-alive within `ALIVE`
        // finds the copy holding its primary's last write.
        *lock(&f.reads) = (false, None);
        stop.store(true, Ordering::SeqCst);
        writer.join().unwrap();
        let within = bound("caught up, the copy's lag stayed");
        loop {
            let (st, metric) = look();
            if ahead() == 0 && field(&st, "lag_ms") < 1000 && metric < 1.0 {
                break;
            }
            within(&st);
            std::thread::sleep(Duration::from_millis(20));
        }
        f.halt();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The primary's clock `t` ms into a run, and a copy's `skew` ms ahead
    /// of it -- behind, where less than 0.
    fn p_clock(t: u64) -> u64 {
        1_700_000_000_000 + t
    }

    fn c_clock(t: u64, skew: i64) -> u64 {
        (p_clock(t) as i64 + skew) as u64
    }

    /// The way across, ms, of a message that waited behind none.
    const ACROSS: u64 = 2;

    /// A copy's lag as its status reads it at `at`, its stream just heard,
    /// held to `truth` within the way across and some to spare.
    fn near(lag: &Lag, at: u64, truth: u64, what: &str) {
        let got = lag.at(at, Some(Duration::from_millis(1)));
        assert!(
            got.abs_diff(truth) <= 50,
            "{what}: the lag read {got} ms, {truth} ms the truth"
        );
    }

    /// The clocks are set side by side whichever is ahead, by an hour too:
    /// idle, the copy reads no lag, and writes read 3 s after their append
    /// read 3 s. With them taken as one clock -- as
    /// `a_lag_in_the_sockets_shows_in_the_copys_lag` has them, one machine's
    /// -- a copy 7 s ahead read every write 10 s old, and one behind read
    /// none.
    #[test]
    fn a_copys_lag_reads_the_writes_age_whichever_clock_is_ahead() {
        for skew in [-7_000i64, 0, 7_000, 3_600_000] {
            let c = |t| c_clock(t, skew);
            let what = format!("the copy's clock {skew} ms ahead");
            let mut lag = Lag::default();
            lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
            near(&lag, c(ACROSS), 0, &what);
            // Nothing to send: a keep-alive every `ALIVE`, waited for.
            for t in (2_000..20_000).step_by(2_000) {
                lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
                near(&lag, c(t + ACROSS), 0, &what);
            }
            // A write every 10 ms, each read 3 s after its append: a
            // backlog in the sockets.
            for (seq, t) in (20_000..80_000).step_by(10).enumerate() {
                lag.wrote(c(t + 3_000), p_clock(t), seq as u64 + 1);
                near(&lag, c(t + 3_000), 3_000, &what);
            }
        }
    }

    /// A lag lasting longer than any window over the stamps is read whole,
    /// a growing one too: from writes' stamps the clocks' difference was the
    /// least age over 10 to 20 minutes, so a steady 5 s read 0 from its
    /// 20th minute and a growing one only its growth over the window.
    #[test]
    fn a_lag_longer_than_any_window_is_read_whole() {
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        // Half an hour of a write a second, each 5 s old as it is read, then
        // half an hour of the lag growing a second a minute.
        for i in 1..=3_600u64 {
            let late = 5_000 + i.saturating_sub(1_800) * 1_000 / 60;
            lag.wrote(c(i * 1_000 + late), p_clock(i * 1_000), i);
            near(
                &lag,
                c(i * 1_000 + late),
                late,
                &format!("minute {}", i / 60),
            );
        }
    }

    /// A keep-alive that waited in the sockets behind writes is late by
    /// what they were, and sets no clock: a stream behind for minutes,
    /// whose primary pauses `ALIVE` between bursts, says it is caught up
    /// with a keep-alive the copy reads with the bursts' last write. Taken
    /// for the clocks' difference past a window, it would hide 2 s of the
    /// 4 s lag from there on, were it the floor alone; one a burst of
    /// minutes, the floor before stays beside it ([`Lag::stale`]), so
    /// `two_keep_alives_behind_writes_in_a_span_set_no_clock` holds the
    /// wait they are judged by.
    #[test]
    fn a_keep_alive_behind_writes_sets_no_clock() {
        let c = |t| c_clock(t, 7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        let (mut t, mut seq) = (0, 0);
        for _ in 0..3 {
            // Three minutes of a write each 100 ms, read 4 s late.
            for _ in 0..1_800 {
                (t, seq) = (t + 100, seq + 1);
                lag.wrote(c(t + 4_000), p_clock(t), seq);
                near(&lag, c(t + 4_000), 4_000, "behind");
            }
            // `ALIVE` with nothing to send, then the keep-alive, read just
            // after the last write: waited for no time.
            let said = t + 2_000;
            lag.alive(c(t + 4_000), p_clock(said), seq, seq, Duration::ZERO);
            near(&lag, c(t + 4_000), 2_000, "the keep-alive behind them");
            t = said;
        }
    }

    /// Two keep-alives queued behind writes within one span, after a busy
    /// spell past two, set no clock either: were they samples, the second
    /// would confirm the first and let the floor before go, and the two,
    /// as late as the writes they waited behind, would be the floor alone.
    /// A burst of 300 writes 100 ms apart, read 4 s late, a keep-alive said
    /// `ALIVE` after its last and read with it, 50 writes more and a second
    /// keep-alive so: with the copy's wait for each not looked at
    /// ([`UNQUEUED`]), the minute of writes after them, 4 s late, read 2 s.
    #[test]
    fn two_keep_alives_behind_writes_in_a_span_set_no_clock() {
        let c = |t| c_clock(t, 7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..20_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
        }
        let (mut t, mut seq) = (20_000, 0);
        for burst in [300, 50] {
            for _ in 0..burst {
                (t, seq) = (t + 100, seq + 1);
                lag.wrote(c(t + 4_000), p_clock(t), seq);
                near(&lag, c(t + 4_000), 4_000, "a burst");
            }
            let said = t + 2_000;
            lag.alive(c(t + 4_000), p_clock(said), seq, seq, Duration::ZERO);
            t = said;
        }
        for _ in 0..600 {
            (t, seq) = (t + 100, seq + 1);
            lag.wrote(c(t + 4_000), p_clock(t), seq);
            near(&lag, c(t + 4_000), 4_000, "after two queued keep-alives");
        }
    }

    /// One keep-alive after a busy spell past two spans is not the clocks'
    /// difference alone: the copy waited `UNQUEUED` for it, so it counts as
    /// waiting behind no write, yet it sat behind 4 s of them, its read
    /// held up 1.2 s besides -- the copy's thread stalled, or its segment
    /// sent again on a long way. With the floor before the spell let go at
    /// once, that keep-alive was the floor alone, and an hour of writes
    /// read 4 s late after it read 0, no keep-alive coming to set it right
    /// while the copy could not keep up.
    #[test]
    fn a_lone_keep_alive_after_a_busy_spell_hides_no_lag() {
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        let (mut t, mut seq) = (0, 0);
        while t < 40_000 {
            (t, seq) = (t + 10, seq + 1);
            lag.wrote(c(t + 4_000), p_clock(t), seq);
        }
        near(&lag, c(t + 4_000), 4_000, "40 s busy");
        let said = t + 2_000;
        let read = said + 4_000 + 1_200;
        lag.alive(
            c(read),
            p_clock(said),
            seq,
            seq,
            Duration::from_millis(1_200),
        );
        near(&lag, c(read), 5_200, "the keep-alive read late");
        let mut t = said;
        for _ in 0..36_000 {
            (t, seq) = (t + 100, seq + 1);
            lag.wrote(c(t + 4_000), p_clock(t), seq);
            near(&lag, c(t + 4_000), 4_000, "an hour busy after it");
        }
    }

    /// A connection's hello is not the clocks' difference alone where the
    /// copy has been connected before: one 800 ms late on its way, its
    /// stream busy behind for an hour after, read the 3 s lag as 2.2 s
    /// throughout, no keep-alive coming to set it right. The connection
    /// before's floor stays beside it until a keep-alive confirms it.
    #[test]
    fn a_late_hello_hides_no_lag_beside_the_connection_before() {
        const HOUR: u64 = 3_600_000;
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..20_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
        }
        // Cut off at 25 s, the primary idle; connected again, its hello
        // read 800 ms after it was said.
        let hello = 30_000;
        lag.connected(
            c(hello + 800 + ACROSS),
            p_clock(hello),
            c(hello + 800 + ACROSS),
            0,
            0,
            false,
        );
        let (mut t, mut seq) = (hello, 0);
        while t < hello + HOUR {
            (t, seq) = (t + 100, seq + 1);
            lag.wrote(c(t + 3_000), p_clock(t), seq);
            near(&lag, c(t + 3_000), 3_000, "an hour busy after a late hello");
        }
    }

    /// A keep-alive finding the copy short of its primary's disk says
    /// nothing of the writes before it, nor of the clocks: in P6's regime
    /// the stream, its flush blocked for seconds behind a copy reading
    /// slower than its primary wrote, says where its disk stands once
    /// `ALIVE` passes, and the copy, having read all that came, waited
    /// seconds for that keep-alive. Taken as caught up, it hid 2 of the
    /// 6 s the copy trailed by, and the writes it named, read as they came,
    /// hid as much.
    #[test]
    fn a_keep_alive_short_of_the_disk_hides_no_writes() {
        let c = |t| c_clock(t, 7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..20_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
        }
        // A write each 100 ms, read 4 s late.
        let (mut t, mut seq) = (20_000, 0);
        while t < 80_000 {
            (t, seq) = (t + 100, seq + 1);
            lag.wrote(c(t + 4_000), p_clock(t), seq);
        }
        near(&lag, c(t + 4_000), 4_000, "behind");
        // The stream blocks on its flush with write 600 the last sent, the
        // primary writing on; at 82 050 it says its disk holds 620, which
        // the copy, write 600 read at 84 000, waited 2 s for.
        let (last, said) = (seq, 82_050);
        lag.alive(c(86_000), p_clock(said), last + 20, last, 2 * UNQUEUED);
        near(&lag, c(86_000), 6_000, "the keep-alive short of the disk");
        // The 20 writes it named, read 10 ms apart: the last of them, the
        // copy is current as of the keep-alive.
        for j in 1..=20u64 {
            let (written, read) = (80_000 + j * 100, 86_000 + j * 10);
            lag.wrote(c(read), p_clock(written), last + j);
            let as_of = if j == 20 { said } else { written };
            near(&lag, c(read), read - as_of, "the writes it named");
        }
    }

    /// A clock stepped is followed once the stream has nothing to send,
    /// within two spans, or at the second keep-alive after a busy spell
    /// past them; at a reconnect at once where the primary's clock went
    /// forward, at the first keep-alive where it went back -- or at the
    /// second reconnect, where none comes
    /// (`a_clock_step_back_on_a_busy_primary_is_followed_at_the_second_reconnect`).
    /// A busy stream reads it as lag meanwhile, as the docs say.
    #[test]
    fn a_clock_step_is_followed_once_the_stream_is_idle_or_reconnects() {
        let c = |t| c_clock(t, 0);
        let back = |t: u64| match t >= 60_000 {
            true => p_clock(t) - 10_000,
            false => p_clock(t),
        };
        // Idle, the primary's clock stepped back 10 s a minute in: read as
        // lag at most for two spans, then not at all.
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..400_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), back(t), 0, 0, ALIVE);
            let got = lag.at(c(t + ACROSS), Some(Duration::from_millis(1)));
            assert!(got <= 10_050, "{t} ms in, the step read {got} ms");
            if t >= 60_000 + 2 * SKEW_SPAN_MS + 2_000 {
                near(&lag, c(t + ACROSS), 0, "two spans past the step");
            }
        }
        // Stepped forward: at once.
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..120_000).step_by(2_000) {
            let stamp = p_clock(t) + if t >= 60_000 { 10_000 } else { 0 };
            lag.alive(c(t + ACROSS), stamp, 0, 0, ALIVE);
            near(&lag, c(t + ACROSS), 0, "stepped forward");
        }
        // Busy, writes read 1 s late, the step read as lag until the second
        // keep-alive past the busy spell, and again until a reconnect: the
        // copy holding the writes stamped before it, the lag grows by the
        // step as the stamps after it come up to theirs.
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        let mut seq = 0;
        for t in (100..300_000).step_by(100) {
            seq += 1;
            lag.wrote(c(t + 1_000), back(t), seq);
            let late = match t {
                ..60_000 => 1_000,
                60_000..70_000 => t - 59_900 + 1_000,
                _ => 11_000,
            };
            near(&lag, c(t + 1_000), late, "busy");
        }
        lag.alive(c(302_000 + ACROSS), back(302_000), seq, seq, ALIVE);
        near(
            &lag,
            c(302_000 + ACROSS),
            10_000,
            "the first keep-alive after it, beside the floor before",
        );
        lag.alive(c(304_000 + ACROSS), back(304_000), seq, seq, ALIVE);
        near(
            &lag,
            c(304_000 + ACROSS),
            0,
            "the second keep-alive after it",
        );
        let forward = |t: u64| back(t) + 20_000;
        for t in (304_100..400_000).step_by(100) {
            seq += 1;
            lag.wrote(c(t + 1_000), forward(t), seq);
        }
        let hello = 400_000 + ACROSS;
        lag.connected(c(hello), forward(400_000), c(hello), seq, seq, false);
        near(&lag, c(hello), 0, "a reconnect, the clock gone forward");
        lag.wrote(c(401_000), forward(400_500), seq + 1);
        near(&lag, c(401_000), 500, "a write after a reconnect");
        // Connected again, the clock gone back 20 s: read as lag beside the
        // connection before's until a keep-alive confirms it.
        let hello = 410_000 + ACROSS;
        lag.connected(c(hello), back(410_000), c(hello), seq + 1, seq + 1, false);
        near(&lag, c(hello), 20_000, "a reconnect, the clock gone back");
        lag.alive(c(412_000 + ACROSS), back(412_000), seq + 1, seq + 1, ALIVE);
        near(
            &lag,
            c(412_000 + ACROSS),
            0,
            "the first keep-alive after it",
        );
    }

    /// A primary never `ALIVE` without a write sends no keep-alive, so a
    /// step of its clock back is followed by hellos alone: read as lag at
    /// the first reconnect after it, beside the floor before, and followed
    /// at the second, the two hellos each other's second sample. Written
    /// every 500 ms, its clock stepped back 10 s a minute in, the copy
    /// current throughout and connected again at 2, 3 and 4 minutes and an
    /// hour: with the floor before the step kept by a `least` at each hello,
    /// it read 10 s at every one, and `FennecReplicaLagging` fired on a copy
    /// that was current, only an idle `ALIVE` or the copy's restart setting
    /// it right.
    #[test]
    fn a_clock_step_back_on_a_busy_primary_is_followed_at_the_second_reconnect() {
        let c = |t| c_clock(t, -7_000);
        let back = |t: u64| match t >= 60_000 {
            true => p_clock(t) - 10_000,
            false => p_clock(t),
        };
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), back(0), c(ACROSS), 0, 0, false);
        let (mut t, mut seq) = (0, 0);
        for (n, hello) in [120_000, 180_000, 240_000, 3_600_000]
            .into_iter()
            .enumerate()
        {
            while t + 500 < hello {
                (t, seq) = (t + 500, seq + 1);
                lag.wrote(c(t + ACROSS), back(t), seq);
            }
            let at = c(hello + ACROSS);
            lag.connected(at, back(hello), at, seq, seq, false);
            match n {
                0 => near(
                    &lag,
                    at,
                    10_000,
                    "the first reconnect, beside the floor before",
                ),
                _ => near(&lag, at, 0, &format!("reconnect {} after the step", n + 1)),
            }
            t = hello;
        }
        (t, seq) = (t + 500, seq + 1);
        lag.wrote(c(t + ACROSS), back(t), seq);
        near(&lag, c(t + ACROSS), 0, "a write after the last reconnect");
    }

    /// A step back is followed at the second reconnect where the copy is
    /// behind at each, as where it is current: written every 500 ms, each
    /// write read 3 s late, the primary's clock stepped back ten minutes,
    /// the copy reads 3 s from the first write after its second reconnect.
    /// The stamp from before the step, kept as `current` by the `max`es
    /// after it, had the copy read 0 until the clock passed it again, ten
    /// minutes on -- 88 in fennec-sim's follow seed 165, a copy 1.6 s behind
    /// -- however often it connected; a hello or keep-alive stamped before
    /// it now says the clock went back.
    #[test]
    fn a_clock_step_back_is_followed_at_reconnects_that_find_the_copy_behind() {
        const LATE: u64 = 3_000;
        let c = |t| c_clock(t, -7_000);
        let back = |t: u64| match t >= 60_000 {
            true => p_clock(t) - 600_000,
            false => p_clock(t),
        };
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), back(0), c(ACROSS), 0, 0, false);
        let (mut hellos, mut held) = ([120_000, 180_000, 240_000].iter().peekable(), 0);
        for appended in (500..=300_000).step_by(500) {
            let read = appended + LATE;
            while let Some(&h) = hellos.next_if(|&&h| h + ACROSS < read) {
                // The disk holds every write appended by the hello, the
                // copy those it read before it.
                let at = c(h + ACROSS);
                lag.connected(at, back(h), at, h / 500, held, false);
            }
            held += 1;
            lag.wrote(c(read), back(appended), held);
            if appended > 180_000 {
                near(&lag, c(read), LATE, "past the second reconnect behind");
            }
        }
    }

    /// An image's hello is read as it comes, so the copy reads the image's
    /// load as lag, and the writes made meanwhile as old as they are: read
    /// once the image was loaded, the hello took its 30 s for the clocks'
    /// difference, and a copy 29.9 s behind read 0. Where the disk had
    /// gone on past the image, the hello's time is a guess the first write
    /// replaces.
    #[test]
    fn an_image_counts_the_time_it_took() {
        let c = |t| c_clock(t, 7_000);
        let mut lag = Lag::default();
        lag.connected(c(1_000 + ACROSS), p_clock(1_000), c(31_000), 10, 10, true);
        near(&lag, c(31_000), 30_000, "loaded");
        // Writes made as it loaded, read ten times faster than they came.
        for (seq, x) in (1_100..31_000).step_by(100).enumerate() {
            let read = 31_000 + (x - 1_000) / 10;
            lag.wrote(c(read), p_clock(x), 11 + seq as u64);
            near(&lag, c(read), read - x, "catching up");
        }
        // Pinned at 100 ms with write 1, written past it to 10 by the
        // hello at 1 s.
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        lag.connected(c(1_000 + ACROSS), p_clock(1_000), c(31_000), 10, 1, true);
        lag.wrote(c(31_010), p_clock(200), 2);
        near(&lag, c(31_010), 30_810, "the first write after the image");
    }

    /// A copy restarted an hour behind reads its writes' age from the
    /// first it reads -- the hello's time held as the copy's own, a copy an
    /// hour behind read 1 to 10 s -- and connected again still behind, the
    /// age of what it holds; and once it holds the write a hello said was
    /// its primary's last, the hello's time: its primary idle since, it
    /// read the newest write's hour until the next keep-alive.
    #[test]
    fn a_copy_behind_reads_its_writes_age_from_its_first_connection() {
        const HOUR: u64 = 3_600_000;
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        // Twenty writes behind, the first ten written 10 s apart an hour
        // before.
        lag.connected(
            c(HOUR + ACROSS),
            p_clock(HOUR),
            c(HOUR + ACROSS),
            20,
            0,
            false,
        );
        for i in 1..=10u64 {
            let (written, read) = (i * 10_000, HOUR + i * 1_000);
            lag.wrote(c(read), p_clock(written), i);
            near(&lag, c(read), read - written, "restarted an hour behind");
        }
        let hello = HOUR + 20_000;
        lag.connected(c(hello), p_clock(hello - ACROSS), c(hello), 20, 10, false);
        near(&lag, c(hello), hello - 100_000, "connected again behind");
        for i in 11..=19u64 {
            let (written, read) = (i * 10_000, hello + (i - 10) * 1_000);
            lag.wrote(c(read), p_clock(written), i);
            near(&lag, c(read), read - written, "short of the hello's last");
        }
        let read = hello + 10_000;
        lag.wrote(c(read), p_clock(200_000), 20);
        near(&lag, c(read), 10_000, "holding the hello's last write");
    }

    /// Writes read in one batch that reach the write a hello named as its
    /// disk's last, and go past it, leave the copy current as of the newest
    /// of them, later than the hello: taken as current as of the hello, a
    /// batch whose newest write was half a second old read a second.
    #[test]
    fn a_batch_past_the_write_a_hello_named_is_current_as_of_its_newest() {
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..20_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
        }
        // Cut off, ten writes made at 20.1 to 21 s, connected again at 30 s
        // short of them; writes 1 to 15, the last five made at 30.1 to
        // 30.5 s, read in one batch at 31 s.
        let hello = 30_000 + ACROSS;
        lag.connected(c(hello), p_clock(30_000), c(hello), 10, 0, false);
        lag.wrote(c(31_000), p_clock(30_500), 15);
        near(&lag, c(31_000), 500, "a batch past the hello's last write");
    }

    /// A copy restarted one write behind, its hello's time a guess, is
    /// current as of the hello once the first write it reads is that one:
    /// the guess replaced by the write's time, then the write the hello
    /// named counted. Counted before the guess was replaced, the write's
    /// own time, an hour old, was the copy's.
    #[test]
    fn the_first_write_reaching_a_guessed_hellos_last_is_current_as_of_the_hello() {
        const HOUR: u64 = 3_600_000;
        let c = |t| c_clock(t, -7_000);
        let mut lag = Lag::default();
        lag.connected(
            c(HOUR + ACROSS),
            p_clock(HOUR),
            c(HOUR + ACROSS),
            1,
            0,
            false,
        );
        lag.wrote(c(HOUR + 10), p_clock(5_000), 1);
        near(&lag, c(HOUR + 10), 10, "the one write it was behind, read");
    }

    /// A keep-alive finding the copy short of its primary's disk, said
    /// 600 ms after the last write the disk held, leaves the copy current
    /// as of it once the copy holds that write: with nothing kept of it,
    /// the copy was as old as that write, 600 ms more than it trailed.
    #[test]
    fn holding_a_short_keep_alives_last_write_counts_from_its_time() {
        let c = |t| c_clock(t, 7_000);
        let mut lag = Lag::default();
        lag.connected(c(ACROSS), p_clock(0), c(ACROSS), 0, 0, false);
        for t in (2_000..20_000).step_by(2_000) {
            lag.alive(c(t + ACROSS), p_clock(t), 0, 0, ALIVE);
        }
        let (mut t, mut seq) = (20_000, 0);
        while t < 30_000 {
            (t, seq) = (t + 100, seq + 1);
            lag.wrote(c(t + 4_000), p_clock(t), seq);
        }
        // Five more on disk by 30.5 s, the keep-alive said at 31.1 s.
        let said = t + 1_100;
        lag.alive(c(said + 4_000), p_clock(said), seq + 5, seq, 2 * UNQUEUED);
        for j in 1..=5u64 {
            lag.wrote(c(said + 4_000 + j * 10), p_clock(t + j * 100), seq + j);
        }
        let read = said + 4_050;
        near(
            &lag,
            c(read),
            read - said,
            "holding the keep-alive's last write",
        );
    }

    /// A halt as an image has arrived, or once it is loaded, is walked away
    /// from before the copy changes: the copy holds what it held, and the
    /// thread ends without the check, the load or the adoption it had left.
    /// Each look is held here by a halt come at that moment; without it the
    /// follower went on to adopt the image, and a promotion, a release
    /// under the tenant's slot and a node's shutdown waited for a check, a
    /// load and a rewrite of the whole image. A copy with a file as a
    /// server's has -- its image taken into `.taking` beside it, its follow
    /// record after it, synced -- keeps its file to the byte, nothing left
    /// beside it: without either look the image was renamed in.
    #[test]
    fn a_halt_as_an_image_arrives_or_is_loaded_takes_none_of_it() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-repl-halt-look-{}-{}",
            std::process::id(),
            // Not an `Instant`'s `Debug`, whose `:` Windows takes in no
            // file's name (`ERROR_DIRECTORY`, 267).
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for at in ["an image arrived", "an image loaded"] {
            for filed in [false, true] {
                let (image, seq) = two_rows();
                let done = Arc::new(AtomicBool::new(false));
                let _done = Done(Arc::clone(&done));
                let url = primary(answer(true, seq, &framed(b'I', &image)), held(done));
                let path = dir.join(format!("{}-{filed}.fennec", at.replace(' ', "-")));
                let (db, f) = match filed {
                    false => copy_of(&url),
                    true => copy_over(&url, fennec_core::fs::open(&path).unwrap()),
                };
                let before = filed.then(|| {
                    db.write().unwrap().sync().unwrap();
                    std::fs::read(&path).unwrap()
                });
                *lock(&f.halt_at) = Some(at);
                f.start("fennec-test-halt-look".into()).unwrap();
                let ended = ended_within(&f, SILENCE);
                assert!(
                    ended && f.images() == 0,
                    "{at}, a file {filed}: the follower took the image after its halt \
                     (ended {ended}, images {})",
                    f.images()
                );
                assert_eq!(db.read().unwrap().change_seq(), 0, "{at}");
                if let Some(before) = before {
                    assert!(
                        std::fs::read(&path).unwrap() == before,
                        "{at}: the copy's file changed"
                    );
                    let side = fennec_core::fs::beside(&path, "taking");
                    assert!(!side.exists(), "{at}: the image left beside the copy");
                }
                f.halt();
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A halt whose cut the read in flight misses -- on Windows, one begun
    /// after the cut -- ends at the primary's next byte, the read looking at
    /// the halt before each read of the socket ([`Watched`]): a primary
    /// sending a message a byte at a time, each within `SILENCE`, kept that
    /// read and the halt going for as long as it liked. The halt here is
    /// the flag alone, come after the look between messages, so the read
    /// in the message is all that can meet it, on every platform; without
    /// `Watched`'s look the follower reads on and this fails at its bound.
    #[test]
    fn a_halt_a_read_in_a_message_missed_ends_at_the_next_byte() {
        let done = Arc::new(AtomicBool::new(false));
        let _done = Done(Arc::clone(&done));
        let mut then = vec![b'W'];
        then.extend_from_slice(&(MESSAGE as u64).to_le_bytes());
        then.push(0);
        let dribble = Arc::clone(&done);
        let url = primary(answer(false, 0, &then), move |s| {
            while !dribble.load(Ordering::SeqCst) && s.write_all(&[0]).is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (_db, f) = copy_of(&url);
        *lock(&f.halt_at) = Some("in a message");
        f.start("fennec-test-halt-in-a-message".into()).unwrap();
        assert!(
            ended_within(&f, SILENCE),
            "the follower read on past its halt, the primary sending a byte every 20 ms"
        );
        f.halt();
    }

    /// A halt cuts the socket the session reads through, never a `dup` of
    /// it ([`Link`]): on Windows a duplicate is a `SOCKET` with Winsock
    /// state of its own, and a cut through the one a session took as it
    /// dialed is the reading given of the one failure of
    /// `a_halt_ends_a_follower_held_between_two_reads` (run 47526926985),
    /// the primary's side seeing no end in 20 s -- a reading no run had
    /// seen until [`what_a_cut_through_a_dials_duplicate_reaches`] printed
    /// what one reaches there: 2 of 158 refused, reaching nothing (its
    /// comment has the run). On Linux and macOS a `dup` shares the socket
    /// whole and cuts as well, so the handle itself is held here, on every
    /// platform: the one the halt is given is shared with the session's
    /// stream, not a handle of its own, and its shutdown answers Ok.
    #[test]
    fn a_halts_cut_is_the_sessions_own_socket() {
        let done = Arc::new(AtomicBool::new(false));
        let _done = Done(Arc::clone(&done));
        let url = primary(answer(false, 0, &[]), held(Arc::clone(&done)));
        let (_db, f) = copy_of(&url);
        let (said, hello) = std::sync::mpsc::channel();
        f.on_hello(Box::new(move |_| {
            let _ = said.send(());
        }));
        f.start("fennec-test-halt-own-socket".into()).unwrap();
        hello
            .recv_timeout(SILENCE)
            .expect("the stand-in primary never said hello");
        // Held as the stream is read: by the halt's slot, the session's
        // stream and its `Receiver`.
        let holders = lock(&f.conn).as_ref().map(Arc::strong_count);
        assert!(
            holders.is_some_and(|n| n > 1),
            "the halt was handed a socket of its own, not the session's: {holders:?} holder(s)"
        );
        f.halt();
        assert!(!f.running());
        assert_eq!(f.cut().as_deref(), Some("the shutdown answered Ok"));
    }

    /// What a cut reaches through a dial's own handle, and through a
    /// duplicate taken as the dial returns -- `halt`'s handle until
    /// 2026-12-05 ([`Link`]) -- over many dials, each as a session makes
    /// one: through `dial::connect_unless`, a byte out and one back through
    /// the dial's own handle, then the cut, between two reads, and the far
    /// side's read of the connection's end. Off Windows a `dup` shares the
    /// socket whole and both cut every time, held so. On Windows a
    /// duplicate is a `SOCKET` of its own (`WSADuplicateSocketW`), and the
    /// one failure of `a_halt_ends_a_follower_held_between_two_reads` (run
    /// 47526926985) was read as a cut through it that reached nothing -- a
    /// reading no run had seen before this test's first there: what its
    /// cuts answered and reached is printed (`windows (http)` runs this
    /// with `--nocapture`), and the dial's own handle is held to cut every
    /// time there too. That run, 47557610168, printed 2 of the 158 cuts
    /// through a duplicate refused with `WSAENOTCONN` (os error 10057), the
    /// far side reading no end in `SILENCE` and the connection alive -- cut
    /// again through the dial's own handle, it answered Ok and the far side
    /// read its end -- and 200 of 200 through the own handle reaching it:
    /// a rate seen once, no bound on it. A cut is
    /// given `SILENCE` to reach the far side, and a miss as long again
    /// after a cut through the own handle: the duplicate is let go after
    /// its second, the own handle's first ends the dials.
    #[test]
    fn what_a_cut_through_a_dials_duplicate_reaches() {
        use io::ErrorKind::{TimedOut, WouldBlock};
        const DIALS: usize = 200;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let never = AtomicBool::new(false);
        // A read's timeout: `WouldBlock` on Unix, `TimedOut` on Windows.
        let waited_out = |e: &io::Error| matches!(e.kind(), WouldBlock | TimedOut);
        // [own handle, duplicate]: dials, cuts answered Ok, ends read.
        let (mut dials, mut answered, mut reached) = ([0usize; 2], [0usize; 2], [0usize; 2]);
        let (mut refused, mut missed) = (Vec::new(), Vec::new());
        for i in 0..2 * DIALS {
            let k = i % 2;
            if k == 1 && missed.iter().filter(|(d, _)| *d).count() == 2 {
                continue;
            }
            dials[k] += 1;
            let dialed = crate::dial::connect_unless(&addr, CONNECT, &never).unwrap();
            let mut s = Link::new(dialed);
            // Taken as the dial returns, before the session's first write,
            // as the session took it.
            let dup = (k == 1).then(|| s.tcp().try_clone().unwrap());
            let (mut far, _) = listener.accept().unwrap();
            let mut byte = [0u8; 1];
            s.write_all(b"?").unwrap();
            far.read_exact(&mut byte).unwrap();
            far.write_all(b"!").unwrap();
            s.read_exact(&mut byte).unwrap();
            let said = match &dup {
                Some(d) => d.shutdown(Shutdown::Both),
                None => s.tcp().shutdown(Shutdown::Both),
            };
            match &said {
                Ok(()) => answered[k] += 1,
                Err(e) => refused.push((k == 1, e.to_string())),
            }
            far.set_read_timeout(Some(SILENCE)).unwrap();
            match far.read(&mut byte) {
                // Its FIN, or a reset: either is the connection's end.
                Ok(0) => reached[k] += 1,
                Err(e) if !waited_out(&e) => reached[k] += 1,
                read => {
                    // Cut again through the dial's own handle: whether there
                    // was a connection to cut.
                    let again = s.tcp().shutdown(Shutdown::Both);
                    let then = far.read(&mut byte);
                    missed.push((
                        k == 1,
                        format!(
                            "dial {i}: the cut answered {said:?} and the far side read {read:?} in \
                             {SILENCE:?}; cut again through the dial's own handle, it answered \
                             {again:?} and the far side read {then:?}"
                        ),
                    ));
                    // The own handle's first miss fails the test, which
                    // waits for no more: a miss costs `SILENCE` twice.
                    if k == 0 {
                        break;
                    }
                }
            }
        }
        eprintln!(
            "of {} cuts through a duplicate taken as the dial returned, {} answered Ok and {} \
             reached the far side; of {} through the dial's own handle, {} and {}; refused: \
             {refused:?}; missed: {missed:?}",
            dials[1], answered[1], reached[1], dials[0], answered[0], reached[0]
        );
        assert_eq!(
            (answered[0], reached[0]),
            (DIALS, DIALS),
            "a cut through the dial's own handle failed to cut: refused {refused:?}, missed \
             {missed:?}"
        );
        if cfg!(not(windows)) {
            assert_eq!(
                (answered[1], reached[1]),
                (DIALS, DIALS),
                "a `dup` shares the socket whole off Windows, and cuts as the socket does: \
                 refused {refused:?}, missed {missed:?}"
            );
        }
    }

    /// A file's sink in memory, as the fuzzer's `stream` target makes one:
    /// a rewrite's bytes kept and handed back as the file mapped.
    struct Remapped(Option<fennec_core::store::Base>);

    impl Sink for Remapped {
        fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }

        fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
            self.0 = Some(Arc::new(bytes.to_vec()));
            Ok(())
        }

        fn remapped(&mut self) -> Option<fennec_core::store::Base> {
            self.0.take()
        }
    }

    /// The `stream` target's reader, given a copy mapped as a server's, takes
    /// an image its hello promised as a follower does: adopted, the copy's
    /// stores pointed at the rewritten bytes, following -- `adopt`'s
    /// `repoint` and `rebind`, which no target reached before. An image of
    /// records without sums, as a primary sends one to a follower that does
    /// not ask for them, is adopted too: the target's seed of one, whose
    /// mutations pass `check_records` and reach the adoption.
    #[test]
    fn an_answers_image_is_adopted_by_a_mapped_copy() {
        let (image, seq) = two_rows();
        let plain = fennec_core::engine::plain_image(&image).unwrap();
        assert_ne!(plain, image);
        for image in [image, plain] {
            let bytes = answer(true, seq, &framed(b'I', &image));
            let mut copy = Database::with_sink(Box::new(Remapped(None)));
            let empty: fennec_core::store::Base = Arc::new(Database::new().snapshot());
            copy.load_mapped(empty).unwrap();
            let (n, end) = read_answer(&mut &bytes[..], Some(&mut copy));
            assert_eq!((n, end.kind()), (2, io::ErrorKind::UnexpectedEof), "{end}");
            assert_eq!((copy.change_seq(), copy.adoptions()), (seq, 1));
            assert!(copy.history().following);
            let q = fennec_ql::parse_one("get c count").unwrap();
            let r = fennec_core::json::response_to_string(&copy.query(&q, &[]).unwrap());
            assert!(r.contains(r#""count":2"#), "{r}");
        }
    }

    // ------------------------------------- the steps, without a socket

    /// Clocks a test moves by hand: `ms` the wall's milliseconds, and the
    /// monotonic moment that many past `base`.
    struct HandClocks {
        ms: Cell<u64>,
        base: Instant,
    }

    impl HandClocks {
        fn at(ms: u64) -> HandClocks {
            HandClocks {
                ms: Cell::new(ms),
                base: Instant::now(),
            }
        }
    }

    impl Clocks for HandClocks {
        fn at_ms(&self) -> u64 {
            self.ms.get()
        }
        fn moment(&self) -> Instant {
            self.base + Duration::from_millis(self.ms.get())
        }
    }

    /// A sink that keeps nothing and syncs at once.
    struct Nowhere;

    impl Sink for Nowhere {
        fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
        fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
    }

    /// A primary writing through a `Tee` (`Tee::new`) into a feed, its
    /// history forked, every write durable as it is flushed.
    fn teed() -> (Database, Arc<Feed>) {
        let feed = Feed::new(1 << 20);
        let mut db = Database::with_sink(Box::new(Tee::new(Box::new(Nowhere), Arc::clone(&feed))));
        feed.start(db.change_seq());
        db.fork(fresh_id()).unwrap();
        (db, feed)
    }

    /// `sql` run, on every platform: the module's `run` is 64-bit Unix's.
    fn exec(db: &mut Database, sql: &str) {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }

    fn durably(db: &mut Database, sql: &str) {
        exec(db, sql);
        if let Some(d) = db.flush().unwrap() {
            d().unwrap();
        }
    }

    fn hello_of(db: &Database, feed: &Feed, since: u64) -> Message {
        Message::Hello {
            image: false,
            seq: since,
            durable: feed.durable(),
            time_ms: 1_000,
            lineage: db.history().lineage.clone(),
        }
    }

    fn never() -> bool {
        false
    }

    /// A primary's stream and a copy's follower, each a step at a time with
    /// no socket and no clock but the test's: the primary's writes through
    /// `Tee::new` into its feed, the stream's turns over the feed, the
    /// copy's hello and writes through its steps -- the shape a simulation
    /// drives them in. A turn that finds nothing to send has a stream that
    /// lagged waited for again; it says where the disk stands once it has
    /// waited with nothing to send, and after a `W` only once `ALIVE` has
    /// passed by its clock with the disk ahead (`Turns::told`).
    #[test]
    fn a_stream_and_a_copy_take_their_steps_without_a_socket() {
        let (mut p, feed) = teed();
        durably(&mut p, "create collection c (x int)");
        durably(&mut p, "put c {x: 1}");
        let clocks = HandClocks::at(1_000);
        let (copy, f) = copy_of("http://127.0.0.1:9");
        let greeted = f.took_hello(hello_of(&p, &feed, 0), 0, &clocks).unwrap();
        assert!(!greeted.image);
        assert!(f.progress().0, "connected once its hello is taken");

        let key = 7;
        feed.sending(key, 0);
        let mut turns = Turns::new(key, 0, feed.epoch(), true, None, &clocks);
        let Turn::Writes {
            first,
            last,
            times,
            records,
        } = turns.turn(&feed, &clocks, never)
        else {
            panic!("the writes on disk first");
        };
        assert_eq!((first, last), (1, p.change_seq()));
        let mut force = false;
        let held = f
            .took_writes(first, &times, &records, &mut force, &clocks)
            .unwrap();
        assert_eq!(held, p.change_seq());
        assert_eq!(copy.read().unwrap().change_seq(), held);
        assert!(!force);
        turns.wrote(&feed, last);
        assert!(feed.sent_by(last, false), "the stream sent what it wrote");
        // Late for a write, it lags: no durable write waits for it until a
        // turn finds it has sent every write on disk (`Feed::sent`'s
        // `caught_up`, the one mark that lets it be waited for again).
        assert!(feed.sent_by(last + 1, true), "late, it is let lag");
        assert!(
            feed.sent_by(last + 1, false),
            "lagging, it is not waited for"
        );

        // Nothing more on disk: it waits, then says where the disk stands.
        assert!(matches!(
            turns.turn(&feed, &clocks, never),
            Turn::Wait(Wait::Write { after, .. }) if after == last
        ));
        let Turn::Alive(body) = turns.turn(&feed, &clocks, never) else {
            panic!("a keep-alive once a wait found nothing");
        };
        assert_eq!(body, u64s(&[last, last, 1_000]));
        turns.told(&clocks);
        f.took_alive(last, 1_000, held, clocks.moment(), &clocks);

        // Behind its disk after a `W`, it says so once `ALIVE` has passed.
        durably(&mut p, "put c {x: 2}");
        assert!(
            !feed.sent_by(p.change_seq(), false),
            "caught up since it lagged, it is waited for again"
        );
        let Turn::Writes { last, .. } = turns.turn(&feed, &clocks, never) else {
            panic!("the next write");
        };
        turns.wrote(&feed, last);
        durably(&mut p, "put c {x: 3}");
        clocks.ms.set(1_000 + ALIVE.as_millis() as u64 - 1);
        assert!(
            matches!(turns.turn(&feed, &clocks, never), Turn::Writes { .. }),
            "within ALIVE of the last keep-alive, the writes alone"
        );
        turns.wrote(&feed, p.change_seq());
        durably(&mut p, "put c {x: 4}");
        clocks.ms.set(1_000 + ALIVE.as_millis() as u64);
        let Turn::Alive(body) = turns.turn(&feed, &clocks, never) else {
            panic!("a keep-alive once ALIVE has passed, behind");
        };
        assert_eq!(
            body,
            u64s(&[p.change_seq(), p.change_seq(), clocks.at_ms()])
        );
        assert!(matches!(
            turns.turn(&feed, &clocks, || true),
            Turn::End(None)
        ));
    }

    /// A copy's steps refuse what is not theirs, and change nothing: a hello
    /// of another lineage than the copy was told, one to a copy that moved
    /// since it asked, and a first write that is not the next, which asks
    /// for an image.
    #[test]
    fn a_copys_steps_refuse_another_lineage_and_a_write_out_of_turn() {
        let (mut p, feed) = teed();
        durably(&mut p, "create collection c (x int)");
        let clocks = HandClocks::at(5);
        let (copy, f) = copy_of("http://127.0.0.1:9");
        let theirs = (p.history().lineage[0].0 >> 32) as u32;
        f.expect_lineage(Some(theirs.wrapping_add(1)));
        let e = f
            .took_hello(hello_of(&p, &feed, 0), 0, &clocks)
            .err()
            .expect("another lineage is refused");
        assert!(e.to_string().contains("of lineage"), "{e}");
        assert!(f.refused());
        assert!(!f.progress().0);
        assert!(copy.read().unwrap().history().lineage != p.history().lineage);

        f.expect_lineage(Some(theirs));
        assert!(f
            .took_hello(hello_of(&p, &feed, 0), 1, &clocks)
            .is_err_and(|e| e.to_string().contains("moved while")));
        f.took_hello(hello_of(&p, &feed, 0), 0, &clocks).unwrap();
        let mut force = false;
        let e = f
            .took_writes(2, &[5], &record(8), &mut force, &clocks)
            .unwrap_err();
        assert!(e.to_string().contains("sent write 2"), "{e}");
        assert!(force, "the copy asks for an image next");
        assert_eq!(copy.read().unwrap().change_seq(), 0);
    }

    /// An image goes out once the disk holds its change: the turn before
    /// the head waits for it, and ends past its deadline by the clock.
    #[test]
    fn an_image_waits_for_the_disk_by_its_clock() {
        let (mut p, feed) = teed();
        durably(&mut p, "create collection c (x int)");
        exec(&mut p, "put c {x: 1}");
        let (seq, epoch) = (p.change_seq(), feed.epoch());
        assert!(feed.durable() < seq);
        let clocks = HandClocks::at(0);
        let deadline = clocks.moment() + DURABLE_WAIT;
        assert!(matches!(
            image_waits(&feed, seq, epoch, deadline, &clocks),
            Some(Turn::Wait(Wait::Disk { after, .. })) if after == seq - 1
        ));
        clocks.ms.set(DURABLE_WAIT.as_millis() as u64 + 1);
        assert!(matches!(
            image_waits(&feed, seq, epoch, deadline, &clocks),
            Some(Turn::End(Some(_)))
        ));
        if let Some(d) = p.flush().unwrap() {
            d().unwrap();
        }
        assert!(image_waits(&feed, seq, epoch, deadline, &clocks).is_none());
    }

    /// A durable write's wait and a hook's, decided apart from their
    /// condvars: a stream keeping up is waited for until it has sent the
    /// write, one late is let lag and counted, and a hook waits for a
    /// standby alone, or none where there is none.
    #[test]
    fn a_writes_wait_for_its_streams_is_decided_by_sent_by() {
        let feed = Feed::new(1 << 20);
        feed.start(0);
        assert!(feed.sent_by(1, false), "no stream: nothing to wait for");
        assert!(feed.standby_sent_by(1), "no standby: nothing to wait for");
        feed.sending_standby(1, 0, true);
        assert!(!feed.sent_by(1, false));
        assert!(!feed.standby_sent_by(1));
        feed.sent(1, 1, false);
        assert!(feed.sent_by(1, false) && feed.standby_sent_by(1));
        assert!(!feed.sent_by(2, false));
        assert!(feed.sent_by(2, true), "late, it is let lag");
        assert_eq!(feed.waited_out(), 1);
        assert!(feed.sent_by(3, false), "a lagging stream is not waited for");
        assert!(
            !feed.standby_sent_by(3),
            "a hook waits for a lagging standby"
        );
    }

    /// A simulation's hooks (`--cfg fennec_sim`), run in the cfg's build of
    /// fennec-http by CI's `sim` job (`-- ::simulation::`): there the
    /// tests above that wait for a stream or a standby reach a wait that
    /// panics, as a simulation would.
    #[cfg(fennec_sim)]
    mod simulation {
        use super::*;
        use fennec_core::engine::Durability;

        /// A sink that keeps nothing and hands back what makes its writes
        /// durable, as a file's flush does under `--sync always`.
        struct Deferred;

        impl Sink for Deferred {
            fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
                Ok(())
            }
            fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
                Ok(())
            }
            fn flush(&mut self) -> fennec_core::error::Result<Option<Durability>> {
                Ok(Some(Box::new(|| Ok(()))))
            }
        }

        /// `sql` run on `db`, then what makes it durable.
        fn written(db: &mut Database, sql: &str) {
            exec(db, sql);
            db.flush().unwrap().expect("a durability to run")().unwrap();
        }

        /// A durable write's wait for its streams is the scheduler's: its
        /// durability returns at once, the write on disk, and hands over
        /// its feed and last write, which `Feed::sent_by` decides as the
        /// condvar's loop would -- held while a stream keeping up has not
        /// sent it, let go once it has or once it is late. A durability no
        /// answer waits on (`unwaited`, the syncer's) hands over nothing.
        #[test]
        fn a_durable_writes_wait_is_handed_to_the_scheduler() {
            let feed = Feed::new(1 << 20);
            let mut p =
                Database::with_sink(Box::new(Tee::new(Box::new(Deferred), Arc::clone(&feed))));
            feed.start(p.change_seq());
            written(&mut p, "create collection c (x int)");
            let [none] = &sim::take()[..] else {
                panic!("one write handed over");
            };
            assert!(none.sent(false), "no stream: nothing to wait for");

            feed.sending(7, p.change_seq());
            written(&mut p, "put c {x: 1}");
            let handed = sim::take();
            let [one] = &handed[..] else {
                panic!("one write handed over, not {}", handed.len());
            };
            assert!(Arc::ptr_eq(&one.feed, &feed));
            assert_eq!(one.upto, p.change_seq());
            assert_eq!(feed.durable(), one.upto, "on disk before it is handed");
            assert!(!one.sent(false), "its stream has not sent it");
            feed.sent(7, one.upto, true);
            assert!(one.sent(false));
            assert!(sim::take().is_empty(), "taken once");

            exec(&mut p, "put c {x: 2}");
            unwaited(p.flush().unwrap().expect("a durability to run")).unwrap();
            assert!(sim::take().is_empty(), "the syncer's waits for no stream");
            assert_eq!(feed.durable(), p.change_seq());

            written(&mut p, "put c {x: 3}");
            let [late] = &sim::take()[..] else {
                panic!("one write handed over");
            };
            assert!(!late.sent(false));
            assert!(late.sent(true), "late, its stream is let lag");
            assert_eq!(feed.waited_out(), 1);
        }

        /// A history's id is the run's draw where the thread was handed
        /// one: the same seed, the same ids, never 0; another thread, or
        /// this one once given back the system's, draws none of them.
        #[test]
        fn a_history_id_is_drawn_from_the_run() {
            let draw = |seed| {
                sim::ids(Some(seed));
                (0..8).map(|_| fresh_id()).collect::<Vec<u64>>()
            };
            let drawn = draw(17);
            assert_eq!(draw(17), drawn);
            assert!(drawn.iter().all(|&id| id != 0));
            let mut apart = drawn.clone();
            apart.sort_unstable();
            apart.dedup();
            assert_eq!(apart.len(), drawn.len());
            assert_ne!(draw(18)[0], drawn[0]);

            sim::ids(Some(17));
            let elsewhere = std::thread::spawn(fresh_id).join().unwrap();
            assert!(!drawn.contains(&elsewhere));
            sim::ids(None);
            assert!(!drawn.contains(&fresh_id()));
        }

        /// A write's time, a hello's and a copy's lag are read by the
        /// engine's clock, which a simulation hands the thread: a primary's
        /// writes go out stamped with the run's time, 0 before the epoch.
        #[test]
        fn a_writes_time_is_the_runs_clock() {
            fennec_core::time::sim::set(1_700_000_000_123, 0);
            assert_eq!(now_ms(), 1_700_000_000_123);
            assert_eq!(SystemClocks.at_ms(), 1_700_000_000_123);
            let (mut p, feed) = teed();
            durably(&mut p, "create collection c (x int)");
            durably(&mut p, "put c {x: 1}");
            let mut turns = Turns::new(1, 0, feed.epoch(), true, None, &SystemClocks);
            let Turn::Writes { times, .. } = turns.turn(&feed, &SystemClocks, never) else {
                panic!("the writes on disk first");
            };
            assert!(!times.is_empty());
            assert!(times.iter().all(|&t| t == 1_700_000_000_123), "{times:?}");
            fennec_core::time::sim::set(-1, 0);
            assert_eq!(now_ms(), 0, "before the epoch");
            fennec_core::time::sim::clear();
        }

        /// A simulation's stream opens as `send` judges it -- from the
        /// copy's place where the feed holds what follows it, an image
        /// where one is asked for -- its hello reads back as a follower
        /// reads it, and a stream stopped holds no durable write.
        #[test]
        fn a_streams_opening_is_sends_own() {
            let (mut p, feed) = teed();
            durably(&mut p, "create collection c (x int)");
            durably(&mut p, "put c {x: 1}");
            let (seq, history) = (p.change_seq(), p.history().current());
            let lineage = p.history().lineage.clone();
            let db = Arc::new(RwLock::new(p));
            let ask = |image| Asking {
                since: seq,
                history,
                image,
                alone: false,
            };
            let o = sim::open(&db, &feed, ask(false), true).unwrap();
            assert!(o.image.is_none() && o.seq == seq && o.tail.is_none());
            let o = sim::open(&db, &feed, ask(true), true).unwrap();
            let mut copy = Database::new();
            copy.load(o.image.as_ref().expect("an image asked for"))
                .unwrap();
            assert_eq!(copy.change_seq(), seq);
            assert!(sim::image_waits(&feed, &o, Instant::now(), &SystemClocks).is_none());
            let Message::Hello {
                image,
                seq: at,
                durable,
                lineage: theirs,
                ..
            } = sim::decode(b'H', sim::hello(&feed, &o)).unwrap()
            else {
                panic!("a hello");
            };
            assert!(image && at == seq && durable == seq && theirs == lineage);

            feed.sending_standby(9, 0, true);
            assert!(!feed.sent_by(seq, false));
            sim::stopped(&feed, 9);
            assert!(feed.sent_by(seq, false), "a stopped stream holds none");
        }

        /// The clocks a simulation hands the thread, as a server's steps
        /// read the system's.
        struct Handed;

        impl Clocks for Handed {
            fn at_ms(&self) -> u64 {
                now_ms()
            }
            fn moment(&self) -> Instant {
                fennec_core::time::instant()
            }
        }

        /// A copy's lag, once nothing has come past `OVERDUE`, is read by
        /// the run's monotonic clock: its contact a moment of it, which
        /// the system's would read as a time of its own.
        #[test]
        fn a_copys_lag_reads_the_runs_clock() {
            let (p, feed) = teed();
            fennec_core::time::sim::set(1_700_000_000_000, 1_000);
            let (_copy, f) = copy_of("http://127.0.0.1:9");
            let mut hello = hello_of(&p, &feed, 0);
            if let Message::Hello { time_ms, .. } = &mut hello {
                *time_ms = 1_700_000_000_000;
            }
            f.took_hello(hello, 0, &Handed).unwrap();
            assert!(f.lag_ms() < 1_000, "{}", f.lag_ms());
            fennec_core::time::sim::set(1_700_000_060_000, 61_000);
            assert!(f.lag_ms() >= 59_000, "{}", f.lag_ms());
            fennec_core::time::sim::clear();
        }

        /// A durable write's condvar wait is never reached: it panics,
        /// naming itself.
        #[test]
        #[should_panic(expected = "blocking wait, Feed::wait_sent:")]
        fn a_durable_writes_condvar_wait_panics() {
            let feed = Feed::new(1 << 20);
            feed.start(0);
            feed.sending(1, 0);
            feed.wait_sent(1, Duration::from_millis(50));
        }

        /// A hook's wait for a standby, likewise.
        #[test]
        #[should_panic(expected = "blocking wait, Feed::standby_sent:")]
        fn a_hooks_wait_for_a_standby_panics() {
            let feed = Feed::new(1 << 20);
            feed.start(0);
            feed.sending_standby(1, 0, true);
            feed.standby_sent(1, Duration::from_millis(50));
        }

        /// A stream's waits on its feed -- an image's for the disk before
        /// its head, the stream's for a write -- return at once where the
        /// disk holds what they wait for, and panic where they would block:
        /// here an image's change appended and not yet on disk.
        #[test]
        #[should_panic(expected = "blocking wait, Feed::wait:")]
        fn an_images_wait_for_the_disk_panics() {
            let (mut p, feed) = teed();
            durably(&mut p, "create collection c (x int)");
            let (on_disk, epoch) = (p.change_seq(), feed.epoch());
            let after = on_disk - 1;
            Wait::Disk { after, epoch }.on(&feed, never);
            Wait::Write { after, epoch }.on(&feed, never);
            exec(&mut p, "put c {x: 1}");
            assert_eq!(feed.durable(), on_disk);
            let after = on_disk;
            Wait::Disk { after, epoch }.on(&feed, never);
        }
    }
}
