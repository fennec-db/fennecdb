//! Subscription endpoint: `GET /<name>/changes` -- Server-Sent Events.
//!
//! **Why SSE and not WebSocket.** The stream is one way: the server pushes
//! changes, and the client already does its writes with ordinary
//! `POST`/`PATCH`/`DELETE`. For that, SSE is plain HTTP -- no handshake, no
//! framing, just a long-running response as far as proxies and intermediate
//! servers are concerned. It costs ~150 lines; WebSocket would need framing,
//! masking and ping/pong for the same job.
//!
//! **Why `fetch` rather than `EventSource`.** The browser's `EventSource`
//! cannot send headers, so it cannot carry `Authorization: Bearer`. The
//! client (`web/http.js`) therefore reads the stream with `fetch` +
//! `ReadableStream`; the wire format is still standard SSE and can be
//! watched with `curl`.
//!
//! ## Wire format
//! ```text
//! event: seed
//! data: {"seq":42,"rows":[{...}]}
//!
//! event: change
//! data: {"seq":43,"puts":[{...}],"dels":[7],"schema":false}
//!
//! : keepalive
//! ```
//!
//! `seed` means "this is the whole shape": the client replaces its local
//! copy. `change` is an incremental diff and **carries state**, not an
//! operation (see `fennec_core::changes`): re-applying it is harmless.
//!
//! A seed past [`SEED_PART`] bytes of rows comes in parts, each a `seed`
//! event of the same `seq`:
//!
//! ```text
//! event: seed
//! data: {"seq":42,"rows":[...],"more":true}
//!
//! event: seed
//! data: {"seq":42,"part":1,"rows":[...]}
//! ```
//!
//! A part without `part` begins the seed -- again, where parts of one came
//! before it -- and the one without `more` ends it: a client holds the
//! parts aside and lands the seed once the last came, so nothing reads a
//! shape half seeded.
//!
//! Every client reads an event to 128 MiB (fennec-abi's `ANSWER_MOST`) and
//! ends the stream past it, so no event is sent past it: changes whose
//! event would pass it go as a seed in parts of the change they reach
//! ([`Stream::change`]), which a client lands as one block, as it lands a
//! change. A seed's part is [`SEED_PART`] and a row; a row whose JSON alone
//! passes the figure is not sent, the stream ended at it with an `error`
//! naming the row and a wait ([`row_past`]).
//!
//! The last part of a seed names the history its `seq` is of after its
//! rows, `"history":"<term>-<id>"` as `Fennec-History` writes it, where that
//! is not the root's: `{"seq":42,"rows":[...],"history":"2-..."}`. The head
//! a client reads a part by and the end that says `more` are as they were.
//! A client resuming with `since=<cursor>` names it back -- after the
//! cursor, `since=<cursor>@<history>`, or in `Fennec-History` where it
//! sends no `Fennec-After`, whose history that header is -- and is seeded
//! again where the server no longer holds its cursor on it ([`resumes`]):
//! a server back from a power loss at an older change forks its history
//! there, its next writes numbered with changes the stream may already
//! have had.

use crate::access::{Mask, Scope, Stored, Who};
use crate::api;
use crate::http::Request;
use crate::replication::Clocks;
use crate::Config;
use fennec_core::changes::Hold;
use fennec_core::engine::{Lists, Written};
use fennec_core::prelude::*;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// The point that announces writes to waiting subscribers.
///
/// `fennec-core` knows no waiting primitive (there are no threads in WASM);
/// [`Watcher`] only says "the counter reached this point". The Condvar lives
/// here, on the server side.
///
/// Condvar instead of polling is about latency, not scale: a 50 ms polling
/// loop takes 20 read locks per second per subscriber and still adds 50 ms
/// of delay. Condvar zeroes both; a subscriber only wakes on a real write or
/// on the keep-alive timeout.
#[derive(Default)]
pub struct Hub {
    /// The counter, and the streams' waits on it ([`Hub::wait`]).
    mark: Mutex<Mark>,
    /// Number of live streams. Counted apart from normal requests:
    /// subscriptions are long lived, and sharing a single ceiling would let
    /// 100 subscribers close the server to ordinary requests.
    live: AtomicUsize,
    /// Set when the database behind the hub is going away (a tenant being
    /// deleted or moved). The open streams hold the database alive; they
    /// have to be told to let go, or a moved tenant's old copy would keep
    /// answering from a file that is no longer authoritative.
    closed: AtomicBool,
    /// Writes held until they can write (`Fennec-Wait`): woken here too.
    waits: crate::waits::Waits,
    /// Requests waiting here for a write their client made elsewhere
    /// (`Fennec-After`, [`Hub::reached`]): what a test waits on before it
    /// lets that write come.
    after_waiting: AtomicUsize,
    /// Those requests by the change each waits for, and a number of its
    /// own: a write wakes the ones whose change it reached
    /// ([`Hub::reach`]), and no other; anything else that may bring a
    /// change wakes them all ([`Hub::wake_all`]).
    reaching: Mutex<BTreeMap<(u64, u64), std::thread::Thread>>,
    reaching_next: AtomicU64,
    /// A test's look between wakes, in place of [`POLL`]: long, a wake
    /// missed is a request never answered in the test's time.
    #[cfg(test)]
    poll_ms: AtomicU64,
}

/// The change a hub's streams have been told of, and their waits for the
/// next.
#[derive(Default)]
struct Mark {
    seq: u64,
    /// Moved by every wake each waiting stream answers -- a write, a close,
    /// the shutdown -- and not by a stir: a stream's wait goes on through
    /// one for another stream of its group ([`Hub::wait`]).
    told: u64,
    /// The hub's streams, at most [`GROUP`] to a `Condvar`, filled in
    /// order and kept for the streams after.
    groups: Vec<Group>,
}

/// Streams that wait on one `Condvar`: a stir wakes its own group alone.
struct Group {
    cv: Arc<Bell>,
    /// Its streams ([`Member`]), and how many of them wait now: a group
    /// none waits in is not told.
    members: usize,
    waiting: usize,
}

/// A group's `Condvar`, in a module of its own: nothing else in this file
/// reaches the `Condvar`, so every wake of a group, from anywhere, is a
/// [`Bell::notify_all`]. A test counts a stir's wakes by its rings: a
/// count of every wait's return took the platform's wakes for the stir's
/// -- Windows' `Condvar` (`WaitOnAddress`) returns with nothing told, and
/// a Windows runner's stir "woke 96 of 64" -- and a count of what a group
/// was told missed a stir waking another group's `Condvar` directly
/// (docs/design/http.md, "Closed streams"). A release build holds the
/// `Condvar` alone.
mod bell {
    #[cfg(test)]
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::{Condvar, LockResult, MutexGuard, WaitTimeoutResult};
    use std::time::Duration;

    #[derive(Default)]
    pub(super) struct Bell {
        cv: Condvar,
        #[cfg(test)]
        pub(super) counts: Counts,
    }

    /// A bell's rings and its waits, each moved under the hub's lock, as
    /// every ring and wait of the hub's is: the times it rang, its waits
    /// now, those a ring reached and not back yet, and the waits back to a
    /// ring and back to none -- at their time, or woken by the platform.
    #[cfg(test)]
    #[derive(Default)]
    pub(super) struct Counts {
        pub(super) rung: AtomicUsize,
        waits: AtomicUsize,
        pub(super) owed: AtomicUsize,
        pub(super) woken: AtomicUsize,
        pub(super) unasked: AtomicUsize,
    }

    impl Bell {
        /// Wakes every stream waiting on it.
        pub(super) fn notify_all(&self) {
            #[cfg(test)]
            {
                let c = &self.counts;
                c.rung.fetch_add(1, SeqCst);
                c.owed.store(c.waits.load(SeqCst), SeqCst);
            }
            self.cv.notify_all();
        }

        /// [`Condvar::wait_timeout`]. In a test a wait that comes back with
        /// its bell rung since it began came back to a ring, any other to
        /// none: a stream holds the hub's lock but in its wait, so a wait a
        /// ring reached is counted to it however the platform woke it.
        pub(super) fn wait_timeout<'a, T>(
            &self,
            guard: MutexGuard<'a, T>,
            dur: Duration,
        ) -> LockResult<(MutexGuard<'a, T>, WaitTimeoutResult)> {
            #[cfg(test)]
            let rung = {
                self.counts.waits.fetch_add(1, SeqCst);
                self.counts.rung.load(SeqCst)
            };
            let back = self.cv.wait_timeout(guard, dur);
            #[cfg(test)]
            {
                let c = &self.counts;
                c.waits.fetch_sub(1, SeqCst);
                if c.rung.load(SeqCst) == rung {
                    c.unasked.fetch_add(1, SeqCst);
                } else {
                    c.owed.fetch_sub(1, SeqCst);
                    c.woken.fetch_add(1, SeqCst);
                }
            }
            back
        }

        /// Each wait on it woken, nothing rung: what Windows' `Condvar`
        /// may do of its own. A test's, and the one wake not counted.
        #[cfg(test)]
        pub(super) fn platform_wake(&self) {
            self.cv.notify_all();
        }
    }
}
use bell::Bell;

/// The streams a `Condvar` of a hub holds at most. A stream's client that
/// moves stirs its group: on one `Condvar` a hub of 1 000 streams woke all
/// of them at each of a wave's closes, each to a turn that found nothing --
/// 1.56 ms of a node's CPU a close, the median of 15 waves of 100. A write
/// tells each group one waits in. Groups of 1, 8 and 32 cost a close alike
/// (168, 162 and 190 us), and a write's fan-out to 1 000 streams 85.5, 72.1
/// and 69.8 ms of CPU: a `Condvar` a stream, a write made 1 000 calls
/// (docs/design/http.md, "Closed streams").
const GROUP: usize = 32;

/// How often a request waiting for a change looks again unwoken
/// ([`Hub::reached`]): a wake missed is answered this late, never lost.
const POLL: Duration = Duration::from_millis(100);

impl Watcher for Hub {
    /// Set, not raised: a replica that takes an image can land on a lower
    /// change than it held, and a mark left above it would wake every
    /// stream at once, forever. Notifications come under the database's
    /// write lock, so they arrive in the order the counter moved.
    fn notify(&self, seq: u64) {
        self.mark(seq);
        // A load, a compact, a maintenance: whatever a held write reads,
        // and an image a copy adopted, which may bring a waited-for change
        // of another history or land below it.
        self.wake_all();
        self.waits.wrote(None);
    }

    /// A block landed: held writes are woken by the collections it wrote
    /// alone, asked of the change ring only when some are held.
    fn landed(&self, db: &Database, before: u64) {
        let seq = db.change_seq();
        self.mark(seq);
        // On the committing thread: the request it answers asks, where its
        // lease lapsed before the answer, what it landed.
        crate::metrics::landed(seq);
        if self.waits.holds() {
            self.waits
                .wrote(db.changed_collections_since(before).as_deref());
        }
    }
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub::default())
    }

    /// The counter moved to `seq`: every stream looks, and the requests
    /// waiting for a change up to it.
    fn mark(&self, seq: u64) {
        let mut m = self.marked();
        m.seq = seq;
        m.tell();
        drop(m);
        self.reach(seq);
    }

    fn marked(&self) -> std::sync::MutexGuard<'_, Mark> {
        self.mark.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A place among the hub's groups for a stream that waits here: the
    /// first group with room, a new one where none has.
    fn join(&self) -> Member<'_> {
        let mut m = self.marked();
        let group = match m.groups.iter().position(|g| g.members < GROUP) {
            Some(g) => g,
            None => {
                m.groups.push(Group {
                    cv: Arc::default(),
                    members: 0,
                    waiting: 0,
                });
                m.groups.len() - 1
            }
        };
        let g = &mut m.groups[group];
        g.members += 1;
        Member {
            hub: self,
            group,
            cv: Arc::clone(&g.cv),
        }
    }

    /// Wakes the requests waiting for a change up to `upto`
    /// ([`Hub::reached`]); none waiting, a write pays one load. They waited
    /// on the streams' `Condvar`, every one woken by every write: a copy
    /// under `--sync always` applies a message a write, and 400 reads
    /// waiting on one applying under 200 a second took 1.75 to 1.81 of the
    /// process's CPU seconds a second against 0.05 with none, 0.09 woken at
    /// their change (`examples/after_waits.rs`). Each woken stays listed
    /// past every change, for what else may bring it ([`Hub::wake_all`]):
    /// one whose look finds the change on another history waits for an
    /// image, not for each write after.
    fn reach(&self, upto: u64) {
        if upto == u64::MAX {
            return self.wake_all();
        }
        if self.after_waiting.load(Ordering::SeqCst) == 0 {
            return;
        }
        let mut r = self.reaching.lock().unwrap_or_else(|e| e.into_inner());
        // Listed past every change, after each one waiting for a change:
        // the walk ends at the first it has not reached.
        while let Some(e) = r.first_entry() {
            if e.key().0 > upto {
                break;
            }
            let ((_, n), t) = e.remove_entry();
            t.unpark();
            r.insert((u64::MAX, n), t);
        }
    }

    /// Wakes every request waiting for a change, each left listed: an
    /// image, a load, a close, the one shutdown. Taken off the list, they
    /// were left to their polls, an image's and every later change's wake
    /// lost -- a read woken by an image and then by its change was served
    /// at its poll, 102 ms after the change.
    fn wake_all(&self) {
        if self.after_waiting.load(Ordering::SeqCst) == 0 {
            return;
        }
        let r = self.reaching.lock().unwrap_or_else(|e| e.into_inner());
        for t in r.values() {
            t.unpark();
        }
    }

    /// How long a waiting request parks before it looks again unwoken.
    fn poll(&self) -> Duration {
        #[cfg(test)]
        if let ms @ 1.. = self.poll_ms.load(Ordering::Relaxed) {
            return Duration::from_millis(ms);
        }
        POLL
    }

    /// Wakes every stream and every request waiting here to look again,
    /// the counter where it is: the one shutdown ending them
    /// ([`crate::conn::end_all`]).
    fn nudge(&self) {
        self.marked().tell();
        self.wake_all();
    }

    /// Wakes the streams of `group` -- one's client moved
    /// ([`crate::conn::watch`]) -- the counter where it is: that stream's
    /// wait ends and it looks at its client, the others' go on
    /// ([`Hub::wait`]). Waking the hub, each of a wave's closes woke all
    /// its streams to a turn that found nothing. On the watcher's thread,
    /// under its lock: it takes the hub's and tells one `Condvar`.
    fn stir(&self, group: usize) {
        let m = self.marked();
        if let Some(g) = m.groups.get(group).filter(|g| g.waiting > 0) {
            g.cv.notify_all();
        }
    }

    /// Waits until it sees a counter greater than `after`, a wake every
    /// stream answers ([`Mark::told`]), or `moved` -- the stream's client,
    /// watched ([`crate::conn::watch::Watch::flag`]), set before its waker
    /// takes the lock read here. A stir for another stream of its group
    /// wakes it to wait on. On timeout it returns as is -- the caller
    /// writes the keep-alive line.
    fn wait(&self, member: &Member, after: u64, timeout: Duration, moved: &AtomicBool) -> u64 {
        let mut m = self.marked();
        let told = m.told;
        let mut until = None;
        loop {
            if m.seq > after
                || m.told != told
                || self.is_closed()
                || crate::conn::ending()
                || moved.load(Ordering::SeqCst)
            {
                return m.seq;
            }
            let now = Instant::now();
            let left = match *until.get_or_insert_with(|| now.checked_add(timeout)) {
                Some(at) if now >= at => return m.seq,
                Some(at) => at - now,
                None => timeout,
            };
            m.groups[member.group].waiting += 1;
            m = member
                .cv
                .wait_timeout(m, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            m.groups[member.group].waiting -= 1;
        }
    }

    /// Waits until `look` says the database holds `change` -- or never
    /// will -- or `until`: whether it does. A replica's writes come through
    /// `landed` as they are applied, so a read sent with `Fennec-After`
    /// waits for the write its client made on the primary.
    pub(crate) fn reached(
        &self,
        change: u64,
        look: impl Fn() -> bool,
        until: std::time::Instant,
    ) -> bool {
        // Counted, and listed by its change, before its first look: a write
        // landing between a look and the park finds it listed, and the look
        // sees one before it.
        let _waiting = Counted::on(&self.after_waiting);
        let _listed = Reaching::on(self, change);
        loop {
            if look() {
                return true;
            }
            let now = std::time::Instant::now();
            if now >= until || self.is_closed() {
                return false;
            }
            // Woken by the write that reaches `change`, by anything that
            // may bring it otherwise -- an image, a load -- or at its poll
            // besides. Listed on past its change, one whose look found the
            // change on another history is woken by an image alone. The one
            // shutdown wakes it, and it looks again at once, as a stream
            // does.
            if !crate::conn::ending() {
                std::thread::park_timeout((until - now).min(self.poll()));
            }
        }
    }

    /// How many requests wait here now for a write they were sent after
    /// (`Fennec-After`) -- reads, subscriptions and `/_changes` alike.
    pub fn after_waiting(&self) -> usize {
        self.after_waiting.load(Ordering::SeqCst)
    }

    /// Ends every stream on this hub: each one writes an `error` event and
    /// closes, and a client reconnecting lands wherever the tenant is now.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.marked().tell();
        self.wake_all();
        self.waits.close();
    }

    /// Takes subscriptions again after a `close` whose reason fell through:
    /// a tenant delete that gave up with 409 keeps the tenant.
    pub fn reopen(&self) {
        self.closed.store(false, Ordering::SeqCst);
        self.waits.reopen();
    }

    /// The writes held here until they can write.
    pub fn waits(&self) -> &crate::waits::Waits {
        &self.waits
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// Reserves a stream slot; `None` when the ceiling is full.
    fn reserve(&self, max: usize) -> Option<StreamSlot<'_>> {
        let n = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        if max > 0 && n > max {
            self.live.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(StreamSlot(self))
    }
}

/// A request listed as waiting for a change ([`Hub::reached`]), and
/// unlisted as it drops: under its change, or past every change once one
/// reached it ([`Hub::reach`]).
struct Reaching<'a>(&'a Hub, (u64, u64));

impl<'a> Reaching<'a> {
    fn on(hub: &'a Hub, change: u64) -> Reaching<'a> {
        let key = (change, hub.reaching_next.fetch_add(1, Ordering::Relaxed));
        hub.reaching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, std::thread::current());
        Reaching(hub, key)
    }
}

impl Drop for Reaching<'_> {
    fn drop(&mut self) {
        let mut r = self.0.reaching.lock().unwrap_or_else(|e| e.into_inner());
        if r.remove(&self.1).is_none() {
            r.remove(&(u64::MAX, self.1 .1));
        }
    }
}

/// One more on a count for as long as it lives.
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    fn on(count: &'a AtomicUsize) -> Counted<'a> {
        count.fetch_add(1, Ordering::SeqCst);
        Counted(count)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct StreamSlot<'a>(&'a Hub);
impl Drop for StreamSlot<'_> {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Mark {
    /// Every waiting stream told to look: one call a group one waits in.
    fn tell(&mut self) {
        self.told = self.told.wrapping_add(1);
        for g in self.groups.iter().filter(|g| g.waiting > 0) {
            g.cv.notify_all();
        }
    }
}

/// A stream's place in a group of its hub ([`Hub::join`]), given back as
/// it drops.
struct Member<'a> {
    hub: &'a Hub,
    group: usize,
    cv: Arc<Bell>,
}

impl Drop for Member<'_> {
    fn drop(&mut self) {
        self.hub.marked().groups[self.group].members -= 1;
    }
}

/// Serves a subscription request and **consumes the connection**.
///
/// It is separate from the normal response path because of
/// `Content-Length`: an ordinary response knows its body and writes it in
/// one go, while a stream is a body with no end.
///
/// This is the stream's thread: its socket, its slots and its waits. What
/// it sends is the step's ([`Opened`], [`Stream`]), which a simulation
/// takes too, on clocks and a network of its own.
///
/// `connection` is the connection's place under `--max-connections` where
/// the stream is counted apart, under `--http-max-streams` alone -- a
/// file's server's: given back here once the stream's own place is taken,
/// by its drop. Held by value, it goes back once whichever way this ends,
/// a refusal's return or a panic's unwinding too, and always before the
/// socket closes, which the caller holds. `None` keeps the place where it
/// is: a tenant's stream is one of the node's `--max-connections`, and so
/// is a stream no ceiling of its own bounds (`--http-max-streams 0`).
///
/// `ceiling` is the subscriptions the database's hub holds at most, 0 for
/// none: `--http-max-streams`, or none for a tenant whose quota of streams
/// holds it (`serve_connection`).
#[allow(clippy::too_many_arguments)]
pub fn serve(
    out: &mut &crate::conn::Conn,
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    hub: &Arc<Hub>,
    req: &Request,
    who: &Who,
    connection: Option<crate::accept::Slot>,
    ceiling: usize,
) {
    // Said as every 503 says it, to come back in a second: the sync reads
    // the wait from the body, where plain text left it at its own backoff.
    let Some(_slot) = hub.reserve(ceiling) else {
        let refused = crate::http::Response::retry_after(503, "too many subscriptions", 1);
        let _ = crate::cors(refused, cfg).write(out, false, false);
        return;
    };
    // Counted apart from here, under `--http-max-streams` alone: held both
    // ways, a default server's 64 subscribers took 64 of its 100
    // connections, and a primary's 32 workers and its replica's stream left
    // three for every other client, each past them refused 503.
    drop(connection);

    // Sent after a write its client made elsewhere (`Fennec-After`), a
    // stream waits for it here as a read does ([`crate::after`]): served
    // from a copy that has not caught up, its seed was from before the
    // client's own write -- a read replica a router sent it to, or one
    // left on the branch a failover abandoned. After its token and its
    // slots, so a refused one waits for nothing and one past the ceiling
    // is told so at once; before the shape is read, since a collection
    // the client made may not be here yet; before the head, so a 504
    // says where the copy stands and a router sends the stream home. A
    // stream resumed with `since` waits the same way, the header being
    // the client's position and `since` only its cursor.
    if req.header("fennec-after").is_some() {
        // The stream's own slot, taken above, holds the wait.
        if let Some(refused) = crate::after(req, db, hub, || Ok(None)) {
            let _ = crate::cors(refused, cfg).write(out, false, false);
            return;
        }
    }

    // A scoped token's subscription is held to `--request-max-rows` from
    // its rules' reads to its seed's end, as a request is
    // (`crate::examined`); a seed past it is told in its `error` event.
    // Each turn after is held to it again ([`Stream::turn`]).
    let rows = crate::examined(cfg, who);
    let opened = match Opened::open(db, req, who) {
        Ok(o) => o,
        Err(refused) => {
            let _ = crate::cors(refused, cfg).write(out, false, false);
            return;
        }
    };

    // The stream is one gzip member where the client takes gzip, each event
    // a piece of it its client reads whole as it comes.
    let gz = cfg.gzip.filter(|_| crate::gzip::wanted(req, cfg));
    let Ok(stream) = write_head(out, cfg, opened.at, gz.is_some()) else {
        return;
    };
    // A client stalled during the stream must not hold the thread forever:
    // the write timeout returns an error and the loop exits.
    let _ = out.set_write_timeout(Some(cfg.stream_write_timeout));
    let conn: &crate::conn::Conn = out;
    let out = &mut Events {
        conn,
        gz: stream.zip(gz),
        broken: false,
    };
    let Some(mut stream) = opened.start(db, out, &ServerClocks) else {
        return;
    };
    drop(rows);
    // The one shutdown wakes the stream to end it, its end over TLS a
    // `close_notify` its client reads as the end it is.
    conn.on_ending({
        let hub = Arc::clone(hub);
        move || hub.nudge()
    });
    // Its client watched as it waits: a stream closed is let go as it
    // closes, its thread and its places with it -- found at its next
    // write, one with nothing to send held its tenant's quota of streams
    // till its keep-alive line, 20 s on, and through a router 61 s
    // (examples/collab, gap 21). Dropped before the socket closes, which
    // the caller holds. Over TLS the session is looked at first: a
    // `close_notify` taken in with the request is in it, and the socket
    // shows nothing more a `poll` would wake at (`Answer::relay` looks
    // first too).
    if conn.is_tls() && matches!(conn.peer(), Ok(crate::conn::Peer::Ended) | Err(_)) {
        return;
    }
    // Its wait in a group of the hub, which its client's move stirs.
    let member = hub.join();
    let watch = crate::conn::watch::Watch::on(conn.socket(), {
        let (hub, group) = (Arc::clone(hub), member.group);
        move || hub.stir(group)
    });
    loop {
        match stream.turn(db, cfg, hub, out, &ServerClocks, crate::conn::ending) {
            Turn::Wait { after, timeout } => {
                hub.wait(&member, after, timeout, watch.flag());
                if watch.moved() {
                    // Looked at without waiting, on this thread: its end
                    // or its reset ends the stream; bytes of a next
                    // request -- a client there -- leave it watched no
                    // more, its end found at a write as before; records
                    // with no plaintext are taken in, and it is watched
                    // again.
                    match conn.peer() {
                        Ok(crate::conn::Peer::Quiet) => watch.again(),
                        Ok(crate::conn::Peer::Sent) => {}
                        Ok(crate::conn::Peer::Ended) | Err(_) => return,
                    }
                }
            }
            Turn::End => return,
        }
    }
}

/// Where a stream's events go ([`Opened::start`], [`Stream::turn`]): a
/// server's socket, its gzip member around them where its client takes
/// gzip ([`Events`]), or a simulation's network. An event, a seed's part
/// and the keep-alive's comment are each one `send`, whole, as it was
/// written to the socket: a seed's part is sent as it fills, the next page
/// read after it, so no stream holds a seed whole -- which a step handing
/// back its events, rather than sending each, would have.
#[doc(hidden)]
pub trait Out {
    /// `bytes` out and flushed. An error ends the stream: its client went.
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()>;
}

/// The bytes a stream sent, in order: a simulation's or a test's stream.
impl Out for Vec<u8> {
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

/// A server's clocks, as its streams read them: the wall clock through
/// [`now_ms`], out of line, and `Instant::now()`.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ServerClocks;

impl Clocks for ServerClocks {
    #[inline(always)]
    fn at_ms(&self) -> u64 {
        now_ms()
    }
    #[inline(always)]
    fn moment(&self) -> Instant {
        Instant::now()
    }
}

/// Whether a stream resumed at change `since` goes on from it: the history
/// its request names, as the stream's seed named it (`Part`), holds that
/// change as it was ([`History::holds`]). A server that came back from a
/// power loss at an older change forked its history there
/// (`Database::fork_if_unclean`), and numbered its next writes with
/// changes its streams may already have had: resumed from the ring past
/// such a cursor, a stream was never told of them. Named after the cursor,
/// `since=<seq>@<history>`, or in `Fennec-History` beside no
/// `Fennec-After` -- beside one, the header names that change's history:
/// Go's and .NET's clients send both on a stream near, and name the
/// cursor's after it. Named by neither, the cursor is the root's, held up
/// to where the first history forked -- a client from before, or of a
/// server that never forked, resumes as it did. One the server cannot
/// read names nothing it holds.
///
/// [`History::holds`]: fennec_core::history::History::holds
fn resumes(db: &Database, req: &Request, since: u64) -> bool {
    let after = req.query.iter().rev().find(|(k, _)| k == "since");
    let named = match after.and_then(|(_, v)| v.split_once('@')) {
        Some((_, h)) => Some(h),
        None if req.header("fennec-after").is_none() => req.header("fennec-history"),
        None => None,
    };
    let id = match named.map(crate::http::parse_history) {
        Some(Some(f)) => f.id.get(),
        Some(None) => return false,
        None => 0,
    };
    db.history().holds(id, since, db.change_seq())
}

/// A subscription read off its request, before its head: its shape, as
/// its token holds it, and where the database stood as it was read
/// ([`Opened::open`]). [`Opened::start`] seeds it, or resumes it at its
/// `since`, and hands back the [`Stream`] whose turns follow.
#[doc(hidden)]
pub struct Opened {
    sub: api::Subscription,
    quiet: bool,
    view: Option<View>,
    reach: Option<Reach>,
    seen: Option<Seen>,
    /// When the token's `exp` passes, ms.
    expires: Option<u64>,
    /// A scoped token's: each turn held to `--request-max-rows`.
    scoped: bool,
    at: crate::At,
    /// The images the database had adopted as `since` was judged, under
    /// the same lock: a resumed stream stands there. Read again as the
    /// stream starts, under a lock of its own, an image adopted between
    /// the two -- landing at the very change its cursor names, where the
    /// ring shows nothing -- was counted as one the stream had been sent,
    /// and the rows it replaced were never told.
    adopted: u64,
    /// The request named a cursor (`since`): a seed is one it could not
    /// resume from ([`Seeded::Resume`]).
    asked: bool,
}

/// A stream once its head and its seed went out ([`Opened::start`]):
/// everything its turns decide by, between two of them. Each turn
/// ([`Stream::turn`]) looks, sends what it found, tells the rows past
/// their time and the keep-alive, and says how long its caller waits for a
/// change before the next; the waits and the socket are its caller's.
#[doc(hidden)]
pub struct Stream {
    sub: api::Subscription,
    quiet: bool,
    view: Option<View>,
    reach: Option<Reach>,
    seen: Option<Seen>,
    expires: Option<u64>,
    scoped: bool,
    /// The stream's long `in` lists as its last look bound them -- an inner
    /// `get`'s answer, kept from one look to the next ([`Lists`]) -- where
    /// its filter reads another collection ([`Reach`]) and holds one, made
    /// as its seed answers them. A plain stream's look evaluates its filter
    /// a row at a time, a long list written in too, as it did.
    lists: Option<Lists>,
    expiry: Option<Expiry>,
    /// The images the database had adopted where the stream stands
    /// (`Database::adoptions`): one adopted since replaced what it was
    /// sent, possibly at the very change its cursor names, where the ring
    /// shows nothing, and it is seeded again.
    adopted: u64,
    /// The change ring held back to the seed's change until the first look
    /// after it ([`seed`]), and to a pinned look's until the next
    /// ([`look`]).
    held: Option<Hold>,
    cursor: u64,
    /// The last write to the client, which the keep-alive is counted from,
    /// and whether a round wrote since: stamped as the round waits, the
    /// clock read once a round.
    wrote: Instant,
    sent: bool,
}

/// What a stream's caller does after a turn ([`Stream::turn`]).
#[doc(hidden)]
pub enum Turn {
    /// Wait for a change past `after`, or `timeout`, then turn again.
    Wait { after: u64, timeout: Duration },
    /// The stream is over, its last event, where it has one, sent.
    End,
}

impl Opened {
    /// The subscription `req` asks for, as `who` may hold it, read under
    /// one read lock with where the database stands; the refusal, whole,
    /// where it is refused.
    ///
    /// Inlined into its caller, as `start` is: called, each built its
    /// answer apart and the caller copied it in, a `memcpy` a stream's
    /// start the thread before the split did not make (callgrind, a seed's
    /// stream: 84 201 calls against 84 200).
    #[inline(always)]
    pub fn open(
        db: &Arc<RwLock<Database>>,
        req: &Request,
        who: &Who,
    ) -> std::result::Result<Opened, crate::http::Response> {
        // Parsing needs the schema, and the schema needs a read lock. The
        // lock is released immediately: held for the whole stream it would
        // stop all writes.
        //
        // A scoped stream of a shape that holds nothing -- `where=false`,
        // which `FennecHttp.live` opens to learn that what its query reads
        // was written -- is told of the writes to rows its token may read,
        // and of nothing else: it follows the token's own filter, its ids
        // kept here and never sent, and a write to one of them, or one of
        // them leaving, is a change holding no rows. ANDed with the token's
        // filter, the shape matched no row, a scoped stream hears only of
        // rows it was sent, and such a live query never ran again; told of
        // every write, it would hand the token the moments of other users'
        // writes.
        //
        // A token whose read rules name fields is held to them as a read is
        // (`Scope::shaped`): the shape's terms over a field a row may not
        // show asked only where it does, and each row sent with the fields
        // of the rules admitting it (`mask`).
        //
        // A token whose rules read other collections has them bound under
        // each look's lock ([`Reach`]), from the shape as the subscriber
        // sent it; an inner `get` of the shape, the token's or anyone's, is
        // answered there too, as the list it then is.
        //
        // Where the database stands is read under the same lock, for the
        // head (`Fennec-Seq`, `Fennec-History`): a client running reads of
        // its own after the changes the stream names -- near, on a read
        // replica, while the stream stays home -- sends them after that
        // history, which a seq alone does not name across a failover. Read
        // here, it costs the stream no lock of its own.
        //
        // A stream resumed at `since` goes on from it only where the
        // history the request names still holds that change, judged under
        // the same lock ([`resumes`]); else it is seeded as a new one is.
        let (sub, at, adopted, asked) = {
            let guard = crate::held::read(db);
            let (at, adopted) = (crate::At::of(&guard), guard.adoptions());
            let mut asked = false;
            let sub = api::subscription(&guard, req).and_then(|mut sub| {
                asked = sub.since.is_some();
                if sub.since.is_some_and(|n| !resumes(&guard, req, n)) {
                    sub.since = None;
                }
                let mut quiet = false;
                let mut view = None;
                let mut own = None;
                let mut withheld = false;
                let mut stored = false;
                let sent = api::seed_select(&sub);
                if let Who::Scoped(scope) = who {
                    quiet = matches!(sub.filter, Some(Expr::Lit(Value::Bool(false))));
                    let shape = if quiet { None } else { sub.filter.take() };
                    withheld = scope.withholds(&sub.collection);
                    // A shape that holds nothing reads its rows' ids alone.
                    // Where its token may be withheld a field, each is
                    // digested as the token is shown it off its stored
                    // bytes as it is read, and never sent, so a write to a
                    // withheld field alone wakes no live query (`Seen`).
                    // Its list, which no row is sent by, is held to the
                    // token's rules all the same: let go of unasked, one
                    // naming a field they withhold was a stream, and one the
                    // collection lacks refused.
                    if quiet {
                        let shows = scope.shows_in(&[&sub.collection]);
                        let mut list = sub.project.iter().flatten();
                        list.try_for_each(|f| shows(0, f))?;
                        sub.project = Some(vec!["id".to_string()]);
                        stored = withheld;
                    }
                    if who.reaches_out() {
                        own = Some((shape.clone(), sub.project.clone()));
                    }
                    let (shape, mask) = scope.shaped(&sub.collection, shape, &mut sub.project)?;
                    view = Some(View {
                        scope: Arc::clone(scope),
                        mask,
                        stored: stored.then(|| Stored::new(&sub.collection)),
                    });
                    sub.filter = scope.subscribed(&sub.collection, shape)?;
                }
                // The shape as it was sent, once the token's rules let it
                // through (`Database::kinds_held`).
                guard.kinds_held(&Statement::Select(sent), &[])?;
                let reach = Reach::of(who, &sub, own, stored);
                let digests = match (withheld, stored) {
                    (false, _) => Digests::Off,
                    (true, false) => Digests::Sent,
                    (true, true) => Digests::Stamped,
                };
                Ok((sub, quiet, view, reach, digests))
            });
            (sub, at, adopted, asked)
        };
        let (sub, quiet, view, reach, digests) = match sub {
            Ok(s) => s,
            Err(e) => {
                // Over a collection the token is granted nothing on, the
                // shape read against its schema told nothing of it.
                let e = crate::path_refusal(who, req).unwrap_or(e);
                // The answer `/query` gives the same refusal, whole: the
                // message alone in the body, its class in the status, and
                // every header it carries -- `Retry-After`, a quota's
                // `Fennec-Quota`. `Display`'s `denied: ` and `query error: `
                // made a stream's 403 and 400 read apart from every other
                // route's, and a head of its own told only the wait.
                return Err(crate::error_response(&e));
            }
        };
        // A scoped subscriber is told of a row leaving only if it was sent
        // the row. The shape's rule -- a changed id that does not match is
        // a deletion -- would otherwise hand every user the ids everyone
        // else writes. It costs the ids of the rows sent; an unscoped
        // subscription keeps the rule and holds nothing -- but one whose
        // shape reads another collection ([`Reach`]), whose rows come and
        // go with no write to them ([`enter_and_leave`]), which only the
        // rows it was sent can tell.
        //
        // Where a read rule of the token's names the fields it shows, each
        // id keeps a digest of the row as it was sent, and a row written
        // again that shows the same is not sent: a write to a field the
        // token does not see would otherwise tell it when that field
        // changed, which a scoped poll's content tag (`same_answer`) keeps
        // from it as well. Asked of the rules, not of the mask: a `select`
        // naming shown fields alone leaves no column to mask, and digests
        // kept only where a mask was sent every write to a row it read --
        // a keeper's board told which hex another kindled, its `heat`
        // withheld (docs/design/access.md#field-lists).
        let seen = (who.scope().is_some() || reach.is_some()).then(|| Seen {
            ids: Default::default(),
            digests,
            buf: Vec::new(),
        });
        // A token is checked as the stream opens, and a stream is held for
        // as long as its client stays: past the token's `exp` it is ended,
        // as the token's next request would be refused. Kept open, it went
        // on delivering what the token could no longer read -- a member
        // taken off a team heard the team until the client went away. The
        // `error` event says 401 and `token_expired`, which a client takes
        // as it takes a request refused for its token's expiry: a fresh
        // token, then the stream again.
        let expires = who.scope().and_then(|s| s.expires_ms());
        let scoped = who.scope().is_some();
        Ok(Opened {
            sub,
            quiet,
            view,
            reach,
            seen,
            expires,
            scoped,
            at,
            adopted,
            asked,
        })
    }

    /// The stream begun once its head went out: seeded into `out`, or
    /// resumed at its `since`, the time read through `clocks`. `None` where
    /// it ended there, its seed's `error` event sent, or its client gone.
    #[inline(always)]
    pub fn start(
        self,
        db: &Arc<RwLock<Database>>,
        out: &mut impl Out,
        clocks: &impl Clocks,
    ) -> Option<Stream> {
        let Opened {
            mut sub,
            quiet,
            mut view,
            mut reach,
            mut seen,
            expires,
            scoped,
            at: _,
            mut adopted,
            asked,
        } = self;
        // A stream of a shape that holds nothing, unscoped, is told of every
        // write to the collection, and so of every row reaching its time.
        let everything =
            seen.is_none() && matches!(sub.filter, Some(Expr::Lit(Value::Bool(false))));
        let mut expiry = {
            let guard = crate::held::read(db);
            Expiry::of(&guard, &sub.collection, everything)
        };
        let began = clocks.at_ms() as i64;
        let (mut held, mut lists) = (None, None);
        let cursor = match sub.since {
            // Resuming, a scoped subscriber is seeded all the same: the rows
            // it holds are not known here, and without them no deletion
            // could be told apart from someone else's write. So is one whose
            // shape reads another collection: nor is what that held at its
            // cursor.
            Some(n) if seen.is_none() => n,
            _ => match seed(
                out,
                db,
                (&mut sub, &mut reach, &mut view, &mut lists),
                &mut seen,
                (
                    quiet,
                    Asked::Start(if asked { Seeded::Resume } else { Seeded::Open }),
                ),
                clocks,
            ) {
                Ok((seq, hold, images)) => {
                    (held, adopted) = (Some(hold), images);
                    // The seed left out every row past its time by then.
                    if let Some(x) = &mut expiry {
                        x.told = Some(began);
                    }
                    seq
                }
                Err(_) => return None,
            },
        };
        Some(Stream {
            sub,
            quiet,
            view,
            reach,
            seen,
            expires,
            scoped,
            lists,
            expiry,
            adopted,
            held,
            cursor,
            wrote: clocks.moment(),
            sent: false,
        })
    }
}

/// What became of the changes a stream was to be told ([`Stream::change`]).
enum Told {
    /// Sent, or none to send: the cursor is at them.
    Sent,
    /// The client is gone.
    Ended,
    /// Their event would pass [`EVENT_MOST`]: not sent, the cursor where it
    /// was.
    Past,
}

/// The most an event of a stream holds, its text whole: every client a
/// stream has reads an event to fennec-abi's `ANSWER_MOST`, 128 MiB, and
/// ends the stream past it, so a change past it goes as a seed in parts
/// rather than as one event. A seed's part is [`SEED_PART`] and a row. In a
/// test two mebibytes, for a change past it to be written in one.
#[cfg(not(test))]
const EVENT_MOST: usize = fennec_abi::ANSWER_MOST;
#[cfg(test)]
const EVENT_MOST: usize = 2 << 20;

/// The most a seed's part's end adds to its text: `],"more":true}` or
/// `],"history":"<term>-<id>"}`, 54 bytes at most, and the blank line.
const PART_END: usize = 64;

/// How long a client whose seed met a row past [`EVENT_MOST`] waits before
/// it opens the stream again ([`row_past`]), in seconds. The row reaches no
/// replica until a write shortens or deletes it, a person's work of
/// minutes, and every open reads and sends the seed again up to it: at the
/// backoff's 15 s a shape of 1 GB before the row was 67 MB a second a
/// replica, five minutes a twentieth of it.
const ROW_PAST_RETRY: u64 = 300;

/// The `error` event of a seed whose row `id`, as JSON, took its part past
/// [`EVENT_MOST`], which every client reads of an event and ends the stream
/// past -- a row of 23 MB of control bytes is 138 MB written `\u0001`, six
/// bytes for one, and `set`s grow a row past any body: sent, every client
/// read the figure of it and opened the stream again at its backoff, for
/// good, and was told only the figure. The stream ends at it, the row named
/// and [`ROW_PAST_RETRY`] the wait.
#[cold]
fn row_past(out: &mut impl Out, id: DocId) -> std::io::Result<()> {
    let mut text = String::from("event: error\ndata: {\"error\":");
    fennec_core::json::escape_into(
        &mut text,
        &format!(
            "row {id}'s JSON passes the {} MiB a client reads of an event: \
             the shape reaches no replica while the row is that long",
            EVENT_MOST >> 20
        ),
    );
    text.push_str(",\"retry_after\":");
    crate::http::push_number(&mut text, ROW_PAST_RETRY);
    text.push_str("}\n\n");
    out.send(text.as_bytes())?;
    Err(std::io::Error::other(
        "a row past what a client reads of an event",
    ))
}

impl Stream {
    /// How long the token has before its `exp`, where it has one.
    fn left(&self, clocks: &impl Clocks) -> Option<Duration> {
        (self.expires).map(|at| Duration::from_millis(at.saturating_sub(clocks.at_ms())))
    }

    /// Tells the stream's client `b`, the changes since its cursor, and
    /// moves the cursor to them -- unless their event would pass
    /// [`EVENT_MOST`], which its client would not read: then nothing is
    /// sent, and the turn seeds the stream again in parts, its client
    /// landing them as one block as it lands a change ([`Told::Past`]).
    /// Changes in parts of their own would grow the sync protocol, and a
    /// client from before them applied each part alone, a block seen half.
    #[inline(always)]
    fn change(
        &mut self,
        b: &mut ChangeBatch,
        members: Option<ResultSet>,
        out: &mut impl Out,
    ) -> Told {
        // A write to the collection may have moved its next moment.
        if !(b.puts.rows.is_empty() && b.dels.is_empty()) {
            if let Some(x) = &mut self.expiry {
                x.stale = true;
            }
        }
        if let (Some(now), Some(seen)) = (members, &self.seen) {
            enter_and_leave(b, now, seen);
        }
        if let Some(seen) = &mut self.seen {
            b.dels.retain(|id| seen.left(*id));
            b.puts.rows.retain(|r| seen.sent(r));
        }
        // The cursor advances every round, even when the batch is empty.
        // The counter and the ring are shared across all collections: if a
        // subscriber of a quiet collection never moved its cursor, it would
        // be reseeded as soon as other people's writes overflowed the ring.
        // An empty batch is not sent, but the cursor is current.
        let empty = b.puts.rows.is_empty() && b.dels.is_empty() && !b.schema_changed;
        if self.quiet {
            b.puts.rows.clear();
            b.dels.clear();
        }
        if !empty {
            let text = change_event(b);
            if text.len() > EVENT_MOST {
                return Told::Past;
            }
            if out.send(text.as_bytes()).is_err() {
                return Told::Ended;
            }
            self.sent = true;
        }
        self.cursor = b.seq;
        Told::Sent
    }

    /// A scoped token's `--request-max-rows` for one look or seed of its
    /// stream ([`crate::examined`]); nothing for the server's token.
    fn examined(&self, cfg: &Config) -> fennec_core::engine::Examined {
        fennec_core::engine::examined_at_most(match self.scoped {
            true => cfg.request_max_rows,
            false => 0,
        })
    }

    /// The stream's next turn: what it is to be told since the last one,
    /// sent into `out`, and how long to wait for a change before the next
    /// -- or its end, told why where it has words. Every turn asks first
    /// whether the shutdown (`ending()`), the token's `exp`, a bucket
    /// home's lease or the tenant's close ends it. The time is read through
    /// `clocks` where the thread read the system's.
    ///
    /// Inlined into its caller's loop, as the turn was before the split:
    /// called, its stream's state read and written through `self` rather
    /// than kept in the loop's frame, it cost the stream's thread 57
    /// instructions a write more than the loop before the split
    /// (`callgrind --separate-threads=yes`, aarch64 musl: 5 116 a write of
    /// the program's own code against 5 059), and 15 fewer inlined (5 044).
    #[inline(always)]
    pub fn turn(
        &mut self,
        db: &Arc<RwLock<Database>>,
        cfg: &Config,
        hub: &Hub,
        out: &mut impl Out,
        clocks: &impl Clocks,
        ending: fn() -> bool,
    ) -> Turn {
        loop {
            if ending() {
                return Turn::End;
            }
            if self.left(clocks).is_some_and(|l| l.is_zero()) {
                let _ = event(out, "error", EXPIRED);
                return Turn::End;
            }
            // Past a bucket home's lease a live query is an unmarked read as
            // any other ([`crate::refused_at_home`]): the stream ends, told
            // why, at its next turn -- a write, a row's time, or a
            // keep-alive's wait -- and its client's next is refused 503.
            // Asked as it was seeded again alone, a stream opened under the
            // lease stayed open past a handover, its keep-alives all it was
            // sent, the new holder's writes never.
            if let Some(refused) = crate::refused_at_home(cfg) {
                let _ = event(out, "error", &String::from_utf8_lossy(&refused.body));
                return Turn::End;
            }
            if hub.is_closed() {
                let _ = event(
                    out,
                    "error",
                    "{\"error\":\"the tenant was closed on this node\"}",
                );
                return Turn::End;
            }
            // A scoped token's look is held to `--request-max-rows` as a
            // request is, and so is a seed again below: a filter reading
            // another collection answers its inner `get` again and binds
            // the token's rules again at the turns that need it, each a
            // scan where no index narrows it, and uncharged, a write to
            // that collection by anyone was one for free. Past it the
            // look's error ends the stream, told why. Each guard held over
            // its one call: held over the turn, its drop was written at
            // every way out of it, 2 KB of the server.
            let looked = {
                let _rows = self.examined(cfg);
                look(
                    db,
                    (self.cursor, self.adopted),
                    (
                        &mut self.sub,
                        &mut self.reach,
                        &mut self.view,
                        &mut self.lists,
                    ),
                    clocks,
                )
            };
            let l = match looked {
                Ok(l) => l,
                Err(e) => {
                    drop(self.held.take());
                    // The collection may have been dropped: write the reason
                    // and close rather than cutting off silently.
                    let _ = error_event(out, &e);
                    return Turn::End;
                }
            };
            // Looked past the seed's change: the ring goes back to its
            // capacity, or to a pinned look's change, held till the next.
            // The hold let go as the look's replaces it, once the answer is
            // matched: let go between the look and the match, a call between
            // the two, the answer (376 bytes) was copied out of its place
            // every turn, which the thread's loop before the split had
            // matched where it lay.
            self.held = l.hold;
            let mut step = l.step;
            if let Changes::Batch(b) = &mut step {
                match self.change(b, l.members, out) {
                    Told::Sent => {}
                    Told::Ended => return Turn::End,
                    // Past the figure: a seed in parts instead, below.
                    Told::Past => step = Changes::Reseed,
                }
            }
            if let Changes::Reseed = step {
                let began = clocks.at_ms() as i64;
                let rows = self.examined(cfg);
                let seeded = seed(
                    out,
                    db,
                    (
                        &mut self.sub,
                        &mut self.reach,
                        &mut self.view,
                        &mut self.lists,
                    ),
                    &mut self.seen,
                    (self.quiet, Asked::Look(self.adopted)),
                    clocks,
                );
                drop(rows);
                match seeded {
                    Ok((seq, hold, images)) => {
                        (self.cursor, self.held, self.adopted) = (seq, Some(hold), images)
                    }
                    Err(_) => return Turn::End,
                }
                self.sent = true;
                if let Some(x) = &mut self.expiry {
                    x.told = Some(began);
                    x.stale = true;
                }
            }

            // The shape's rows past their time since the last look, told as
            // deletions now, with no write to tell of them; then when the
            // next comes.
            let mut until = None;
            if let Some(x) = &mut self.expiry {
                let guard = crate::held::read(db);
                if x.due(clocks.at_ms() as i64) {
                    match x.step(&guard, self.sub.filter.as_ref(), clocks) {
                        Err(e) => {
                            drop(guard);
                            let _ = error_event(out, &e);
                            return Turn::End;
                        }
                        Ok(mut dels) => {
                            if let Some(seen) = &mut self.seen {
                                dels.retain(|id| seen.left(*id));
                            }
                            if !dels.is_empty() {
                                drop(guard);
                                // A stream of a shape that holds nothing is
                                // told a change happened, and not which rows.
                                if self.quiet {
                                    dels.clear();
                                }
                                if out
                                    .send(expired_event(self.cursor, &dels).as_bytes())
                                    .is_err()
                                {
                                    return Turn::End;
                                }
                                self.sent = true;
                                continue;
                            }
                        }
                    }
                }
                until = x.next_at(&guard, clocks);
            }
            // A row of a collection the inner `get`s read reaching its time
            // leaves their lists with no write: the stream looks then.
            if let Some(at) = self.reach.as_ref().and_then(|r| r.next) {
                until = Some(until.map_or(at, |u| u.min(at)));
            }

            // Keep-alive: proxies and NAT tables drop silent connections,
            // and a write is how a stream learns its client went. A comment
            // line -- valid in SSE, no event on the client's side -- once
            // `stream_keepalive` passed with nothing written, whatever woke
            // the stream. Written only where a wait ran its whole length, a
            // stream woken sooner each time -- by a row of its collection,
            // or of one its inner `get`s read, reaching its time, by lists
            // reading the time each second, by writes to other collections
            // -- wrote none: its proxy cut it, and one whose client had gone
            // held its `--max-streams` slot till its next change.
            let now = clocks.moment();
            if !self.sent && now.saturating_duration_since(self.wrote) >= cfg.stream_keepalive {
                let alive = out.send(b": keepalive\n\n");
                if alive.is_err() {
                    return Turn::End;
                }
                self.sent = true;
            }
            if std::mem::take(&mut self.sent) {
                self.wrote = now;
            }
            let idle = now.saturating_duration_since(self.wrote);
            let mut timeout = cfg.stream_keepalive.saturating_sub(idle);
            if let Some(l) = self.left(clocks) {
                timeout = timeout.min(l);
            }
            if let Some(at) = until {
                let left = at.saturating_sub(clocks.at_ms() as i64).max(1) as u64;
                timeout = timeout.min(Duration::from_millis(left));
            }
            return Turn::Wait {
                after: self.cursor,
                timeout,
            };
        }
    }
}

/// A subscription's rows past their `@ttl`, told at their time. A row past
/// its time leaves every read at once and the file only at the sweep, a
/// minute and its grace later, which is when a subscriber heard of it: a
/// courier whose phone went quiet stayed on a dispatcher's map 73 s after
/// it had gone from every read. So the stream works out when the next row
/// of its collection reaches its time ([`Database::wakes_at`], a step of
/// the field's index), sleeps until then if no write comes first, and
/// reads the rows that reached it since it last looked -- `expired()` and
/// the field's window, the shape ANDed in -- telling each as a deletion,
/// as the sweep's delete would be told: a scoped stream of the rows it was
/// sent alone, a shape that holds nothing (`FennecHttp.live`'s) that
/// something changed. The sweep's delete of the row comes after, a
/// deletion of what is gone already, which every client takes as it is.
struct Expiry {
    collection: String,
    field: String,
    ttl: i64,
    /// Every row of the collection's, not only the shape's: an unscoped
    /// stream of a shape that holds nothing, told of any write to the
    /// collection.
    everything: bool,
    /// Rows past their time by this moment, ms, have been told. `None` on a
    /// resumed stream, which tells every row past its time not yet swept.
    told: Option<i64>,
    /// The next moment a row of the collection reaches its time.
    next: Option<i64>,
    /// `next` is to be worked out again: a write to the collection, or a
    /// look, may have moved it.
    stale: bool,
}

impl Expiry {
    /// What a stream of `collection` tells of its rows reaching their time,
    /// if they do.
    fn of(db: &Database, collection: &str, everything: bool) -> Option<Expiry> {
        let c = db.collection(collection).ok()?;
        let (field, ttl) = c
            .schema
            .fields
            .iter()
            .find_map(|f| f.index.ttl().map(|t| (f.name.clone(), t)))?;
        Some(Expiry {
            collection: collection.to_string(),
            field,
            ttl: ttl.min(i64::MAX as u64) as i64,
            everything,
            told: None,
            next: None,
            stale: true,
        })
    }

    fn due(&self, now: i64) -> bool {
        self.told.is_none() || self.next.is_some_and(|at| at <= now)
    }

    /// The next moment a row reaches its time, worked out again where a
    /// write or a look may have moved it.
    fn next_at(&mut self, db: &Database, clocks: &impl Clocks) -> Option<i64> {
        if self.stale {
            let at = self.told.unwrap_or_else(|| clocks.at_ms() as i64);
            self.next = db.wakes_at(&self.collection, None, &[], at).ok().flatten();
            self.stale = false;
        }
        self.next
    }

    /// The rows of `shape` that reached their time since the last look.
    fn step(
        &mut self,
        db: &Database,
        shape: Option<&Expr>,
        clocks: &impl Clocks,
    ) -> fennec_core::error::Result<Vec<DocId>> {
        let now = clocks.at_ms() as i64;
        let field = || Box::new(Expr::Field(self.field.clone()));
        let past = |t: i64| Box::new(Expr::Lit(Value::Timestamp(t.saturating_sub(self.ttl))));
        let mut f = Expr::And(
            Box::new(Expr::Call("expired".into(), Vec::new())),
            Box::new(Expr::Cmp(CmpOp::Le, field(), past(now))),
        );
        if let Some(told) = self.told {
            f = Expr::And(
                Box::new(f),
                Box::new(Expr::Cmp(CmpOp::Gt, field(), past(told))),
            );
        }
        // The window first: the shape -- a token's rules, then its own
        // terms -- runs only over the rows that reached their time since
        // the last look, each one the stream could read then, and never
        // over one long expired and not yet swept, which a term of the
        // shape failing by its fields would tell without the `expired`
        // grant (access.md, *The rules are asked before the caller's
        // terms*).
        if let (false, Some(shape)) = (self.everything, shape) {
            f = Expr::And(Box::new(f), Box::new(shape.clone()));
        }
        let sel = Select {
            collection: self.collection.clone(),
            project: Some(vec!["id".to_string()]),
            filter: Some(f),
            ..Select::default()
        };
        let ids = match db.query(&Statement::Select(sel), &[])? {
            Response::Rows(rs) => rs.rows.iter().map(|r| r.id).collect(),
            _ => Vec::new(),
        };
        self.told = Some(now);
        self.stale = true;
        Ok(ids)
    }
}

/// What a scoped stream's rows are shown through: its token's scope -- as
/// bound, where its rules read other collections ([`Reach`]) -- and the
/// mask its shape took ([`Scope::shaped`]).
struct View {
    scope: Arc<Scope>,
    mask: Option<Mask>,
    /// A live query's (`where=false`), its token withheld fields of the
    /// collection: the rows it reads, their ids alone, each stamped where
    /// it is read with its digest as the token is shown it, made off the
    /// stored bytes ([`show`]).
    stored: Option<Stored>,
}

/// `rs`, read on `db` -- under the lock, or on a pin taken under it -- as
/// the stream's rows are shown through `view`: masked where its rows are,
/// and a live query's, which it never sends, each made the one value it is
/// compared by, its digest of the fields its token is shown on it
/// ([`Scope::stored_rows`], [`Seen::digest`]). Read whole and masked as
/// they were, every text and vector they show copied out and encoded again
/// to be hashed, a live query's rows cost 1 921 ns a shown write where
/// their ids alone had cost 583, and about 0.45 us more for each KB shown;
/// digested off the stored bytes, 724 ns, and 60 more a KB
/// (docs/design/access.md#field-lists).
fn show(
    view: &mut Option<View>,
    db: &Database,
    rs: &mut ResultSet,
) -> fennec_core::error::Result<()> {
    let Some(v) = view else {
        return Ok(());
    };
    if let Some(mask) = &v.mask {
        v.scope.shown_rows(mask, db, rs);
    }
    if let Some(at) = &mut v.stored {
        let keys = keys();
        v.scope.stored_rows(at, db, &mut rs.rows, |row, fields| {
            let d = fields.iter().fold(0, |d, f| fold(d, f, keys));
            row.values.clear();
            row.values.push(Value::Int(d as i64));
        })?;
    }
    Ok(())
}

/// A stream whose filter reads other collections: through the token's
/// rules of its collection ([`crate::access::Scope::bound`]), through an
/// inner `get` of the subscriber's shape (`where=msg in (get notes select
/// title)`), or through a rule ANDed into that `get`. Its filter is the
/// rules and the inner `get`s as they answer -- each `in (get ...)` the
/// `in` list it is ([`Database::answer_subqueries`]), where `eval`, which
/// judges each changed row, refuses one: such a stream sent its seed and
/// ended at the first write to its collection. Made again at a look
/// ([`look`]) where one of those collections was written since the
/// stream's change, where a row of one reached its time since they were
/// last answered, or where an inner `get` reads the time, once
/// [`CLOCK_EVERY`] passed since the read answering them ended -- the
/// stream wakes for either
/// ([`Reach::next`]); and the shape run again where the answer moved, its
/// rows diffed by id against those the stream was sent
/// ([`enter_and_leave`]): a row the write to the other collection let in
/// enters, one it shut out leaves, a deletion of a row the stream was
/// sent, its own collection unwritten. A customer following the courier
/// carrying their order hears the courier once the order is claimed and
/// nothing of them once it is delivered, with no write to `positions`
/// between; a board following `msg in (get notes select title)` hears the
/// message a note's title names once the note is written and its deletion
/// once the note is gone. The cost is an inner `get` a stream at each
/// write to what it reads -- answered on a pin where a query of it would
/// be, beside the writers -- and the shape run again where its list moved:
/// the diff alone sent, where a reseed would send every row the shape
/// holds at each such write. A stream whose filter reads no other
/// collection has none, and runs nothing more at a look.
struct Reach {
    /// The token's scope, where a rule of it reads another collection:
    /// bound again at each answer.
    rules: Option<Arc<Scope>>,
    collection: String,
    /// Under `rules`, the subscriber's own filter and list, which the
    /// rules are held to; else the stream's filter as its token holds it
    /// ([`Scope::subscribed`]), its inner `get`s unanswered, and its list.
    shape: Option<Expr>,
    project: Option<Vec<String>>,
    /// The collections the inner `get`s read, at any depth.
    reads: Vec<String>,
    /// An inner `get` reads the time: its filter, an `order` key, an item
    /// of its list, a ranking's vector or text (`access::reads_time`).
    clock: bool,
    /// When the lists are due by the time, worked out as they were last
    /// answered ([`Reach::next_after`]): the next moment a row of `reads`
    /// reaches its `@ttl`, one leaving them with no write, or where they
    /// read the time, [`CLOCK_EVERY`] after the read answering them ended.
    /// Asked of the collections then
    /// (`Database::wakes_at`), so a `@ttl` given one later -- a write to
    /// it, which answers them again -- is followed.
    next: Option<i64>,
    /// A live query's of a token withheld fields: each view the rules bind
    /// digests its rows off their stored bytes ([`View::stored`]).
    stored: bool,
}

/// How long lists an inner `get` reading the time makes are taken to hold,
/// ms: such a stream answers them again once this passed since the read
/// answering them ended, waking for it, as it does at a write to what they
/// read. Answered again at every look, they were answered at every write
/// anywhere, which wakes every stream: an inner `get` a stream a write,
/// whatever the write moved. Counted from when the read began -- the lock's
/// time, before the answer -- an inner `get` taking a second was due again
/// as it ended, and an idle stream answered it back to back, its thread
/// never let go.
const CLOCK_EVERY: i64 = 1_000;

/// A stream's filter, list and view as [`Reach::rules`] binds them.
type Answered = (Option<Expr>, Option<Vec<String>>, Option<View>);

impl Reach {
    /// What `sub`, its filter as its token holds it, reads beside its
    /// collection; `own` the subscriber's shape and list where the token's
    /// rules read other collections. `None` where its filter holds no
    /// inner `get`.
    fn of(
        who: &Who,
        sub: &api::Subscription,
        own: Option<(Option<Expr>, Option<Vec<String>>)>,
        stored: bool,
    ) -> Option<Reach> {
        let f = sub.filter.as_ref().filter(|f| f.has_subquery())?;
        let (reads, clock) = crate::access::inner_reads(f);
        let (rules, (shape, project)) = match (who, own) {
            (Who::Scoped(scope), Some(own)) => (Some(Arc::clone(scope)), own),
            _ => (None, (sub.filter.clone(), sub.project.clone())),
        };
        Some(Reach {
            rules,
            collection: sub.collection.clone(),
            shape,
            project,
            reads,
            clock,
            next: None,
            stored,
        })
    }

    /// The stream's filter, list and view as the rules bind them over
    /// `db` now, the inner `get`s left in it for the caller to answer --
    /// on a pin, or under this lock where the pin declines. No view where
    /// no rule is bound here, the stream's own standing.
    fn rules(&self, db: &Database) -> fennec_core::error::Result<Answered> {
        let Some(scope) = &self.rules else {
            return Ok((self.shape.clone(), self.project.clone(), None));
        };
        // The rules of the collections the inner `get`s read answered as a
        // statement's are ([`Scope::bound`]): a rule's lists, held to
        // `MAX_CLAIM_VALUES`, under the lock as a statement's.
        let mut over = vec![self.collection.as_str()];
        over.extend(self.reads.iter().map(String::as_str));
        let bound = Arc::new(scope.bound_over(db, &over)?);
        let mut project = self.project.clone();
        let (shape, mask) = bound.shaped(&self.collection, self.shape.clone(), &mut project)?;
        let filter = bound.subscribed(&self.collection, shape)?;
        let stored = self.stored.then(|| Stored::new(&self.collection));
        let view = View {
            scope: bound,
            mask,
            stored,
        };
        Ok((filter, project, Some(view)))
    }

    /// Whether the lists are to be answered again at a look after `since`:
    /// a collection they read was written, or they are due by the time
    /// ([`Reach::next`]).
    fn due(&self, db: &Database, since: u64, now: i64) -> bool {
        self.next.is_some_and(|at| at <= now)
            || db
                .changed_collections_since(since)
                .is_none_or(|w| w.iter().any(|c| self.reads.contains(c)))
    }

    /// When lists answered at `now`, by a read that ended at `ended`, are
    /// due by the time: the next moment a row of a collection they read
    /// reaches its time past `now` -- under the lock, a pin holding no
    /// index -- or [`CLOCK_EVERY`] after `ended` where they read the time.
    fn next_after(&self, db: &Database, now: i64, ended: i64) -> Option<i64> {
        self.due_at(self.reaches(db, now), ended)
    }

    /// The next moment a row of a collection the lists read reaches its
    /// time past `now`: asked under the lock, a pin holding no index.
    fn reaches(&self, db: &Database, now: i64) -> Option<i64> {
        (self.reads.iter())
            .filter_map(|c| db.wakes_at(c, None, &[], now).ok().flatten())
            .min()
    }

    /// `reaches`, or [`CLOCK_EVERY`] after `ended` where the lists read the
    /// time, whichever comes first.
    fn due_at(&self, reaches: Option<i64>, ended: i64) -> Option<i64> {
        (reaches.into_iter())
            .chain(self.clock.then_some(ended.saturating_add(CLOCK_EVERY)))
            .min()
    }
}

/// Lists a pin answered, kept for a lock taken after it to run the shape
/// by where they still hold ([`Kept::holds`]): the change and the images
/// they were answered at, the time, and when the pin's read ended. A
/// seed's pin that reached for an index keeps them for the lock to read
/// by, and a look's whose lists moved, for the lock to run the shape by.
struct Kept {
    at: u64,
    images: u64,
    now: i64,
    ended: i64,
    answered: Answered,
}

impl Kept {
    /// Whether the lists hold under `db` at `now` as they did answered:
    /// the same images, nothing they read written since, and no row of it
    /// reaching its time since they were answered -- nor, reading the
    /// time, [`CLOCK_EVERY`] passed since the pin's read ended. The time is
    /// theirs: worked out from when the lock found them, a note reaching
    /// its time between left them holding it with no wake.
    fn holds(&self, db: &Database, r: &Reach, now: i64) -> bool {
        db.adoptions() == self.images
            && r.next_after(db, self.now, self.ended)
                .is_none_or(|at| at > now)
            && (db.changed_collections_since(self.at))
                .is_some_and(|w| !w.iter().any(|c| r.reads.contains(c)))
    }
}

/// What a look read: the changes after the stream's cursor, the rows its
/// shape holds now where its filter moved, and the change ring held back
/// to a pinned look's change, till the next.
struct Looked {
    step: Changes,
    members: Option<ResultSet>,
    hold: Option<Hold>,
}

/// Where a look whose lists are due answers them ([`look`]).
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    /// The inner `get`s pinned on their own where a query of them would
    /// be, the rows written since the cursor beside them
    /// ([`Database::pin_lists`]) -- all a look reads where the lists did
    /// not move -- else under the lock.
    Apart,
    /// The shape pinned whole, its inner `get`s and all: lists answered
    /// apart moved, and what they read was written before the lock could
    /// run the shape by them.
    Whole,
    /// Under the lock, all of it: a pin reached for an index.
    Lock,
}

/// A stream's look after `cursor`, the database still on the images it
/// had `adopted`. Where its filter reads another collection that was
/// written ([`Reach::due`]), the rules are bound under the lock and the
/// inner `get`s answered first, where a query of them would be: on a pin
/// of what they read ([`Database::pin_lists`]), beside the writers -- a
/// list read off a million rows held every writer for its scan otherwise
/// -- with the rows written since the cursor beside them, judged there as
/// they stood ([`Pinned::changes_held`]); else under the lock. Only where
/// the lists moved is the shape run by them: under a lock where they still
/// hold ([`Kept`]), pinned where a query of the shape would be, the ring
/// held back to the pin's change till the next look; or, written again
/// meanwhile, the whole shape pinned, lists and all. Pinned with the shape
/// whatever the lists did, a look copied the id index of a million rows
/// at every write to ten notes. Under the lock where a pin reached for an
/// index.
fn look(
    db: &Arc<RwLock<Database>>,
    (cursor, adopted): (u64, u64),
    (sub, reach, view, lists): (
        &mut api::Subscription,
        &mut Option<Reach>,
        &mut Option<View>,
        &mut Option<Lists>,
    ),
    clocks: &impl Clocks,
) -> fennec_core::error::Result<Looked> {
    let mut answer = Answer::Apart;
    let mut kept: Option<Kept> = None;
    // The shape reached for an index on a pin: the lock runs it.
    let mut shape_out = false;
    loop {
        let guard = crate::held::read(db);
        let looked = |step| Looked {
            step,
            members: None,
            hold: None,
        };
        if guard.adoptions() != adopted {
            return Ok(looked(Changes::Reseed));
        }
        // The time asked only of a stream that reads another collection:
        // a plain one's look reads what it read.
        let now = match reach {
            Some(_) => clocks.at_ms() as i64,
            None => 0,
        };
        let Some(r) = reach.as_mut().filter(|r| r.due(&guard, cursor, now)) else {
            let mut step = changes(&guard, cursor, sub, lists.as_mut())?;
            if let Changes::Batch(b) = &mut step {
                show(view, &guard, &mut b.puts)?;
            }
            return Ok(looked(step));
        };
        let Some(written) = guard.written_after(&sub.collection, cursor)? else {
            return Ok(looked(Changes::Reseed));
        };
        // The lists kept where they hold under this lock, answered already;
        // else the rules bound, and the inner `get`s answered below.
        // `ended` when the read answering the lists ended, which a kept
        // copy of them is due by the time from.
        let (mut answered, at, mut ended, mut done) = match kept.take() {
            Some(k) if k.holds(&guard, r, now) => (k.answered, k.now, k.ended, true),
            _ => (r.rules(&guard)?, now, now, false),
        };
        let (reaches, seq) = (r.reaches(&guard, at), guard.change_seq());
        let mut pinned = match (done, answer, &answered.0) {
            (false, Answer::Apart, Some(f)) => guard.pin_lists(f, &sub.collection, &written),
            (false, Answer::Whole, _) => pin_shape(&guard, &sub.collection, &answered),
            _ => None,
        };
        if !(done || pinned.is_some()) {
            if let Some(Err(e)) = On::Lock(&guard).answer(&mut answered.0) {
                return Err(e);
            }
            (done, ended) = (true, clocks.at_ms() as i64);
        }
        // Answered at this lock's moment and moved, the shape runs by them,
        // pinned where a query of it would be.
        let shape = done;
        let mut moved = done && !same_answer(&sub.filter, &answered.0);
        if moved && answer != Answer::Lock && !shape_out {
            pinned = pin_shape(&guard, &sub.collection, &answered);
        }
        let hold = pinned.as_ref().map(|_| guard.hold_changes());
        let guard = match pinned {
            Some(_) => {
                drop(guard);
                None
            }
            None => Some(guard),
        };
        let on = match (&pinned, &guard) {
            (Some(p), _) => On::Pin(p),
            (None, Some(g)) => On::Lock(g),
            (None, None) => continue,
        };
        if !done {
            let Some(read) = on.answer(&mut answered.0) else {
                answer = Answer::Lock;
                continue;
            };
            read?;
            ended = clocks.at_ms() as i64;
            moved = !same_answer(&sub.filter, &answered.0);
            // Apart, the pin holds the shape's written rows alone: the
            // lists are kept for a lock to run the shape by.
            if moved && answer == Answer::Apart {
                kept = Some(Kept {
                    at: seq,
                    images: adopted,
                    now: at,
                    ended,
                    answered,
                });
                answer = Answer::Whole;
                continue;
            }
        }
        let Some(read) = judge(on, written, &mut answered, moved, (sub, view, lists)) else {
            // The shape reached for an index: run by the same lists under
            // the lock; else all of it is the lock's.
            match shape {
                true => {
                    shape_out = true;
                    kept = Some(Kept {
                        at: seq,
                        images: adopted,
                        now: at,
                        ended,
                        answered,
                    });
                }
                false => answer = Answer::Lock,
            }
            continue;
        };
        // Due by the time from when this look's read ended: from its
        // start, lists taking a second to answer were due as it ended.
        if read.is_ok() {
            r.next = r.due_at(reaches, clocks.at_ms() as i64);
        }
        return read.map(|l| Looked { hold, ..l });
    }
}

/// A pin of the stream's whole shape, its filter `answered` as the rules
/// bound it, the inner `get`s answered or not, where a query of it would
/// be pinned. Out of line: a look asks it in two places.
#[inline(never)]
fn pin_shape(db: &Database, collection: &str, answered: &Answered) -> Option<Pinned> {
    let stmt = Statement::Select(shape_select(collection, &answered.0, &answered.1));
    db.pin(&[(&stmt, &[][..])])
}

/// The changes after `cursor` by the stream's filter, its long lists bound
/// as its last look bound them where it holds one.
fn changes(
    db: &Database,
    cursor: u64,
    sub: &api::Subscription,
    lists: Option<&mut Lists>,
) -> fennec_core::error::Result<Changes> {
    let (filter, project) = (sub.filter.as_ref(), sub.project.as_deref());
    let Some(lists) = lists else {
        return db.changes_since(&sub.collection, cursor, filter, project, &[]);
    };
    match db.written_after(&sub.collection, cursor)? {
        Some(w) => db.changes_held(&sub.collection, w, filter, project, Some(lists)),
        None => Ok(Changes::Reseed),
    }
}

/// Where a look whose lists are due reads: the database under the lock,
/// or a pin taken under it, whose reads answer `None` where they reached
/// for an index it does not hold.
enum On<'a> {
    Lock(&'a Database),
    Pin(&'a Pinned),
}

impl On<'_> {
    fn database(&self) -> &Database {
        match self {
            On::Lock(db) => db,
            On::Pin(p) => p.database(),
        }
    }

    /// The inner `get`s of a filter answered as the lists they are.
    fn answer(&self, f: &mut Option<Expr>) -> Option<fennec_core::error::Result<()>> {
        let Some(f) = f else {
            return Some(Ok(()));
        };
        match self {
            On::Lock(db) => Some(db.answer_subqueries(f)),
            On::Pin(p) => p.answer_subqueries(f),
        }
    }

    fn changes(
        &self,
        collection: &str,
        written: Written,
        (filter, project): (Option<&Expr>, Option<&[String]>),
        lists: Option<&mut Lists>,
    ) -> Option<fennec_core::error::Result<Changes>> {
        match self {
            On::Lock(db) => Some(db.changes_held(collection, written, filter, project, lists)),
            On::Pin(p) => p.changes_held(collection, written, filter, project, lists),
        }
    }

    fn query(&self, stmt: &Statement) -> Option<fennec_core::error::Result<Response>> {
        match self {
            On::Lock(db) => Some(db.query(stmt, &[])),
            On::Pin(p) => p.query(stmt, &[]),
        }
    }
}

/// A due look read on `on`, the stream's filter's inner `get`s answered
/// (`answered`, as the rules bound it): the changes `written` names judged
/// by it, and where the lists `moved`, the rows the shape holds now -- the
/// stream's filter, list, view and lists moved to it once every read came
/// back. `None` where the pin reached for an index, the stream and
/// `answered` as they were.
fn judge(
    on: On,
    written: Written,
    answered: &mut Answered,
    moved: bool,
    (sub, view, lists): (
        &mut api::Subscription,
        &mut Option<View>,
        &mut Option<Lists>,
    ),
) -> Option<fennec_core::error::Result<Looked>> {
    let mut fresh = match moved {
        true => Lists::of(answered.0.as_ref()),
        false => None,
    };
    let (af, ap, av) = (&answered.0, &answered.1, &mut answered.2);
    let (f, pr, l, vw) = match moved {
        true => (
            af,
            ap,
            fresh.as_mut(),
            if av.is_some() { av } else { &mut *view },
        ),
        false => (&sub.filter, &sub.project, lists.as_mut(), &mut *view),
    };
    let mut step = match on.changes(&sub.collection, written, (f.as_ref(), pr.as_deref()), l)? {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    if let Changes::Batch(b) = &mut step {
        if let Err(e) = show(vw, on.database(), &mut b.puts) {
            return Some(Err(e));
        }
    }
    // The rows the shape holds now, read as the changes were, where the
    // lists moved.
    let members = match (&step, moved) {
        (Changes::Batch(_), true) => {
            let stmt = Statement::Select(shape_select(&sub.collection, f, pr));
            match on.query(&stmt)? {
                Ok(Response::Rows(mut rs)) => {
                    if let Err(e) = show(vw, on.database(), &mut rs) {
                        return Some(Err(e));
                    }
                    Some(rs)
                }
                Ok(_) => None,
                Err(e) => return Some(Err(e)),
            }
        }
        _ => None,
    };
    if moved {
        (sub.filter, sub.project) = (answered.0.take(), answered.1.take());
        if let Some(v) = answered.2.take() {
            *view = Some(v);
        }
        *lists = fresh;
    }
    Some(Ok(Looked {
        step,
        members,
        hold: None,
    }))
}

/// The `get` of a stream's whole shape -- `filter` and `project` over its
/// collection -- as [`api::seed_select`] makes it of a subscription.
fn shape_select(collection: &str, filter: &Option<Expr>, project: &Option<Vec<String>>) -> Select {
    Select {
        collection: collection.to_string(),
        filter: filter.clone(),
        project: project.clone(),
        ..Default::default()
    }
}

/// Whether `new`, a stream's filter answered again, holds what `old`
/// does: the same tree, each `in` list the same values in any order. An
/// inner `get` with no `order` answers in the order it reads, which a
/// write moving a row, or a compact, changes with no value changed: by
/// position, the shape ran again for a list that had not moved.
fn same_answer(old: &Option<Expr>, new: &Option<Expr>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => a == b || same_expr(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// `a` and `b` alike but for the order of an `in` list's values.
fn same_expr(a: &Expr, b: &Expr) -> bool {
    use Expr::*;
    let same = |x: &Expr, y: &Expr| same_expr(x, y);
    match (a, b) {
        (In(x, xs), In(y, ys)) => same(x, y) && (xs == ys || same_values(xs, ys)),
        (And(a1, a2), And(b1, b2))
        | (Or(a1, a2), Or(b1, b2))
        | (Like(a1, a2), Like(b1, b2))
        | (Has(a1, a2), Has(b1, b2)) => same(a1, b1) && same(a2, b2),
        (Cmp(o, a1, a2), Cmp(p, b1, b2)) => o == p && same(a1, b1) && same(a2, b2),
        (Arith(o, a1, a2), Arith(p, b1, b2)) => o == p && same(a1, b1) && same(a2, b2),
        (Not(x), Not(y)) | (IsNull(x), IsNull(y)) => same(x, y),
        (Call(n, xs), Call(m, ys)) => {
            n == m && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same(x, y))
        }
        _ => a == b,
    }
}

/// Two lists of values, the same ones in any order: their encodings
/// sorted -- the very values, bit for bit -- and compared. Sorted as
/// byte slices, whose sort the binary holds already; read in a loop, as
/// `collect` into an `Option` built a copy of its own (628 bytes).
fn same_values(xs: &[Expr], ys: &[Expr]) -> bool {
    let keys = |items: &[Expr]| {
        let mut keys = Vec::with_capacity(items.len());
        for it in items {
            let Expr::Lit(v) = it else {
                return None;
            };
            let mut key = Vec::new();
            fennec_core::codec::encode_value(&mut key, v);
            keys.push(key);
        }
        Some(keys)
    };
    if xs.len() != ys.len() {
        return false;
    }
    let (Some(a), Some(b)) = (keys(xs), keys(ys)) else {
        return false;
    };
    let mut a: Vec<&[u8]> = a.iter().map(Vec::as_slice).collect();
    let mut b: Vec<&[u8]> = b.iter().map(Vec::as_slice).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

/// The rows the shape holds `now`, as a change to a stream that was sent
/// `seen`: those it was not sent enter, and those it was sent and the
/// shape no longer holds leave -- a deletion, told only of a row it was
/// sent. Where its token may be withheld a field every row goes, and those
/// that show what they showed when sent are left out by their digests: a
/// row the rules now admit by another field list shows other fields.
fn enter_and_leave(b: &mut ChangeBatch, now: ResultSet, seen: &Seen) {
    let held: std::collections::HashSet<DocId> = now.rows.iter().map(|r| r.id).collect();
    let put: std::collections::HashSet<DocId> = b.puts.rows.iter().map(|r| r.id).collect();
    if b.puts.rows.is_empty() {
        b.puts.columns = now.columns;
    }
    b.puts.rows.extend(now.rows.into_iter().filter(|r| {
        !put.contains(&r.id) && (seen.digests != Digests::Off || !seen.ids.contains_key(&r.id))
    }));
    for id in seen.ids.keys() {
        if !held.contains(id) && !b.dels.contains(id) {
            b.dels.push(*id);
        }
    }
}

/// The rows a scoped stream was sent, by id: the ones it may be told
/// left. Where a read rule of its token names the fields it shows
/// (`Scope::withholds`), each with a digest of the row as sent, whatever
/// its list: masked or not, a row it reads may hold a field it is not
/// shown.
struct Seen {
    ids: std::collections::HashMap<DocId, u64>,
    digests: Digests,
    /// A row's values encoded, to be hashed ([`Digests::Sent`]): one
    /// buffer a stream, not one a row.
    buf: Vec<u8>,
}

/// What a scoped stream's [`Seen`] keeps of each row it sent.
#[derive(Clone, Copy, PartialEq)]
enum Digests {
    /// Its id alone: every row written is sent.
    Off,
    /// A digest of the row as sent, its values' encodings: a `select`'s
    /// or whole rows'.
    Sent,
    /// The digest a live query's row was stamped with where it was read,
    /// of the stored bytes of its fields its token is shown ([`show`]).
    Stamped,
}

impl Seen {
    /// A page of a seed's rows, sent: the first after `ids` was cleared
    /// ([`shown`]), since a seed sent again from its start is the whole
    /// shape anew.
    fn add(&mut self, rows: &[Row]) {
        for r in rows {
            let d = self.digest(r);
            self.ids.insert(r.id, d);
        }
    }

    /// Whether the row `id` was sent, forgetting it: a deletion is told.
    fn left(&mut self, id: DocId) -> bool {
        self.ids.remove(&id).is_some()
    }

    /// Whether `row`, written, is to be sent: unless its digests are kept
    /// and it shows what it showed when last sent.
    fn sent(&mut self, row: &Row) -> bool {
        let d = self.digest(row);
        self.ids.insert(row.id, d) != Some(d) || self.digests == Digests::Off
    }

    /// The row's digest: its values as their encodings take them, laid
    /// end to end and folded ([`fold`]) -- `==` takes -0.0 for 0.0, and
    /// each encoding says where it ends, so two rows lay out alike only
    /// where every value is the same -- or the one it was stamped with.
    /// Each value's encoding hashed apart by SipHash, a fresh buffer a
    /// row, a `select`'s digest cost its stream some 135 ns a write.
    fn digest(&mut self, row: &Row) -> u64 {
        match self.digests {
            Digests::Off => 0,
            Digests::Sent => {
                self.buf.clear();
                for v in &row.values {
                    fennec_core::codec::encode_value(&mut self.buf, v);
                }
                fold(0, &self.buf, keys())
            }
            Digests::Stamped => match row.values.first() {
                Some(Value::Int(d)) => *d as u64,
                _ => 0,
            },
        }
    }
}

/// The keys a stream's digests are folded under ([`fold`]), drawn at
/// random once a process: a digest is compared only with another of its
/// stream's, never kept or sent, and a writer who knew the keys could
/// write a row that folds as it did before, its readers' streams not told.
fn keys() -> &'static [u64; 4] {
    use std::hash::BuildHasher;
    static KEYS: std::sync::OnceLock<[u64; 4]> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        let r = std::hash::RandomState::new();
        std::array::from_fn(|i| r.hash_one(i) | 1)
    })
}

/// `a` times `b`, its 128 bits' halves folded into one another.
#[inline(always)]
fn mum(a: u64, b: u64) -> u64 {
    let m = (a as u128).wrapping_mul(b as u128);
    (m as u64) ^ ((m >> 64) as u64)
}

/// `bytes` folded into `seed` under `keys`: rapidhash's construction
/// (wyhash's, three lanes), each 16 bytes two words multiplied into 128
/// bits, a word XORed with a key, the other with the state -- so no input
/// a writer chooses without the keys can zero a multiply and lose what
/// came before. A live query's digest folds every byte a row shows, and
/// the SipHash it had (std's, keyed 0) took 0.29 ns a byte against this
/// one's 0.036: 1 157 ns against 144 for a row showing 4 KB, most of the
/// 0.45 us each KB shown had cost it (a probe folding one buffer of each
/// length in a loop, the best of 5 runs).
fn fold(seed: u64, bytes: &[u8], keys: &[u64; 4]) -> u64 {
    let len = bytes.len();
    let word = |at: usize| {
        let mut w = [0u8; 8];
        w.copy_from_slice(&bytes[at..at + 8]);
        u64::from_le_bytes(w)
    };
    let half = |at: usize| {
        let mut w = [0u8; 4];
        w.copy_from_slice(&bytes[at..at + 4]);
        u32::from_le_bytes(w) as u64
    };
    let mut s = seed ^ mum(seed ^ keys[0], keys[1]) ^ len as u64;
    let (a, b) = if len <= 16 {
        if len >= 4 {
            // Two reads from each end, overlapping: every byte read.
            let d = (len & 24) >> (len >> 3);
            (
                (half(0) << 32) | half(len - 4),
                (half(d) << 32) | half(len - 4 - d),
            )
        } else if len > 0 {
            let (first, mid, last) = (bytes[0], bytes[len >> 1], bytes[len - 1]);
            (
                ((first as u64) << 56) | ((mid as u64) << 32) | last as u64,
                0,
            )
        } else {
            (0, 0)
        }
    } else {
        let mut i = 0;
        if len > 48 {
            let (mut s1, mut s2) = (s, s);
            while len - i >= 48 {
                s = mum(word(i) ^ keys[0], word(i + 8) ^ s);
                s1 = mum(word(i + 16) ^ keys[1], word(i + 24) ^ s1);
                s2 = mum(word(i + 32) ^ keys[2], word(i + 40) ^ s2);
                i += 48;
            }
            s ^= s1 ^ s2;
        }
        if len - i > 16 {
            s = mum(word(i) ^ keys[2], word(i + 8) ^ s ^ keys[1]);
            if len - i > 32 {
                s = mum(word(i + 16) ^ keys[2], word(i + 24) ^ s);
            }
        }
        // The last 16 bytes, read again where the lanes took them.
        (word(len - 16), word(len - 8))
    };
    let m = ((a ^ keys[1]) as u128).wrapping_mul((b ^ s) as u128);
    mum(
        (m as u64) ^ keys[3] ^ len as u64,
        ((m >> 64) as u64) ^ keys[1],
    )
}

/// The change event of the rows `dels` reaching their time, at the
/// change the stream stands at: no write moved it.
fn expired_event(seq: u64, dels: &[DocId]) -> String {
    let mut out = String::with_capacity(96 + 21 * dels.len());
    out.push_str("event: change\ndata: {\"seq\":");
    crate::http::push_number(&mut out, seq);
    out.push_str(",\"puts\":[]");
    push_dels(&mut out, dels);
    out.push_str(",\"schema\":false}\n\n");
    out
}

/// The bytes of rows a seed's event holds, give or take its last row:
/// past them the rest go in further parts of the seed, so neither the
/// server nor its client holds a seed whole. A 300 000-row seed of
/// 155-byte rows (46.7 MB) sent as one event held the rows decoded, their
/// JSON, the event's text and its gzip at once; in parts a stream holds a
/// page of rows and a part (docs/design/http.md#seeds-in-parts).
#[cfg(not(fennec_sim))]
pub const SEED_PART: usize = 1 << 20;

/// A simulation's (`--cfg fennec_sim`, which no release is built with):
/// short of a page of [`PAGE_FEWEST`] of its rows, so a shape past a KiB
/// is seeded in parts, as a mebibyte's rows are, without a mebibyte of
/// rows in a run (`crates/fennec-sim`'s sync subject).
#[cfg(fennec_sim)]
pub const SEED_PART: usize = 1 << 10;

/// The rows a seed reads first. A shape holding no more is read and sent
/// as one event, as a seed always was; a longer one is read a page at a
/// time, each page sized by the bytes the rows before it took to fill
/// about a part, between [`PAGE_FEWEST`] and [`PAGE_MOST`] rows.
const SEED_PAGE: usize = 1_000;
const PAGE_FEWEST: usize = 64;
const PAGE_MOST: usize = 1 << 16;

/// A part's text's room: its bytes, and an eighth more for the row that
/// takes it past them -- reserved where rows will fill it ([`Part::room`]).
const PART_ROOM: usize = SEED_PART + SEED_PART / 8;

/// What a seed's rows are read from ([`seed`]): one is made a seed and
/// moved into [`send_seed`] once, so the pin's size beside the other
/// variant's costs nothing worth a box.
#[allow(clippy::large_enum_variant)]
enum Source {
    /// Read under the lock, whole, masked and told `seen` there: a shape
    /// of [`SEED_PAGE`] rows or fewer, or one past the pins' budget.
    Whole(ResultSet),
    /// A pin, read a page at a time with no lock held, past the last id
    /// sent: `sel` with `id > $1` ANDed in and `limit $2`. `first` is the
    /// page read already; `checked` where the pin was the shape's own read
    /// ([`Database::pin`]), which asks at its end whether the ring still
    /// reaches back to it -- a pin of the rows the lock answered
    /// ([`Database::pin_rows`]) is at the lock's change as its hold is.
    Pinned {
        pin: Pinned,
        sel: Select,
        first: Option<ResultSet>,
        checked: bool,
    },
}

/// How a seed's sending ended.
enum Sent {
    Done,
    /// Read past what holds -- the ring passed its pin, an image adopted
    /// meanwhile, a page that reached for an index -- so it is read again
    /// under the lock and sent from its start, its first part telling the
    /// client to let go of the parts it had. `whole` where the pin was of
    /// the rows the lock answered: read again so, it would only be refused
    /// again, so the lock reads it whole.
    Again {
        whole: bool,
    },
    Failed(Error),
}

/// Why a stream is seeded, as `reason` labels it in `/_metrics`
/// (`fennec_stream_seeds_total`): a seed is the stream's shape sent whole,
/// and one a slow client beside steady writes is sent again and again --
/// its cursor overrun each time -- was told nowhere
/// (docs/design/http.md#seeds-in-parts).
#[derive(Clone, Copy)]
pub(crate) enum Seeded {
    /// A stream opened with no cursor.
    Open = 0,
    /// A stream opened at a cursor (`since`) it could not go on from: one
    /// its history no longer holds ([`resumes`]), or a stream whose rows
    /// must be known to tell its deletions -- a scoped token's, a shape
    /// reading another collection -- seeded all the same.
    Resume = 1,
    /// The change ring no longer reaching back to the stream's cursor --
    /// the writes outran its client, or its seed -- or to a seed's pin as
    /// its read ended, the seed read again; or changes past what a client
    /// reads of an event ([`EVENT_MOST`]).
    Overrun = 2,
    /// An image a replica adopted under the stream, or while its seed was
    /// read (`Database::adoptions`).
    Image = 3,
}

/// Each [`Seeded`] by the `reason` it is labelled with.
pub(crate) const SEEDS: [(Seeded, &str); 4] = [
    (Seeded::Open, "open"),
    (Seeded::Resume, "resume"),
    (Seeded::Overrun, "overrun"),
    (Seeded::Image, "image"),
];

/// What asks a stream's [`seed`]: its start, saying why, or its look,
/// which found the ring overrun or an image adopted since the images the
/// stream stood on -- told apart by the images the seed's read finds.
#[derive(Clone, Copy)]
enum Asked {
    Start(Seeded),
    Look(u64),
}

/// Sends the whole shape; the change it is at, the change ring held back
/// to it until the stream's first look after it, and the images the
/// database had adopted by then (`Database::adoptions`).
///
/// The rows and the change they are at are one moment: a write landing
/// between the two would be a row the seed lacks at a counter saying the
/// stream has it. Read under the lock, that moment was the whole read, and
/// every writer waited for it -- single writes beside a stream seeded from
/// a million rows waited out its scan and encoding. So the shape is pinned
/// under the lock ([`Database::pin`]) and read with none held, at the
/// change the pin took: writes go on beside it, and the stream tells each
/// as a change after that one, none twice and none missed. Under the same
/// lock a rule reading another collection is bound ([`Reach::rules`]), and
/// the shape's inner `get`s are answered on the pin, beside the writers,
/// as a query's are ([`Pinned::answer_subqueries`]) -- so the scope and
/// the lists are the pin's moment too, what the first look's changes are
/// judged by where no write came to what they read -- and the change ring
/// is held back to that change ([`Database::hold_changes`]): the writes
/// beside a long seed would otherwise leave the stream behind the ring's
/// horizon, to be seeded again, pinned again, for as long as they outran
/// the scan. What the pin declines -- a shape an index answers, one too
/// short to be worth it -- is read under the lock as before, its lists
/// answered there, as is a pinned read that reached for an index (`None`),
/// one the ring no longer reaches back to by its end, the hold's bound
/// passed, and one an image adopted meanwhile made stale: an image can land
/// on the pin's own change, where neither the ring nor the counter shows
/// it, and the pin read what it replaced. Lists the pin answered before its
/// read reached for an index are kept where they still hold ([`Kept`]),
/// rather than answered again under the lock.
///
/// The rows go a page at a time, in parts of about [`SEED_PART`] bytes
/// ([`send_seed`]): read under the lock, only a short shape is read whole;
/// a longer one has its ids read there and those rows pinned
/// ([`Database::pin_rows`]), to be read beside the writers as a pinned
/// shape is. A seed read again after parts of it went out is sent from its
/// start, which its client takes as the seed begun anew.
fn seed(
    out: &mut impl Out,
    db: &Arc<RwLock<Database>>,
    (sub, reach, view, lists): (
        &mut api::Subscription,
        &mut Option<Reach>,
        &mut Option<View>,
        &mut Option<Lists>,
    ),
    seen: &mut Option<Seen>,
    (quiet, asked): (bool, Asked),
    clocks: &impl Clocks,
) -> std::io::Result<(u64, Hold, u64)> {
    // Counted once, as its first read is picked; a read again within it
    // where the ring passed its pin or an image came is counted where it
    // is found ([`send_seed`]).
    let mut asked = Some(asked);
    let mut pin = true;
    // Lists the pin answered, for the lock to read by where they hold.
    let mut kept: Option<Kept> = None;
    // When a row the lists read reaches its time past when they were
    // answered: the stream's `Reach::next` once the seed's read ended.
    let mut reaches = None;
    // The lock reads the seed whole: a pin of the rows it answered was
    // refused a page.
    let mut whole = false;
    loop {
        let picked = pick(
            db,
            (sub, reach, view, lists),
            seen,
            (&mut pin, &mut kept, &mut reaches, whole),
            clocks,
        );
        let (source, hold, adopted, history) = match picked {
            Ok(p) => p,
            Err(e) => {
                error_event(out, &e)?;
                return Err(std::io::Error::other("seeding failed"));
            }
        };
        if let Some(asked) = asked.take() {
            crate::metrics::seeded(match asked {
                Asked::Start(why) => why,
                Asked::Look(had) if had != adopted => Seeded::Image,
                Asked::Look(_) => Seeded::Overrun,
            });
        }
        let seq = hold.seq();
        match send_seed(out, db, source, (seq, adopted, history), view, seen, quiet)? {
            Sent::Done => {}
            Sent::Again { whole: w } => {
                (pin, whole) = (false, whole || w);
                continue;
            }
            Sent::Failed(e) => {
                error_event(out, &e)?;
                return Err(std::io::Error::other("seeding failed"));
            }
        }
        if let Some(r) = reach.as_mut() {
            r.next = r.due_at(reaches, clocks.at_ms() as i64);
        }
        return Ok((seq, hold, adopted));
    }
}

/// What a seed reads its rows from, picked under the lock ([`seed`]), with
/// the change it is at, held, the images adopted by then, and the history
/// the change is of, which the seed names (`Part`).
#[allow(clippy::type_complexity)]
fn pick(
    db: &Arc<RwLock<Database>>,
    (sub, reach, view, lists): (
        &mut api::Subscription,
        &mut Option<Reach>,
        &mut Option<View>,
        &mut Option<Lists>,
    ),
    seen: &mut Option<Seen>,
    (pin, kept, reaches, whole): (&mut bool, &mut Option<Kept>, &mut Option<i64>, bool),
    clocks: &impl Clocks,
) -> fennec_core::error::Result<(Source, Hold, u64, Option<crate::http::Fork>)> {
    loop {
        let guard = crate::held::read(db);
        let now = clocks.at_ms() as i64;
        let (hold, adopted) = (guard.hold_changes(), guard.adoptions());
        let history = crate::http::history_of(&guard);
        // The rules bound under the lock; the inner `get`s answered below.
        // Kept, the lists are due by the time from when they were answered.
        let (ruled, at) = match (reach.as_mut(), kept.take()) {
            (Some(r), Some(k)) if k.holds(&guard, r, now) => (Ok(Some((k.answered, true))), k.now),
            (Some(r), _) => (r.rules(&guard).map(|a| Some((a, false))), now),
            (None, _) => (Ok(None), now),
        };
        let ruled = ruled?;
        if let Some(r) = reach.as_ref() {
            *reaches = r.reaches(&guard, at);
        }
        let sel = match &ruled {
            Some(((filter, project, _), _)) => shape_select(&sub.collection, filter, project),
            None => api::seed_select(sub),
        };
        let stmt = Statement::Select(sel);
        let pinned = match (*pin, &ruled) {
            // Answered already: the lock reads it, as it did.
            (_, Some((_, true))) | (false, _) => None,
            _ => guard.pin(&[(&stmt, &[][..])]),
        };
        let Statement::Select(sel) = stmt else {
            unreachable!("a seed reads a select");
        };
        let Some(p) = pinned else {
            let sel = match ruled {
                Some(((mut filter, project, v), done)) => {
                    if let (Some(f), false) = (&mut filter, done) {
                        guard.answer_subqueries(f)?;
                    }
                    settle(sub, view, lists, (filter, project, v));
                    api::seed_select(sub)
                }
                None => sel,
            };
            return Ok((
                locked(&guard, sel, view, seen, whole)?,
                hold,
                adopted,
                history,
            ));
        };
        drop(guard);
        let (sel, answer, ended) = match ruled {
            Some(((mut filter, project, v), _)) => {
                if let Some(f) = &mut filter {
                    match p.answer_subqueries(f) {
                        // An inner `get` reached for an index: the lock's.
                        None => {
                            *pin = false;
                            continue;
                        }
                        Some(Err(e)) => return Err(e),
                        Some(Ok(())) => {}
                    }
                }
                let ended = clocks.at_ms() as i64;
                let sel = shape_select(&sub.collection, &filter, &project);
                (sel, Some((filter, project, v)), ended)
            }
            None => (sel, None, now),
        };
        let sel = paged(sel);
        let Some(rows) = p.query(
            &Statement::Select(sel.clone()),
            &page_params(None, SEED_PAGE),
        ) else {
            // Answered at the pin's change: kept, for the lock to read by
            // where they still hold.
            *kept = answer.map(|answered| Kept {
                at: p.change_seq(),
                images: adopted,
                now,
                ended,
                answered,
            });
            *pin = false;
            continue;
        };
        if let Some(a) = answer {
            settle(sub, view, lists, a);
        }
        let first = match rows? {
            Response::Rows(rs) => rs,
            _ => ResultSet::default(),
        };
        let source = Source::Pinned {
            pin: p,
            sel,
            first: Some(first),
            checked: true,
        };
        return Ok((source, hold, adopted, history));
    }
}

/// The stream's filter, list and view as a seed answered them, and its
/// long lists to bind at its first look ([`Lists::of`]).
fn settle(
    sub: &mut api::Subscription,
    view: &mut Option<View>,
    lists: &mut Option<Lists>,
    (filter, project, v): Answered,
) {
    (sub.filter, sub.project) = (filter, project);
    if v.is_some() {
        *view = v;
    }
    *lists = Lists::of(sub.filter.as_ref());
}

/// A seed read under the lock: whole where it is short -- its first
/// [`SEED_PAGE`] rows and one past them read, as a page is -- else the ids
/// of its rows read and those rows pinned, for [`send_seed`] to read a
/// page at a time with no lock held. Past the pins' budget, or `whole`, it
/// is read whole, as every seed was.
fn locked(
    db: &Database,
    sel: Select,
    view: &mut Option<View>,
    seen: &mut Option<Seen>,
    whole: bool,
) -> fennec_core::error::Result<Source> {
    let rows = |sel: Select, limit: Option<usize>| -> fennec_core::error::Result<ResultSet> {
        let sel = Select {
            limit: limit.map(Count::N),
            ..sel
        };
        Ok(match db.query(&Statement::Select(sel), &[])? {
            Response::Rows(rs) => rs,
            _ => ResultSet::default(),
        })
    };
    if whole {
        return Ok(Source::Whole(shown(
            db,
            rows(sel, None)?,
            view,
            seen,
            true,
        )?));
    }
    let first = rows(sel.clone(), Some(SEED_PAGE + 1))?;
    if first.rows.len() <= SEED_PAGE {
        return Ok(Source::Whole(shown(db, first, view, seen, true)?));
    }
    let ids = rows(
        Select {
            project: Some(vec!["id".to_string()]),
            ..sel.clone()
        },
        None,
    )?;
    let ids: Vec<DocId> = ids.rows.iter().map(|r| r.id).collect();
    match db.pin_rows(&sel.collection, &ids) {
        // Only the rows the lock answered are held: the shape's filter is
        // theirs, and the pages read them by id alone.
        Some(pin) => Ok(Source::Pinned {
            pin,
            sel: paged(Select {
                collection: sel.collection,
                project: sel.project,
                ..Default::default()
            }),
            first: None,
            checked: false,
        }),
        None => Ok(Source::Whole(shown(
            db,
            rows(sel, None)?,
            view,
            seen,
            true,
        )?)),
    }
}

/// `sel` read a page at a time: `id > $1` ANDed in after its own terms,
/// which a scan starts from (`Expr::conjunct_id_floor`), and `limit $2`
/// -- one statement, its parameters each page's, so a filter holding a
/// long list is not copied a page.
fn paged(mut sel: Select) -> Select {
    let past = Expr::Cmp(
        CmpOp::Gt,
        Box::new(Expr::Field("id".to_string())),
        Box::new(Expr::Param(0)),
    );
    sel.filter = Some(match sel.filter.take() {
        Some(f) => Expr::And(Box::new(f), Box::new(past)),
        None => past,
    });
    sel.limit = Some(Count::Param(1));
    sel
}

/// A page's parameters: past the id `after` (every id where none), and
/// how many rows.
fn page_params(after: Option<DocId>, rows: usize) -> [Value; 2] {
    let after = after.map_or(-1, |id| id as i64);
    [Value::Int(after), Value::Int(rows as i64)]
}

/// A page of a seed's rows as its event sends them, read on `db` -- the
/// database under the lock, or a pin's, whose schemas the mask reads and
/// whose stored bytes a live query digests ([`show`]) -- and `seen` told of
/// them: anew for a seed's first page.
fn shown(
    db: &Database,
    mut rs: ResultSet,
    view: &mut Option<View>,
    seen: &mut Option<Seen>,
    first: bool,
) -> fennec_core::error::Result<ResultSet> {
    show(view, db, &mut rs)?;
    if let Some(seen) = seen {
        if first {
            seen.ids.clear();
        }
        seen.add(&rs.rows);
    }
    Ok(rs)
}

/// A seed's event as it is written: its head -- the change, and past the
/// first part its number -- the rows after it, and its end, which says
/// whether more parts follow. Each part is written straight into the
/// event's text and sent from it, with no copy of the rows between.
struct Part {
    text: String,
    seq: u64,
    /// The history `seq` is of, named by the last part where it is not the
    /// root's: a client resumes the stream naming it (`Fennec-History`), and
    /// is seeded again where the server no longer holds its cursor on it
    /// ([`resumes`]).
    history: Option<crate::http::Fork>,
    n: u64,
    rows: usize,
    /// The bytes of the parts sent ([`Part::written`]).
    sent: usize,
}

impl Part {
    fn new(seq: u64, history: Option<crate::http::Fork>) -> Part {
        let mut p = Part {
            text: String::new(),
            seq,
            history,
            n: 0,
            rows: 0,
            sent: 0,
        };
        p.begin();
        p
    }

    fn begin(&mut self) {
        use std::fmt::Write as _;
        self.text.clear();
        self.rows = 0;
        let _ = write!(self.text, "event: seed\ndata: {{\"seq\":{}", self.seq);
        if self.n > 0 {
            let _ = write!(self.text, ",\"part\":{}", self.n);
        }
        self.text.push_str(",\"rows\":[");
    }

    /// `rows` written into the part, which is sent, `more` after it,
    /// wherever it is full and a row of them is still to come: a part is
    /// [`SEED_PART`] and one row at most. Checked once a page, a page of
    /// rows that grew wider than the rows before it -- sized by those --
    /// made one part of about 95 MB (1 000 rows of 100 bytes, then rows of
    /// 10 KB), held as its text and its gzip at once.
    ///
    /// `last` where no row of the seed follows these.
    ///
    /// A part a row took past what a client reads of an event
    /// ([`EVENT_MOST`]) is not sent: the stream ends at it, its client told
    /// the row ([`row_past`]). Asked once a part, as it fills, not a row.
    fn push(
        &mut self,
        out: &mut impl Out,
        columns: &[String],
        page: &[Row],
        last: bool,
    ) -> std::io::Result<()> {
        use fennec_core::json::row_object_into;
        let mut rows = page.iter();
        let Some(first) = rows.next() else {
            return Ok(());
        };
        if self.rows > 0 {
            match self.full() {
                true => self.send(out, true)?,
                false => self.text.push(','),
            }
        }
        self.rows += 1;
        let at = self.text.len();
        row_object_into(&mut self.text, columns, first, None, &mut [], 0);
        self.room((self.text.len() - at).saturating_mul(rows.len()), last);
        // The rows while the part has room, and the part sent where one
        // comes past it: asked in the loop beside the row, with the send
        // inside it, a seed of 5 000 rows took 15 instructions a row more.
        loop {
            while !self.full() {
                let Some(row) = rows.next() else {
                    return Ok(());
                };
                self.text.push(',');
                self.rows += 1;
                row_object_into(&mut self.text, columns, row, None, &mut [], 0);
            }
            // Full: a part holds a row only while it was not, so only the
            // row last written can have taken it past the figure.
            if self.text.len() > EVENT_MOST - PART_END {
                return row_past(out, page[page.len() - rows.len() - 1].id);
            }
            let Some(row) = rows.next() else {
                return Ok(());
            };
            self.send(out, true)?;
            self.rows += 1;
            row_object_into(&mut self.text, columns, row, None, &mut [], 0);
        }
    }

    /// The bytes written into the parts so far, the sent ones' and this
    /// one's: what sizes the next page ([`send_seed`]). Counted a part,
    /// not a row: a seed's every row paid for its count otherwise.
    fn written(&self) -> usize {
        self.sent + self.text.len()
    }

    /// Room for `more` bytes past the text, as the first of a page's rows
    /// is written, by what it took: the part's whole room
    /// ([`PART_ROOM`]) where the rows reach it or more follow them, else
    /// theirs and an eighth -- the first row of a shape is often its
    /// shortest, its id and its numbers the fewest digits, and the rest,
    /// past a room of its size exactly, were copied into a text twice it.
    /// Reserved as every part began, a mebibyte and an
    /// eighth, each seed held it -- a live query's, one event of about 40
    /// bytes, among them; reserved once the text passed 64 KiB, a seed of
    /// 800 rows (130 KB) took 4% longer, its text doubled to 64 KiB and
    /// copied into the room, and grown by doubling alone, a part would be
    /// copied all the way to a mebibyte and doubled past it to two.
    fn room(&mut self, more: usize, last: bool) {
        let want = (self.text.len().saturating_add(more)).saturating_add(more / 8);
        let want = match last && want < SEED_PART {
            true => want,
            false => PART_ROOM,
        };
        if want > self.text.capacity() {
            self.text.reserve_exact(want - self.text.len());
        }
    }

    fn full(&self) -> bool {
        self.text.len() >= SEED_PART
    }

    /// The part sent: the last, the history after its rows, or one with
    /// `more` after it. After the rows, the head a client reads a part's
    /// `seq` and `part` from without its rows is as it was, and so is a
    /// part's end that says `more`.
    fn send(&mut self, out: &mut impl Out, more: bool) -> std::io::Result<()> {
        self.text.push(']');
        if more {
            self.text.push_str(",\"more\":true");
        } else if let Some(h) = self.history {
            self.text.push_str(",\"history\":\"");
            crate::http::push_history(&mut self.text, h);
            self.text.push('"');
        }
        self.text.push_str("}\n\n");
        out.send(self.text.as_bytes())?;
        self.n += 1;
        self.sent += self.text.len();
        self.begin();
        Ok(())
    }
}

/// The seed's rows sent from `source`, in parts ([`SEED_PART`]): `{"seq",
/// "rows", "more": true}` first, `{"seq", "part": n, "rows", "more"}` after
/// it, the last without `more` -- a seed of one part is the one event it
/// always was. A client lands it once its last part came, and lets go of
/// the parts it holds where a part without `part` comes: the seed begun
/// again. `seq` is the change the rows are at, `adopted` the images the
/// database had adopted then, `history` the history `seq` is of, which
/// the last part names after its rows where it is not the root's; a pinned
/// shape's last part waits for the lock to say the ring still reaches back
/// to it and no image came.
fn send_seed(
    out: &mut impl Out,
    db: &Arc<RwLock<Database>>,
    source: Source,
    (seq, adopted, history): (u64, u64, Option<crate::http::Fork>),
    view: &mut Option<View>,
    seen: &mut Option<Seen>,
    quiet: bool,
) -> std::io::Result<Sent> {
    let mut part = Part::new(seq, history);
    let (pin, sel, mut next, checked) = match source {
        Source::Whole(rs) => {
            if !quiet {
                let rs = rs.answered();
                part.push(out, &rs.columns, &rs.rows, true)?;
            }
            part.send(out, false)?;
            return Ok(Sent::Done);
        }
        Source::Pinned {
            pin,
            sel,
            first,
            checked,
        } => (pin, sel, first, checked),
    };
    let stmt = Statement::Select(sel);
    let (mut after, mut want, mut first) = (None, SEED_PAGE, true);
    // The rows read so far, which with the bytes they took size the next
    // page.
    let mut rows = 0usize;
    loop {
        let rs = match next.take() {
            Some(rs) => rs,
            None => match pin.query(&stmt, &page_params(after, want)) {
                None => return Ok(Sent::Again { whole: !checked }),
                Some(Err(e)) => return Ok(Sent::Failed(e)),
                Some(Ok(Response::Rows(rs))) => rs,
                Some(Ok(_)) => ResultSet::default(),
            },
        };
        let (read, done) = (rs.rows.len(), rs.rows.len() < want);
        if let Some(r) = rs.rows.last() {
            after = Some(r.id);
        }
        rows += read;
        let rs = match shown(pin.database(), rs, view, seen, first) {
            Ok(rs) => rs,
            Err(e) => return Ok(Sent::Failed(e)),
        };
        first = false;
        let before = part.written();
        if !quiet {
            let rs = rs.answered();
            part.push(out, &rs.columns, &rs.rows, done)?;
        }
        let page = part.written() - before;
        if done {
            if checked {
                let guard = crate::held::read(db);
                let overrun = seq < guard.change_horizon() || seq > guard.change_seq();
                let image = guard.adoptions() != adopted;
                if overrun || image {
                    drop(guard);
                    crate::metrics::seeded(match image {
                        true => Seeded::Image,
                        false => Seeded::Overrun,
                    });
                    return Ok(Sent::Again { whole: false });
                }
            }
            part.send(out, false)?;
            return Ok(Sent::Done);
        }
        if part.full() {
            part.send(out, true)?;
        }
        let room = SEED_PART.saturating_sub(part.text.len());
        want = next_page(room, (rows, part.written()), (read, page));
    }
}

/// The rows of a seed's next page: the `room` left in its part by the
/// bytes a row took -- of every row read so far, `(rows, bytes)`, or of
/// the last page's, `(read, page)`, where those were wider. By the
/// average alone, rows growing wider were read a page of as many as the
/// narrow ones before them would fill a part with, held decoded at once:
/// 1 000 rows of 100 bytes, then a page of 9 485 rows of 10 KB. The first
/// page of wider rows is still sized by the narrow ones; the pages after
/// it by the wide. Sized to a whole part rather than the room, a page read
/// as the part was nearly full held a part's rows past it.
fn next_page(room: usize, (rows, bytes): (usize, usize), (read, page): (usize, usize)) -> usize {
    let row = match (rows, read) {
        (0, _) | (_, 0) => 0,
        (n, r) => bytes.div_ceil(n).max(page.div_ceil(r)),
    };
    match row {
        0 => PAGE_MOST,
        w => (room / w).clamp(PAGE_FEWEST, PAGE_MOST),
    }
}

/// The last event of a stream whose token's `exp` passed: what a refused
/// request says (`access::EXPIRED_WHY`), its status, and the code a client
/// tells an expiry by (`access::EXPIRED_CODE`), for it to fetch a fresh
/// token on. A constant written once, so the stream's look pays nothing
/// for it; `access`'s tests hold it to those two.
pub const EXPIRED: &str =
    r#"{"error":"the token has expired","status":401,"code":"token_expired"}"#;

/// The wall clock a server's stream reads ([`ServerClocks`]), ms since the
/// epoch, 0 before it: the core's (`fennec_core::time::now_ms`), which a
/// simulation's build (`--cfg fennec_sim`) hands the clock its scheduler
/// set for the node it steps.
///
/// Out of line: a stream reads the time at a dozen places, and with the
/// reads that count a list's second from its answer's end, inlined at each,
/// they were 1.6 KB of fennec-server's code (`__text` +1 984 bytes against
/// +384).
#[inline(never)]
fn now_ms() -> u64 {
    fennec_core::time::now_ms().map_or(0, |ms| ms.max(0) as u64)
}

/// A change event as it is sent: its rows' JSON written straight into
/// the event's text, as a seed's part is ([`Part`]). Written into a string
/// of their own, copied into the change's and that into the event's, a
/// block's rows were three copies of their JSON, two alive at once, on
/// every stream it was sent to.
fn change_event(b: &ChangeBatch) -> String {
    let mut out = String::with_capacity(64);
    out.push_str("event: change\ndata: {\"seq\":");
    crate::http::push_number(&mut out, b.seq);
    out.push_str(",\"puts\":");
    // Room for the event's end beside the rows', so it is not grown again
    // for it.
    api::push_rows_json(&mut out, &b.puts, 32 + 21 * b.dels.len());
    push_dels(&mut out, &b.dels);
    out.push_str(",\"schema\":");
    out.push_str(if b.schema_changed { "true" } else { "false" });
    out.push_str("}\n\n");
    out
}

/// A change's `dels`, its key and all.
fn push_dels(out: &mut String, dels: &[DocId]) {
    out.push_str(",\"dels\":[");
    for (i, id) in dels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        crate::http::push_number(out, *id);
    }
    out.push(']');
}

/// The `error` event of `e`, written as one text.
fn error_event(out: &mut impl Out, e: &Error) -> std::io::Result<()> {
    let mut text = String::from("event: error\ndata: {\"error\":");
    fennec_core::json::escape_into(&mut text, &e.to_string());
    text.push_str("}\n\n");
    out.send(text.as_bytes())
}

/// A single SSE event. `data` is single-line JSON, so no line splitting is
/// needed -- the JSON encoder never produces a `\n`.
fn event(out: &mut impl Out, name: &str, data: &str) -> std::io::Result<()> {
    let mut text = String::with_capacity(name.len() + data.len() + 16);
    for piece in ["event: ", name, "\ndata: ", data, "\n\n"] {
        text.push_str(piece);
    }
    out.send(text.as_bytes())
}

/// A stream's events as they go out: as written, or where its client takes
/// gzip each a piece of one member, deflated alone past `--http-gzip`'s
/// bytes and stored under them, ending on a byte its client's inflater
/// reads whole ([`crate::gzip::Stream`]). Between events it holds the
/// member's CRC and length and nothing else: no window, no tables, however
/// many streams are open (docs/design/http.md#compressed-answers).
struct Events<'a> {
    conn: &'a crate::conn::Conn,
    gz: Option<(crate::gzip::Stream, usize)>,
    /// A write failed: the client gone or stalled past
    /// `stream_write_timeout`, so the member's end is not written after.
    broken: bool,
}

impl Out for Events<'_> {
    /// `bytes` out and flushed: an event, a seed's part, or the
    /// keep-alive's comment.
    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut out = self.conn;
        let sent = match &mut self.gz {
            None => out.write_all(bytes),
            Some((stream, min)) => {
                let mut piece = Vec::with_capacity(bytes.len() / 4 + 16);
                stream.piece(bytes, *min, &mut piece);
                out.write_all(&piece)
            }
        }
        .and_then(|()| out.flush());
        self.broken |= sent.is_err();
        sent
    }
}

impl Drop for Events<'_> {
    /// The member's end, where the stream ends with its client still
    /// there: an inflater that holds a member cut short for an error
    /// (Node's zlib, Go's `gzip.Reader`) reads the end it is. Not after a
    /// failed write: a stalled client would hold the stream's slot another
    /// `stream_write_timeout` for it.
    fn drop(&mut self) {
        if let (Some((stream, _)), false) = (&self.gz, self.broken) {
            let mut end = Vec::with_capacity(10);
            stream.finish(&mut end);
            let mut out = self.conn;
            let _ = out.write_all(&end).and_then(|()| out.flush());
        }
    }
}

/// A stream's head; `at` where the database stood as the stream opened,
/// which its head names: the change its seed is at or after, and the
/// history every event's `seq` is a change of. A refusal is answered whole
/// in its place, as every route's is (`Response::write`). Where `gzip`,
/// the head says `Content-Encoding: gzip` and the member's own header goes
/// with it, the member begun.
fn write_head(
    out: &mut &crate::conn::Conn,
    cfg: &Config,
    at: crate::At,
    gzip: bool,
) -> std::io::Result<Option<crate::gzip::Stream>> {
    // `X-Accel-Buffering: no` turns off proxy buffering (nginx); otherwise
    // events pile up, arrive in bulk, and the stream stops being "live".
    let mut head = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Cache-Control: no-cache, no-transform\r\nConnection: close\r\n\
         X-Accel-Buffering: no\r\nFennec-Seq: ",
    );
    crate::http::push_number(&mut head, at.seq);
    head.push_str("\r\n");
    // The root's history names nothing, as every answer's does.
    if let Some(h) = at.history {
        head.push_str("Fennec-History: ");
        crate::http::push_history(&mut head, h);
        head.push_str("\r\n");
    }
    // Every answer's CORS headers, not the origin alone: without
    // `Access-Control-Expose-Headers` a page on another origin could not
    // read the head's `Fennec-History`.
    if let Some(origin) = &cfg.cors {
        crate::cors::push_into(&mut head, origin);
    }
    crate::request_id::with(|id| {
        if !id.is_empty() {
            head.push_str(&format!("{}: {id}\r\n", crate::request_id::HEADER));
        }
    });
    crate::audit::push_verified(&mut head);
    // `Vary` only where the stream is compressed: nothing keeps a stream
    // (`no-cache`), and one sent as it is is every client's.
    if gzip {
        head.push_str("Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n");
    }
    head.push_str("\r\n");
    let mut head = head.into_bytes();
    let stream = gzip.then(|| crate::gzip::Stream::start(&mut head));
    out.write_all(&head)?;
    out.flush()?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list answered again holds what it held when its values are the
    /// same in any order: by position, an inner `get` reading its rows in
    /// another order ran the shape again for nothing.
    #[test]
    fn a_list_answered_in_another_order_has_not_moved() {
        let filter = |w: &str| match fennec_ql::parse_one(&format!("get t where {w}")).unwrap() {
            Statement::Select(s) => s.filter,
            _ => unreachable!(),
        };
        let a = filter(r#"msg in ["a", "b", "c"] and n > 1"#);
        assert!(same_answer(&a, &a));
        assert!(same_answer(
            &a,
            &filter(r#"msg in ["c", "a", "b"] and n > 1"#)
        ));
        for other in [
            r#"msg in ["a", "b", "d"] and n > 1"#,
            r#"msg in ["a", "b"] and n > 1"#,
            r#"msg in ["c", "a", "b"] and n > 2"#,
            r#"tag in ["c", "a", "b"] and n > 1"#,
        ] {
            assert!(!same_answer(&a, &filter(other)), "{other}");
        }
        assert!(!same_answer(&a, &None));
        assert!(same_answer(&None, &None));
    }

    /// Lists a pin answered hold under a later lock while nothing they
    /// read was written and no row of it reached its time since they were
    /// answered, or, reading the time, [`CLOCK_EVERY`] passed since the
    /// read answering them ended: their time is when they were answered.
    /// Worked out from when the lock found them, a note reaching its time
    /// between left the seed's lists holding it, and the stream no wake
    /// for it. Counted from when they were answered, lists taking a second
    /// to answer were due as their read ended, an idle stream answering
    /// them back to back.
    #[test]
    fn kept_lists_hold_while_what_they_read_stands() {
        let mut db = Database::new();
        let t1 = now_ms() as i64;
        for sql in [
            "create collection notes (title text, at timestamp @ttl(1s))".to_string(),
            "create collection board (msg text)".to_string(),
            // b1's note reaches its time at t1 + 1 500.
            format!(
                r#"put notes [{{title: "a1", at: {}}}, {{title: "b1", at: {}}}]"#,
                t1 + 3_600_000,
                t1 + 500
            ),
        ] {
            db.execute(&fennec_ql::parse_one(&sql).unwrap()).unwrap();
        }
        let mut r = Reach {
            rules: None,
            collection: "board".into(),
            shape: None,
            project: None,
            reads: vec!["notes".into()],
            clock: false,
            next: None,
            stored: false,
        };
        let kept = |db: &Database, ended: i64| Kept {
            at: db.change_seq(),
            images: db.adoptions(),
            now: t1,
            ended,
            answered: (None, None, None),
        };
        let k = kept(&db, t1);
        assert_eq!(r.next_after(&db, t1, t1), Some(t1 + 1_500));
        // A row's time is counted from when the lists were answered, not
        // from when their read ended.
        assert_eq!(r.next_after(&db, t1, t1 + 1_200), Some(t1 + 1_500));
        assert!(k.holds(&db, &r, t1 + 1_000));
        assert!(!k.holds(&db, &r, t1 + 1_500), "b1 reached its time");
        // A write to what the stream reads alone, the lists moved.
        db.execute(&fennec_ql::parse_one(r#"put board {msg: "x"}"#).unwrap())
            .unwrap();
        assert!(k.holds(&db, &r, t1 + 1_000));
        db.execute(&fennec_ql::parse_one(r#"put notes {title: "c1"}"#).unwrap())
            .unwrap();
        assert!(!k.holds(&db, &r, t1 + 1_000));
        // Reading the time, a second from when their read ended.
        let k = kept(&db, t1);
        r.clock = true;
        assert_eq!(r.next_after(&db, t1, t1), Some(t1 + CLOCK_EVERY));
        assert!(k.holds(&db, &r, t1 + CLOCK_EVERY - 1));
        assert!(!k.holds(&db, &r, t1 + CLOCK_EVERY));
        // Their read ending 300 ms after they were answered, a second from
        // then, before b1's note reaches its time.
        let slow = t1 + 300;
        assert_eq!(r.next_after(&db, t1, slow), Some(slow + CLOCK_EVERY));
        let k = kept(&db, slow);
        assert!(k.holds(&db, &r, slow + CLOCK_EVERY - 1));
        assert!(!k.holds(&db, &r, slow + CLOCK_EVERY));
        // Due by a write to what they read, or by the time: reading the
        // time, a write to anything else does not answer them again.
        let since = db.change_seq();
        r.next = r.next_after(&db, t1, t1);
        db.execute(&fennec_ql::parse_one(r#"put board {msg: "y"}"#).unwrap())
            .unwrap();
        assert!(!r.due(&db, since, t1 + 10));
        assert!(r.due(&db, since, t1 + CLOCK_EVERY));
        db.execute(&fennec_ql::parse_one(r#"put notes {title: "d1"}"#).unwrap())
            .unwrap();
        assert!(r.due(&db, since, t1 + 10));
    }

    // ------------------------------------- the step, without a socket

    /// Clocks a test moves by hand: `ms` the wall's milliseconds, and the
    /// monotonic moment that many past `base`.
    struct HandClocks {
        ms: std::cell::Cell<u64>,
        base: Instant,
    }

    impl Clocks for HandClocks {
        fn at_ms(&self) -> u64 {
            self.ms.get()
        }
        fn moment(&self) -> Instant {
            self.base + Duration::from_millis(self.ms.get())
        }
    }

    /// A stream's turns taken as a simulation takes them, with no socket,
    /// no thread and no wait: its events sent into a buffer, and the time
    /// read through the clocks it is handed, never the system's. Its seed
    /// goes out as it starts, a write as a change at the next turn, a row
    /// reaching its time as a deletion once the handed clock passes it with
    /// no write, and the keep-alive once `stream_keepalive` passed on that
    /// clock alone; each turn says how long to wait -- till the next row's
    /// time, or the keep-alive's -- and the shutdown and the tenant's close
    /// end it.
    #[test]
    fn a_streams_turns_are_taken_on_the_clocks_it_is_handed() {
        // A wall clock 70 years ahead of the system's (2096): a read of the
        // system's clock in the step tells no row's time here, and of its
        // monotonic clock no keep-alive.
        let t0: u64 = 4_000_000_000_000;
        let mut db = Database::new();
        db.set_clock(Some(t0 as i64));
        for q in [
            "create collection notes (title text, at timestamp @ttl(1s))".to_string(),
            // `a` reaches its time at t0 + 1 000.
            format!(
                r#"put notes [{{title: "a", at: {t0}}}, {{title: "b", at: {}}}]"#,
                t0 + 3_600_000
            ),
        ] {
            db.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        let write = |q: &str| {
            let mut g = db.write().unwrap();
            g.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        };
        let req = Request {
            method: crate::http::Method::Get,
            target: "/notes/changes".into(),
            path: "/notes/changes".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
            keep_alive: true,
        };
        let (cfg, hub) = (Config::default(), Hub::new());
        let clocks = HandClocks {
            ms: std::cell::Cell::new(t0),
            base: Instant::now(),
        };
        let at = |ms: u64| {
            clocks.ms.set(ms);
            db.write().unwrap().set_clock(Some(ms as i64));
        };
        let text = |out: &mut Vec<u8>| String::from_utf8(std::mem::take(out)).unwrap();
        let waits = |turn: Turn| match turn {
            Turn::Wait { timeout, .. } => timeout,
            Turn::End => panic!("the stream ended"),
        };
        let never = || false;

        let mut out = Vec::new();
        let opened = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
        let mut s = opened.start(&db, &mut out, &clocks).expect("it seeds");
        let seed = text(&mut out);
        assert!(
            seed.starts_with("event: seed\n") && seed.contains(r#""a""#) && seed.contains(r#""b""#),
            "{seed}"
        );
        // Nothing written: nothing sent, and a wait till `a`'s time.
        let wait = waits(s.turn(&db, &cfg, &hub, &mut out, &clocks, never));
        assert_eq!(
            (text(&mut out), wait),
            (String::new(), Duration::from_secs(1))
        );
        write(&format!(
            r#"put notes {{title: "c", at: {}}}"#,
            t0 + 3_600_000
        ));
        let wait = waits(s.turn(&db, &cfg, &hub, &mut out, &clocks, never));
        let change = text(&mut out);
        assert!(
            change.starts_with("event: change\n") && change.contains(r#""c""#),
            "{change}"
        );
        assert_eq!(wait, Duration::from_secs(1));
        // Past `a`'s time on the handed clock: told as a deletion, no write
        // between, and the next row's time an hour off, so the keep-alive's
        // wait is the turn's. Its id read first: past its time, no read
        // finds it.
        let a = match db.read().unwrap().query(
            &fennec_ql::parse_one(r#"get notes where title = "a""#).unwrap(),
            &[],
        ) {
            Ok(Response::Rows(rs)) => rs.rows[0].id,
            other => panic!("{other:?}"),
        };
        at(t0 + 1_500);
        let wait = waits(s.turn(&db, &cfg, &hub, &mut out, &clocks, never));
        let gone = text(&mut out);
        assert!(gone.contains(&format!(r#""dels":[{a}]"#)), "{gone}");
        assert_eq!(wait, cfg.stream_keepalive);
        // The keep-alive once its time passed on the handed clock alone.
        at(t0 + 1_500 + cfg.stream_keepalive.as_millis() as u64 - 1);
        let wait = waits(s.turn(&db, &cfg, &hub, &mut out, &clocks, never));
        assert_eq!(
            (text(&mut out), wait),
            (String::new(), Duration::from_millis(1))
        );
        at(t0 + 1_500 + cfg.stream_keepalive.as_millis() as u64);
        let wait = waits(s.turn(&db, &cfg, &hub, &mut out, &clocks, never));
        assert_eq!(
            (text(&mut out), wait),
            (": keepalive\n\n".to_string(), cfg.stream_keepalive)
        );
        // The shutdown ends it with nothing sent; the tenant's close says so.
        assert!(matches!(
            s.turn(&db, &cfg, &hub, &mut out, &clocks, || true),
            Turn::End
        ));
        assert_eq!(text(&mut out), "");
        hub.close();
        assert!(matches!(
            s.turn(&db, &cfg, &hub, &mut out, &clocks, never),
            Turn::End
        ));
        assert!(text(&mut out).contains("the tenant was closed on this node"));
    }

    /// A stream resumed at `since` goes on from it only where the history
    /// its request names still holds that change ([`resumes`]): a server
    /// back from a power loss at change 3 forked there
    /// (`replication::settle_run`), and its 4 to 6 are not the ones a
    /// stream from before was sent. Resumed from the ring at 5, that stream
    /// was never told of the new 4 and 5 (F3, docs/design/simulation.md).
    /// The seed names the history its change is of, for the client to
    /// resume on.
    #[test]
    fn a_stream_resumed_past_a_lost_tail_is_seeded_again() {
        let mut db = Database::new();
        let run = |db: &mut Database, q: &str| {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        };
        run(&mut db, "create collection t (n int)");
        run(&mut db, "put t {n: 1}");
        let at = db.change_seq();
        db.fork(0xfeed_0000_0000_0001).unwrap();
        for q in ["put t {n: 2}", "put t {n: 3}", "put t {n: 4}"] {
            run(&mut db, q);
        }
        let now = db.change_seq();
        let mut fork = String::new();
        crate::http::push_history(&mut fork, crate::http::history_of(&db).unwrap());
        let db = Arc::new(RwLock::new(db));
        // What the stream's start sent: a seed, or nothing where it resumed.
        let opened = |since: Option<u64>, headers: &[(&str, &str)]| {
            let req = Request {
                method: crate::http::Method::Get,
                target: "/t/changes".into(),
                path: "/t/changes".into(),
                query: since
                    .map(|n| vec![("since".to_string(), n.to_string())])
                    .unwrap_or_default(),
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body: Vec::new(),
                keep_alive: true,
            };
            let mut out = Vec::new();
            let o = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
            o.start(&db, &mut out, &ServerClocks).expect("it starts");
            String::from_utf8(out).unwrap()
        };
        let seeded = |since, headers: &[(&str, &str)]| {
            opened(Some(since), headers).starts_with("event: seed\n")
        };
        let seed = opened(None, &[]);
        assert!(
            seed.starts_with(&format!("event: seed\ndata: {{\"seq\":{now},\"rows\":["))
                && seed.ends_with(&format!("],\"history\":\"{fork}\"}}\n\n")),
            "{seed}"
        );
        // Counted as a resume, every test's seeds in the process's counters.
        let resumes = crate::metrics::seeds(Seeded::Resume);
        assert!(
            seeded(now - 1, &[]),
            "a cursor past the fork, named by no history, resumed"
        );
        assert!(crate::metrics::seeds(Seeded::Resume) > resumes);
        assert!(!seeded(at, &[]), "the root's own cursor seeded again");
        assert!(
            !seeded(now - 1, &[("fennec-history", &fork)]),
            "the fork's cursor seeded again"
        );
        assert!(
            seeded(now - 1, &[("fennec-after", "1"), ("fennec-history", &fork)]),
            "beside Fennec-After, the header was read as since's history"
        );
        // Named after the cursor, beside Fennec-After too: Go's and .NET's.
        let after = |since: String, headers: &[(&str, &str)]| {
            let req = Request {
                method: crate::http::Method::Get,
                target: "/t/changes".into(),
                path: "/t/changes".into(),
                query: vec![("since".to_string(), since)],
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body: Vec::new(),
                keep_alive: true,
            };
            let mut out = Vec::new();
            let o = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
            o.start(&db, &mut out, &ServerClocks).expect("it starts");
            String::from_utf8(out).unwrap().starts_with("event: seed\n")
        };
        let ahead = format!("{}@{fork}", now - 1);
        assert!(
            !after(
                ahead.clone(),
                &[("fennec-after", "1"), ("fennec-history", "1-1")]
            ),
            "the fork's cursor named after it, beside Fennec-After, seeded again"
        );
        assert!(
            !after(ahead, &[]),
            "the fork's cursor named after it seeded again"
        );
        assert!(
            after(format!("{}@{fork}", now - 1).replace('@', "@x"), &[]),
            "a history after the cursor the server cannot read resumed"
        );
        assert!(
            after(format!("{}", now - 1), &[("fennec-after", "1")]),
            "a cursor past the fork, named by no history beside Fennec-After, resumed"
        );
        assert!(
            seeded(at, &[("fennec-history", "1-")]),
            "a history the server cannot read resumed"
        );
        assert!(
            seeded(now + 1, &[("fennec-history", &fork)]),
            "a cursor ahead of the server resumed"
        );
    }

    /// A stream resumed at its cursor stands on the images the database had
    /// adopted as its `since` was judged ([`Opened::open`]): an image
    /// adopted between that and its start, landing at the very change the
    /// cursor names, where the ring shows nothing, seeds it again at its
    /// first turn. Read again as the stream started, under a lock of its
    /// own, the adoptions counted that image as one it had been sent, and
    /// the rows the image replaced were never told.
    #[test]
    fn an_image_adopted_as_a_resumed_stream_starts_seeds_it_again() {
        let made = |title: &str| {
            let mut db = Database::new();
            for q in [
                "create collection t (title text)".to_string(),
                format!(r#"put t {{title: "{title}"}}"#),
            ] {
                db.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
            }
            db
        };
        let db = Arc::new(RwLock::new(made("one")));
        let at = db.read().unwrap().change_seq();
        let req = Request {
            method: crate::http::Method::Get,
            target: "/t/changes".into(),
            path: "/t/changes".into(),
            query: vec![("since".to_string(), at.to_string())],
            headers: Vec::new(),
            body: Vec::new(),
            keep_alive: true,
        };
        let opened = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
        // The same id titled otherwise, at the same change.
        let image = made("uno").snapshot();
        let mut fresh = Database::new();
        fresh.load(&image).unwrap();
        {
            let mut g = db.write().unwrap();
            assert_eq!(fresh.change_seq(), g.change_seq());
            g.adopt(fresh, &image).unwrap();
        }
        let images = crate::metrics::seeds(Seeded::Image);
        let mut out = Vec::new();
        let mut s = opened
            .start(&db, &mut out, &ServerClocks)
            .expect("it resumes");
        assert!(out.is_empty(), "resumed, nothing sent as it starts");
        let (cfg, hub) = (Config::default(), Hub::new());
        let turn = s.turn(&db, &cfg, &hub, &mut out, &ServerClocks, || false);
        assert!(matches!(turn, Turn::Wait { .. }));
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("event: seed\n") && text.contains(r#""uno""#),
            "{text}"
        );
        assert!(crate::metrics::seeds(Seeded::Image) > images);
    }

    /// Changes whose event would pass the figure every client reads an
    /// event to go as a seed in parts, which a client lands as one block;
    /// under it, as the change they are. [`EVENT_MOST`] is two mebibytes
    /// in a test.
    #[test]
    fn changes_past_the_figure_go_as_a_seed_in_parts() {
        let mut db = Database::new();
        db.execute(&fennec_ql::parse_one("create collection t (title text)").unwrap())
            .unwrap();
        let db = Arc::new(RwLock::new(db));
        let put = |n: usize, width: usize| {
            let doc = format!(r#"{{title: "{}"}}"#, "x".repeat(width));
            let q = format!("put t [{}]", vec![doc; n].join(","));
            db.write()
                .unwrap()
                .execute(&fennec_ql::parse_one(&q).unwrap())
                .unwrap();
        };
        let req = Request {
            method: crate::http::Method::Get,
            target: "/t/changes".into(),
            path: "/t/changes".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
            keep_alive: true,
        };
        let opened = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
        let mut out = Vec::new();
        let mut s = opened
            .start(&db, &mut out, &ServerClocks)
            .expect("it starts");
        let (cfg, hub) = (Config::default(), Hub::new());
        let mut turn = |out: &mut Vec<u8>| {
            out.clear();
            let t = s.turn(&db, &cfg, &hub, out, &ServerClocks, || false);
            assert!(matches!(t, Turn::Wait { .. }));
            String::from_utf8(std::mem::take(out)).unwrap()
        };
        put(10, 1_000);
        let text = turn(&mut out);
        assert!(text.starts_with("event: change\n"), "{}", &text[..64]);
        assert_eq!(text.matches(r#""title":"x"#).count(), 10);
        // 600 rows of 4 KiB: past the figure as one event.
        let overruns = crate::metrics::seeds(Seeded::Overrun);
        put(600, 4_096);
        let text = turn(&mut out);
        let events: Vec<&str> = text.split_terminator("\n\n").collect();
        for e in &events {
            assert!(e.starts_with("event: seed\n"), "{}", &e[..64]);
            assert!(e.len() <= EVENT_MOST, "{}", e.len());
        }
        assert!(events.len() > 1, "{} parts", events.len());
        assert_eq!(text.matches(r#""title":"x"#).count(), 610);
        assert!(crate::metrics::seeds(Seeded::Overrun) > overruns);
        // The stream goes on from the seed's change.
        put(1, 10);
        assert!(turn(&mut out).starts_with("event: change\n"));
    }

    /// A row whose JSON alone passes the figure is never sent: its seed
    /// ends there with an `error` naming the row and a wait, every event
    /// before it within the figure. 400 000 control bytes, one put far
    /// under any body's bound, are 2.4 MB of JSON, six bytes for one;
    /// sent, every client read two mebibytes (in a test) of it, ended the
    /// stream and opened it again at its backoff, for good. A change
    /// carrying it goes as a seed, which ends so too.
    #[test]
    fn a_row_past_the_figure_ends_its_seed_named() {
        let mut db = Database::new();
        db.execute(&fennec_ql::parse_one("create collection t (title text)").unwrap())
            .unwrap();
        let db = Arc::new(RwLock::new(db));
        let put = |title: &str| {
            let q = format!(r#"put t {{title: "{title}"}}"#);
            db.write()
                .unwrap()
                .execute(&fennec_ql::parse_one(&q).unwrap())
                .unwrap();
        };
        let long = "\u{1}".repeat(400_000);
        let req = Request {
            method: crate::http::Method::Get,
            target: "/t/changes".into(),
            path: "/t/changes".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
            keep_alive: true,
        };
        let ended = |text: &str| {
            let events: Vec<&str> = text.split_terminator("\n\n").collect();
            for e in &events {
                assert!(e.len() <= EVENT_MOST, "{}", e.len());
            }
            let last = events.last().expect("an event");
            assert!(last.starts_with("event: error\n"), "{}", &last[..64]);
            assert!(last.contains("row 2's JSON passes the 2 MiB"), "{last}");
            assert!(last.ends_with(&format!(r#""retry_after":{ROW_PAST_RETRY}}}"#)));
        };
        // A change carrying it: a seed instead, which ends at it.
        let opened = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
        let mut out = Vec::new();
        put("short");
        let mut s = opened
            .start(&db, &mut out, &ServerClocks)
            .expect("it starts");
        out.clear();
        put(&long);
        let (cfg, hub) = (Config::default(), Hub::new());
        let turn = s.turn(&db, &cfg, &hub, &mut out, &ServerClocks, || false);
        assert!(matches!(turn, Turn::End));
        ended(&String::from_utf8(std::mem::take(&mut out)).unwrap());
        // A stream opened over it: its seed ends at it, the row before it
        // sent in no part.
        let opened = Opened::open(&db, &req, &Who::Full).ok().expect("it opens");
        assert!(opened.start(&db, &mut out, &ServerClocks).is_none());
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("event: seed"), "{}", &text[..64]);
        ended(&text);
    }

    /// A seed's next page is sized by its widest rows: every row read so
    /// far, or the last page's where those were wider. By the average
    /// alone, 1 000 rows of 100 bytes and then a page of 100 rows of 10 KB
    /// had the next page read 1 038 rows of 10 KB, 10 MB decoded at once,
    /// where 103 fill the part.
    #[test]
    fn a_seeds_next_page_is_sized_by_its_widest_rows() {
        // A room of its own, not `SEED_PART`'s: a simulation's is 1 KiB.
        let room = 1_038_576;
        let average = (1_100, 100_000 + 1_000_000);
        assert_eq!(next_page(room, average, (100, 1_000_000)), room / 10_000);
        // Rows growing narrower: the average, which is the wider.
        assert_eq!(next_page(room, average, (100, 1_000)), room / 1_000);
        // Bounds, and a quiet stream's rows, which take no bytes.
        assert_eq!(next_page(room, (1, 1 << 30), (1, 1 << 30)), PAGE_FEWEST);
        assert_eq!(next_page(room, (1 << 20, 1), (1 << 20, 1)), PAGE_MOST);
        assert_eq!(next_page(room, (5, 0), (5, 0)), PAGE_MOST);
    }

    /// A seed's part is sent once it is full and a row is still to come, so
    /// no part holds more than [`SEED_PART`] and a row, however wide the
    /// rows; a short seed is one event, its text reserved as it grows.
    #[test]
    fn a_part_holds_a_part_and_a_row_at_most() {
        let columns = vec!["title".to_string()];
        let row = |id: u64, width: usize| Row {
            id,
            values: vec![Value::Text("x".repeat(width))],
            score: None,
        };
        let rows: Vec<Row> = (1..=100)
            .map(|i| row(i, 100))
            .chain((101..=400).map(|i| row(i, 10_000)))
            .collect();
        let mut out = Vec::new();
        let mut part = Part::new(7, None);
        part.push(&mut out, &columns, &rows, true).unwrap();
        part.send(&mut out, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        let events: Vec<&str> = text.split_terminator("\n\n").collect();
        assert!(events.len() > 2, "{} parts", events.len());
        for (i, e) in events.iter().enumerate() {
            let data = e
                .strip_prefix("event: seed\ndata: ")
                .expect("a seed's part");
            assert!(
                data.len() <= SEED_PART + 10_000 + 64,
                "part {i}: {}",
                data.len()
            );
            assert_eq!(data.ends_with(r#","more":true}"#), i + 1 < events.len());
        }
        assert_eq!(text.matches(r#"{"title":"#).count(), rows.len());
        // A short seed's text holds its rows; one whose rows follow, a
        // part's room.
        let mut short = Part::new(7, None);
        short
            .push(&mut Vec::new(), &columns, &rows[..3], true)
            .unwrap();
        assert!(short.text.capacity() < 1_024, "{}", short.text.capacity());
        let mut long = Part::new(7, None);
        long.push(&mut Vec::new(), &columns, &rows[..3], false)
            .unwrap();
        assert!(long.text.capacity() >= PART_ROOM);
    }

    /// A replica that takes an image can land on a lower change than it
    /// held. The hub has to follow it down: kept at the old high mark, it
    /// told every stream reseeded at the new one that a write was waiting,
    /// and the stream spun on empty batches until writes caught up.
    #[test]
    fn the_mark_follows_the_database_down() {
        let hub = Hub::new();
        hub.notify(1000);
        hub.notify(900);
        let t = std::time::Instant::now();
        let member = hub.join();
        assert_eq!(
            hub.wait(
                &member,
                900,
                Duration::from_millis(50),
                &AtomicBool::new(false)
            ),
            900
        );
        assert!(t.elapsed() >= Duration::from_millis(40));
    }

    /// A stream's client that moves stirs its group of the hub alone, and
    /// ends its stream's wait alone. Every stream on the hub's one
    /// `Condvar`, each of a wave's closes woke a hub of 1 000 streams to
    /// turns that found nothing: 1.56 ms of the node's CPU a close. Here
    /// two groups wait; a stir rings the first's bell alone -- 32 wakes, 64
    /// with the stir ringing the whole hub -- and ends one wait, the 31
    /// woken with it waiting on; a write ends every wait, each group rung,
    /// a group a stir woke too. A wake is counted where a ring made it
    /// (`bell::Bell`, every wake of a group's `Condvar` but the platform's):
    /// the platform wakes a wait of its own as well -- Windows' `Condvar`
    /// (`WaitOnAddress`) returns with nothing told -- and every return
    /// counted as the stir's, a Windows runner's stir "woke 96 of 64". The
    /// platform here wakes every wait before the stir and the other
    /// group's as the stir rings, ending none; the stir's own ring wakes
    /// its group. The waits are two minutes long, so a wake missed is a
    /// wait not ended in the test's minute, never one its time ended; a
    /// failed assertion closes the hub, or the scope, joining the waits,
    /// held the test that long.
    #[test]
    fn a_stir_wakes_its_group_and_ends_its_streams_wait_alone() {
        fn until(what: &str, done: impl Fn() -> bool) {
            let end = Instant::now() + Duration::from_secs(60);
            while !done() {
                assert!(Instant::now() < end, "{what} within a minute");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        /// Closes its hub as it drops, a failed assertion's unwinding too:
        /// every wait ends.
        struct Closing<'a>(&'a Hub);
        impl Drop for Closing<'_> {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        let hub = Hub::new();
        let n = 2 * GROUP;
        let members: Vec<Member> = (0..n).map(|_| hub.join()).collect();
        {
            let m = hub.marked();
            assert_eq!(m.groups.len(), 2, "{n} streams in groups");
            assert!(!Arc::ptr_eq(&m.groups[0].cv, &m.groups[1].cv));
            for (i, member) in members.iter().enumerate() {
                assert_eq!(member.group, i / GROUP, "stream {i}'s group");
                assert!(
                    Arc::ptr_eq(&member.cv, &m.groups[member.group].cv),
                    "stream {i} waits on its group's Condvar"
                );
            }
        }
        // Each group's waits, counted under the hub's lock as one begins
        // and until it is back: a wait the platform woke is counted still.
        let waiting = || {
            let m = hub.marked();
            m.groups.iter().map(|g| g.waiting).collect::<Vec<_>>()
        };
        // One of each group's bell's counts, read under the hub's lock.
        let counted = |count: fn(&bell::Counts) -> &AtomicUsize| {
            let m = hub.marked();
            (m.groups.iter())
                .map(|g| count(&g.cv.counts).load(Ordering::SeqCst))
                .collect::<Vec<_>>()
        };
        let moved: Vec<AtomicBool> = (0..n).map(|_| AtomicBool::new(false)).collect();
        let ended = AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let _closing = Closing(&hub);
            for (i, (member, moved)) in members.iter().zip(&moved).enumerate() {
                let (hub, ended, tx) = (&hub, &ended, tx.clone());
                s.spawn(move || {
                    let seq = hub.wait(member, 0, Duration::from_secs(120), moved);
                    ended.fetch_add(1, Ordering::SeqCst);
                    let _ = tx.send((i, seq));
                });
            }
            until("every stream waiting", || waiting() == [GROUP, GROUP]);
            for g in &hub.marked().groups {
                g.cv.platform_wake();
            }
            // Each back to its wait, or a wait one ended.
            until("the platform's wakes back", || {
                counted(|c| &c.unasked).iter().sum::<usize>() >= n
                    && (waiting() == [GROUP, GROUP] || ended.load(Ordering::SeqCst) > 0)
            });
            assert_eq!(
                ended.load(Ordering::SeqCst),
                0,
                "the platform's wakes ended waits"
            );
            moved[0].store(true, Ordering::SeqCst);
            hub.stir(members[0].group);
            hub.marked().groups[1].cv.platform_wake();
            // Every wait a ring reached back, the stirred stream's ended:
            // a stir's ring of another group is counted, not raced.
            until("the stirred group woken", || {
                ended.load(Ordering::SeqCst) == 1 && counted(|c| &c.owed) == [0, 0]
            });
            let rung = counted(|c| &c.rung);
            assert_eq!(rung, [1, 0], "a stir rang its stream's group alone");
            // Each wait of its group, the stirred stream's too unless the
            // platform woke that one to its flag first.
            let woken = counted(|c| &c.woken);
            assert!(
                (GROUP - 1..=GROUP).contains(&woken[0]) && woken[1] == 0,
                "a stir for one stream woke {woken:?} of {n} streams' waits \
                 (the platform {:?})",
                counted(|c| &c.unasked)
            );
            let ended_by_stir = ended.load(Ordering::SeqCst);
            assert_eq!(
                ended_by_stir, 1,
                "a stir for one stream ended {ended_by_stir} waits"
            );
            assert_eq!(
                rx.recv().unwrap(),
                (0, 0),
                "the stirred stream's wait ended"
            );
            hub.mark(1);
            for _ in 1..n {
                let (i, seq) = rx
                    .recv_timeout(Duration::from_secs(60))
                    .expect("a write ended every wait");
                assert_eq!(seq, 1, "stream {i}'s wait ended before the write");
            }
        });
        drop(members);
        assert!(hub.marked().groups.iter().all(|g| g.members == 0
            && g.waiting == 0
            && g.cv.counts.owed.load(Ordering::SeqCst) == 0));
    }

    /// A stream of a token whose read rule names the fields it shows is
    /// sent no row a write left showing what it showed, whatever its own
    /// `select`: one naming shown fields alone left no column to mask, kept
    /// no digest and was sent every write to its rows -- a keeper told when
    /// another kindled a hex, its `heat` withheld (Wickfen's F1). Nor is a
    /// live query's stream (`where=false`) woken by such a write. A write
    /// to a shown field reaches each; a stream whose token is withheld
    /// nothing of the collection -- unscoped, or fielded on another -- is
    /// sent every write to its rows, as it chose. Turn by turn, so the
    /// withheld write is looked at alone, never in one batch with the next.
    #[test]
    fn a_streams_own_select_opens_nothing_a_rule_withholds() {
        let access = crate::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "board read(hex, state) for keeper\nboard read for owner\nnotes read(title) for owner\n",
        )
        .unwrap();
        let who = |claims: &str| {
            let token = access.mint(claims).unwrap();
            Who::Scoped(Arc::new(access.scope(&token, 0).unwrap()))
        };
        let (keeper, owner) = (
            who(r#"{"sub":"kB","role":"keeper"}"#),
            who(r#"{"sub":"o","role":"owner"}"#),
        );
        let mut db = Database::new();
        for q in [
            "create collection board (hex int @unique, state text, heat int)",
            "create collection notes (title text, body text)",
            r#"put board [{hex: 1, state: "open", heat: 0}, {hex: 2, state: "open", heat: 0}]"#,
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        let write = |q: &str| {
            let mut g = db.write().unwrap();
            g.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        };
        let (cfg, hub) = (Config::default(), Hub::new());
        let never = || false;
        let open = |who: &Who, query: &[(&str, &str)]| {
            let req = Request {
                method: crate::http::Method::Get,
                target: "/board/changes".into(),
                path: "/board/changes".into(),
                query: (query.iter())
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                headers: Vec::new(),
                body: Vec::new(),
                keep_alive: true,
            };
            let mut out = Vec::new();
            let o = Opened::open(&db, &req, who).ok().expect("it opens");
            let s = o.start(&db, &mut out, &ServerClocks).expect("it seeds");
            assert!(out.starts_with(b"event: seed\n"));
            s
        };
        let shown = [("select", "hex,state")];
        let mut streams = [
            ("a keeper's select of shown fields", open(&keeper, &shown)),
            ("a keeper's whole rows", open(&keeper, &[])),
            (
                "a keeper's live query",
                open(&keeper, &[("select", "id"), ("where", "false")]),
            ),
            ("the server's select", open(&Who::Full, &shown)),
            ("an owner's select", open(&owner, &shown)),
        ];
        let turn = |s: &mut Stream| {
            let mut out = Vec::new();
            assert!(matches!(
                s.turn(&db, &cfg, &hub, &mut out, &ServerClocks, never),
                Turn::Wait { .. }
            ));
            String::from_utf8(out).unwrap()
        };
        for (name, s) in &mut streams {
            assert_eq!(turn(s), "", "{name}: nothing written");
        }
        write("set board {heat: 1} where hex = 1");
        for (i, (name, s)) in streams.iter_mut().enumerate() {
            let heard = turn(s);
            match i {
                0..=2 => assert_eq!(heard, "", "{name} told of a withheld write"),
                _ => assert!(
                    heard.starts_with("event: change\n") && heard.contains(r#""id":1"#),
                    "{name} not sent the write it chose to hear: {heard}"
                ),
            }
        }
        write(r#"set board {state: "lit"} where hex = 1"#);
        for (i, (name, s)) in streams.iter_mut().enumerate() {
            let heard = turn(s);
            assert!(heard.starts_with("event: change\n"), "{name}: {heard}");
            match i {
                2 => assert!(heard.contains(r#""puts":[],"dels":[]"#), "{name}: {heard}"),
                _ => assert!(heard.contains(r#""lit""#), "{name}: {heard}"),
            }
        }
    }

    /// A live query's stream of a token withheld fields reads its rows' ids
    /// and digests each off its stored bytes as the token is shown it
    /// (`Scope::stored_rows`), never read whole and masked: woken by a
    /// write to what a rule admitting the row shows, and by nothing else.
    /// A keeper is shown five fields of every row; a courier three, and its
    /// heat and the fields added later on a row it owns, by a rule listing
    /// them; an owner two, and the whole of a row it owns. The rows hold a
    /// 5 000-byte note, a change of one byte of it in the lanes or the last
    /// word heard; a field added after they were written, which a write of
    /// one then holds as a `null` where its payload ended, moves nothing;
    /// one added while the streams stand is heard; and a thousand more rows
    /// seed every stream by pages of a pin. A `select` of the wide field,
    /// which digests the rows it sends, alike.
    #[test]
    fn a_live_query_digests_what_its_token_is_shown_off_the_stored_bytes() {
        let access = crate::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "board read(hex, state, note, later, extra) for keeper\n\
             board read(hex, state, note) for courier\n\
             board read(hex, heat, later, extra) where owner = $jwt.sub for courier\n\
             board read(hex, state) for owner\n\
             board read where owner = $jwt.sub for owner\n",
        )
        .unwrap();
        let who = |claims: &str| {
            let token = access.mint(claims).unwrap();
            Who::Scoped(Arc::new(access.scope(&token, 0).unwrap()))
        };
        let (keeper, courier, owner) = (
            who(r#"{"sub":"k","role":"keeper"}"#),
            who(r#"{"sub":"c","role":"courier"}"#),
            who(r#"{"sub":"c","role":"owner"}"#),
        );
        let note = "n".repeat(5_000);
        let more: Vec<String> = (3..=1_002)
            .map(|h| format!(r#"{{hex: {h}, state: "open", heat: 0, owner: "x", note: "s"}}"#))
            .collect();
        let mut db = Database::new();
        for q in [
            "create collection board (hex int @unique, state text, heat int, owner text, note text)"
                .to_string(),
            format!(
                r#"put board [{{hex: 1, state: "open", heat: 0, owner: "c", note: "{note}"}},
                              {{hex: 2, state: "open", heat: 0, owner: "x", note: "{note}"}}]"#
            ),
            format!("put board [{}]", more.join(", ")),
            "alter collection board add field later text".to_string(),
        ] {
            db.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        let write = |q: &str| {
            let mut g = db.write().unwrap();
            g.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        };
        let (cfg, hub) = (Config::default(), Hub::new());
        let never = || false;
        let open = |who: &Who, query: &[(&str, &str)]| {
            let req = Request {
                method: crate::http::Method::Get,
                target: "/board/changes".into(),
                path: "/board/changes".into(),
                query: (query.iter())
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                headers: Vec::new(),
                body: Vec::new(),
                keep_alive: true,
            };
            let mut out = Vec::new();
            let o = Opened::open(&db, &req, who).ok().expect("it opens");
            let s = o.start(&db, &mut out, &ServerClocks).expect("it seeds");
            assert!(out.starts_with(b"event: seed\n"));
            s
        };
        let live = [("select", "id"), ("where", "false")];
        let mut streams = [
            ("a keeper's live query", open(&keeper, &live)),
            ("a courier's live query", open(&courier, &live)),
            ("an owner's live query", open(&owner, &live)),
            (
                "a keeper's select of the note",
                open(&keeper, &[("select", "hex,note")]),
            ),
        ];
        let turn = |s: &mut Stream| {
            let mut out = Vec::new();
            assert!(matches!(
                s.turn(&db, &cfg, &hub, &mut out, &ServerClocks, never),
                Turn::Wait { .. }
            ));
            String::from_utf8(out).unwrap()
        };
        let heard = |streams: &mut [(&str, Stream)], who: [bool; 4], what: &str| {
            for ((name, s), told) in streams.iter_mut().zip(who) {
                let heard = turn(s);
                match told {
                    true => assert!(heard.starts_with("event: change\n"), "{name}, {what}"),
                    false => assert_eq!(heard, "", "{name}, {what}"),
                }
            }
        };
        heard(&mut streams, [false; 4], "nothing written");
        write("set board {heat: 1} where hex = 2");
        heard(&mut streams, [false; 4], "a heat withheld from all");
        write("set board {heat: 1} where hex = 1002");
        heard(&mut streams, [false; 4], "a heat withheld, seeded by a pin");
        write("set board {heat: 1} where hex = 1");
        heard(
            &mut streams,
            [false, true, true, false],
            "an owned row's heat",
        );
        let mut changed = note.clone().into_bytes();
        changed[2_500] = b'm';
        let middle = String::from_utf8(changed.clone()).unwrap();
        write(&format!(r#"set board {{note: "{middle}"}} where hex = 2"#));
        // The note of a row the owner does not own is not shown it.
        let lanes = [true, true, false, true];
        heard(&mut streams, lanes, "a byte in the note's lanes");
        changed[4_999] = b'm';
        let last = String::from_utf8(changed).unwrap();
        write(&format!(r#"set board {{note: "{last}"}} where hex = 2"#));
        heard(&mut streams, lanes, "the note's last byte");
        // Shown the courier and the owner on the rows they own alone.
        let owned = [true, true, true, false];
        write(r#"set board {later: "now"} where hex = 2"#);
        heard(
            &mut streams,
            [true, false, false, false],
            "the field added since",
        );
        write(r#"set board {later: "now"} where hex = 1"#);
        heard(&mut streams, owned, "the field added, owned");
        // A field the keeper is shown added while the streams stand: its
        // writes are heard once the places are worked out for the schema
        // it is in. Its first write moves every row's digest, a field
        // more, as a whole row read anew did.
        write("alter collection board add field extra text");
        heard(&mut streams, [true; 4], "the schema");
        write(r#"set board {extra: "a"} where hex = 1"#);
        heard(&mut streams, owned, "a field added while they stood");
        write(r#"set board {extra: "b"} where hex = 1"#);
        heard(&mut streams, owned, "it written again");
    }

    /// A digest's fold reads every byte of what it is handed: a byte
    /// changed anywhere in it, at any length a field's bytes take -- the
    /// short reads, the 16-byte tail, the three lanes of 48 -- folds to
    /// another digest, and so does a byte more or less.
    #[test]
    fn a_digest_folds_every_byte() {
        let keys = keys();
        for len in 0..=200usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let d = fold(0, &bytes, keys);
            assert_eq!(d, fold(0, &bytes, keys), "{len}");
            for at in 0..len {
                let mut b = bytes.clone();
                b[at] ^= 1;
                assert_ne!(fold(0, &b, keys), d, "byte {at} of {len}");
            }
            let mut longer = bytes.clone();
            longer.push(0);
            assert_ne!(fold(0, &longer, keys), d, "{len} and a zero");
            assert_ne!(fold(1, &bytes, keys), d, "{len} from another seed");
        }
    }

    /// A request waiting on `hub` for `change` until `look` finds it there,
    /// its looks counted and whether it was served sent once it is: the
    /// hub's poll made two minutes, so a wake missed is a request not
    /// served in [`served`]'s 20 s -- at a tenth of a second, a poll served
    /// it whatever the wakes did.
    fn waiting(
        hub: &Arc<Hub>,
        change: u64,
        look: impl Fn() -> bool + Send + 'static,
    ) -> (Arc<AtomicUsize>, std::sync::mpsc::Receiver<bool>) {
        hub.poll_ms.store(120_000, Ordering::Relaxed);
        let looks = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (h, l) = (Arc::clone(hub), Arc::clone(&looks));
        std::thread::spawn(move || {
            let served = h.reached(
                change,
                || {
                    l.fetch_add(1, Ordering::SeqCst);
                    look()
                },
                Instant::now() + Duration::from_secs(120),
            );
            let _ = tx.send(served);
        });
        // Listed before its first look.
        while looks.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        (looks, rx)
    }

    /// Whether the request [`waiting`] gave was served within 20 s, its
    /// poll two minutes off; closed otherwise, so its thread ends.
    fn served(hub: &Hub, rx: &std::sync::mpsc::Receiver<bool>) -> bool {
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(served) => served,
            Err(_) => {
                hub.close();
                false
            }
        }
    }

    /// Whether the request whose looks `looks` counts looked again past
    /// `seen` within 20 s: a wake that must come, waited for as [`served`]
    /// waits for an answer. Given the 2 ms [`looks_at`] gives a write, a
    /// read woken but not yet run on a loaded runner read as one never
    /// woken: a merge group's `test (ubuntu-latest)` failed so (2026-12-05),
    /// and 80 of 1 000 runs under `docker run --cpus=2` beside three busy
    /// loops. Those runs kept no times: in a build made to keep them, each
    /// of its 8 failures in 400 runs, 7 of them beside eight busy loops,
    /// was a read that looked once its thread ran, 4 to 66 ms after the
    /// mark.
    fn looks_again(looks: &AtomicUsize, seen: usize) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        while looks.load(Ordering::SeqCst) == seen {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// Each of `writes` marked on `hub`, given 2 ms to wake the request
    /// whose looks `looks` counts: how many more times it looked. For a
    /// wake that must not come alone: a look later than its 2 ms is counted
    /// at a later write or not at all, so a loaded runner makes the count
    /// smaller, the test weaker, never false. A wake that must come is
    /// [`looks_again`]'s.
    fn looks_at(hub: &Hub, looks: &AtomicUsize, writes: std::ops::RangeInclusive<u64>) -> usize {
        let before = looks.load(Ordering::SeqCst);
        for seq in writes {
            let seen = looks.load(Ordering::SeqCst);
            hub.mark(seq);
            let wait = Instant::now() + Duration::from_millis(2);
            while looks.load(Ordering::SeqCst) == seen && Instant::now() < wait {
                std::thread::yield_now();
            }
        }
        looks.load(Ordering::SeqCst) - before
    }

    /// A request waiting for a change (`Fennec-After`) is woken by the
    /// write that reaches it, not by each one before it: on the streams'
    /// `Condvar` every waiting read looked again at every write a copy
    /// applied, 400 of them 1.75 of a process's CPU seconds a second. Here
    /// 200 writes short of the change, each given 2 ms to wake it, find it
    /// not looking -- each of them woke it, and it looked 200 times in
    /// 3 ms -- and the change serves it at once, its poll two minutes off:
    /// left to its poll, as with the change's wake taken out, it is not
    /// served in the test's 20 s.
    #[test]
    fn a_waiting_read_wakes_at_its_change_alone() {
        let hub = Hub::new();
        let at = Arc::new(AtomicU64::new(0));
        let (looks, answer) = {
            let at = Arc::clone(&at);
            waiting(&hub, 1000, move || at.load(Ordering::SeqCst) >= 1000)
        };
        let looked = looks_at(&hub, &looks, 1..=200);
        // A wake the platform makes of its own, and as many again to spare.
        assert!(
            looked <= 10,
            "200 writes short of its change, the read looked {looked} times"
        );
        at.store(1000, Ordering::SeqCst);
        hub.mark(1000);
        assert!(
            served(&hub, &answer),
            "the change came and the read was not served"
        );
    }

    /// A request is woken by whatever may bring its change besides a write
    /// reaching it -- an image, a load: `notify` -- and stays listed for
    /// its change: taken off the list by such a wake, a read woken by an
    /// image landing below its change was left to its poll, and served
    /// 102 ms after the change. One woken by its change that does not find
    /// it -- on another history -- is listed on for an image, not woken by
    /// each write after. A wake that must come, the image's or the
    /// change's, is waited for 20 s ([`looks_again`]); the 200 writes that
    /// must not wake it are given 2 ms each ([`looks_at`]).
    #[test]
    fn a_waiting_read_stays_listed_past_an_image() {
        // An image lands the copy at 500, the write reaching 1 000 after.
        let hub = Hub::new();
        let at = Arc::new(AtomicU64::new(0));
        let (looks, answer) = {
            let at = Arc::clone(&at);
            waiting(&hub, 1000, move || at.load(Ordering::SeqCst) >= 1000)
        };
        at.store(500, Ordering::SeqCst);
        let seen = looks.load(Ordering::SeqCst);
        hub.notify(500);
        assert!(looks_again(&looks, seen), "an image woke no waiting read");
        at.store(1000, Ordering::SeqCst);
        hub.mark(1000);
        assert!(
            served(&hub, &answer),
            "woken by an image, the read missed the write that reached its change"
        );

        // The change reached on another history: the read looks once, and
        // again only when an image comes.
        let hub = Hub::new();
        let (at, ours) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (looks, answer) = {
            let (at, ours) = (Arc::clone(&at), Arc::clone(&ours));
            waiting(&hub, 1000, move || {
                at.load(Ordering::SeqCst) >= 1000 && ours.load(Ordering::SeqCst)
            })
        };
        at.store(1000, Ordering::SeqCst);
        let seen = looks.load(Ordering::SeqCst);
        hub.mark(1000);
        assert!(looks_again(&looks, seen), "the change woke no waiting read");
        at.store(1200, Ordering::SeqCst);
        let looked = looks_at(&hub, &looks, 1001..=1200);
        assert!(
            looked <= 10,
            "its change on another history, the read looked {looked} times in 200 writes"
        );
        ours.store(true, Ordering::SeqCst);
        hub.notify(1200);
        assert!(
            served(&hub, &answer),
            "an image brought its change, and the read was not served"
        );
    }

    /// A read answered leaves nothing listed: one served at its change --
    /// listed past every change by the wake -- one served by an image, one
    /// past its wait and one that found its change at its first look. One
    /// left listed past every change, as each read served after its change
    /// would be were it unlisted under its change alone, stays for good,
    /// woken by every image, load and close after.
    #[test]
    fn a_read_answered_leaves_nothing_listed() {
        let hub = Hub::new();
        let at = Arc::new(AtomicU64::new(0));
        let (_, by_change) = {
            let at = Arc::clone(&at);
            waiting(&hub, 1000, move || at.load(Ordering::SeqCst) >= 1000)
        };
        let (_, by_image) = {
            let at = Arc::clone(&at);
            waiting(&hub, 2000, move || at.load(Ordering::SeqCst) >= 2000)
        };
        at.store(1000, Ordering::SeqCst);
        hub.mark(1000);
        assert!(served(&hub, &by_change), "its change served no read");
        at.store(2000, Ordering::SeqCst);
        hub.notify(2000);
        assert!(served(&hub, &by_image), "an image served no read");
        let soon = Instant::now() + Duration::from_millis(20);
        assert!(!hub.reached(3000, || false, soon), "a read past its wait");
        assert!(hub.reached(1000, || true, soon), "a read at its first look");
        let listed = hub.reaching.lock().unwrap().len();
        assert_eq!(listed, 0, "{listed} reads listed once all were answered");
        assert_eq!(hub.after_waiting(), 0);
    }
}
