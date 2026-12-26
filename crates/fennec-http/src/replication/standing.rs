//! A replica's half of comparing itself with its primary at one change
//! ([`super::compare`], `docs/design/replication.md`, *A replica
//! compares itself*): its primary's digest asked at `/_replication/digest`
//! with the replication token, the copy pinned at exactly the change that
//! answer's head names before the primary walks -- by the follower, the
//! copy's only writer, between two of its primary's records, the walk left
//! to the comparison's own thread -- and how the last comparison came out,
//! for the status and `/_metrics`.

use super::{connect, lineage_of, lock, read_head, Follower, Head, Link, Watched, SILENCE};
use crate::http::answer::Body;
use fennec_core::engine::{records_through, Pinned};
use fennec_core::prelude::Database;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long the primary's answer may take: its walk reads every document
/// (0.1 s for 100 000 rows of 560 bytes), one at a time however many
/// replicas ask ([`crate::digest::Kept`]).
const DIGEST_WAIT: Duration = Duration::from_secs(300);

/// The most of an answer read: a collection's entry is some 70 bytes.
const DIGEST_MOST: usize = 16 << 20;

/// Comparisons made, passed over and found to differ, as `/_metrics`
/// counts them: a process is one file's replica or one node's copies, whose
/// followers a tenant's close lets go of and its open makes anew.
static COUNTS: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// [`COUNTS`]: made, skipped, mismatched.
pub fn comparisons() -> [u64; 3] {
    COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// Where a comparison stands with the follower ([`Follower::stand_at`]).
#[derive(Default)]
pub(crate) struct Standing {
    /// The change a comparison waits for the copy to stand at, 0 for none,
    /// and once the copy was pinned there or passed it: the follower's one
    /// look a message, before it applies one.
    at: AtomicU64,
    slot: Mutex<Slot>,
    told: Condvar,
    last: Mutex<Option<Compared>>,
    /// Set once the primary answered no digest: it is asked no more.
    unasked: AtomicBool,
    /// Whether the copy is compared at all: its counts shown only then, a
    /// replica told `--replica-compare 0` showing none.
    on: AtomicBool,
}

/// A comparison's wait for the copy: none, the change it waits for, the
/// copy pinned there, or the change it waited for and where the copy
/// stood past it.
#[derive(Default)]
enum Slot {
    #[default]
    Idle,
    Waiting(u64),
    At(Box<Pinned>, Option<u32>),
    Past(u64, u64),
}

/// What [`Follower::stand_at`] came to.
pub enum Stood {
    /// Pinned at the change, of this lineage: walked with no lock held.
    At(Box<Pinned>, Option<u32>),
    /// The copy stood past it, here: a comparison passed over.
    Past(u64),
    /// Not reached in the time given, or the follower halted.
    Unreached,
}

/// How a comparison came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Equal,
    Differs,
    Skipped,
    /// The primary answers no digest: older than the route (404).
    Unanswered,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Outcome::Equal => "equal",
            Outcome::Differs => "differs",
            Outcome::Skipped => "skipped",
            Outcome::Unanswered => "unanswered",
        }
    }
}

/// The last comparison: the change it was at (the one the copy stood at,
/// for one passed over), when it ended (ms since the epoch), and how.
#[derive(Clone, Copy, Debug)]
pub struct Compared {
    pub seq: u64,
    pub at_ms: u64,
    pub outcome: Outcome,
}

impl Follower {
    /// The primary's digest as `GET <base>/_replication/digest` answers it
    /// to the replication token: its status and body.
    #[inline(never)]
    pub fn ask_digest(&self) -> io::Result<(u16, Vec<u8>)> {
        let mut s = Link::new(connect(&self.upstream.addr)?);
        s.tcp().set_read_timeout(Some(DIGEST_WAIT))?;
        s.tcp().set_write_timeout(Some(SILENCE))?;
        let request = format!(
            "GET {}/_replication/digest HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Connection: close\r\n\r\n",
            self.upstream.base,
            crate::dial::authority(&self.upstream.addr),
            self.upstream.token.as_str()
        );
        s.write_all(request.as_bytes())?;
        s.flush()?;
        // Read as the stream's answer is, its readers' code shared: a
        // reader of its own was 3.3 KB of the server's text (arm64).
        let mut r = BufReader::new(Watched { s, stop: None });
        let Head {
            status,
            length,
            chunked,
            seq,
        } = read_head(&mut r)?;
        let mut r = Body::of(r, chunked, "the primary");
        // The change the answer is of comes in its head, before the
        // primary's walk, which reads every document: the copy is waited
        // for from here, its follower landing on meanwhile. Waited for once
        // the body came, it stood past that change whenever its lag was
        // shorter than the walk.
        if let (200, Some(seq)) = (status, seq) {
            self.wait_for(seq);
        }
        // The body ends with the connection (`digest::kept_answer`); an
        // error's has its length. Read a buffer at a time: `read_to_end`
        // through a `Take` was 1.5 KB of the server's text (arm64).
        let most = length.map_or(DIGEST_MOST, |n| n.min(DIGEST_MOST));
        let mut body = Vec::new();
        let read = loop {
            if body.len() == most {
                break Ok(());
            }
            let got = match r.fill_buf() {
                Ok(got) => got,
                Err(e) => break Err(e),
            };
            if got.is_empty() {
                break match length {
                    Some(_) => Err(io::ErrorKind::UnexpectedEof.into()),
                    None => Ok(()),
                };
            }
            let n = got.len().min(most - body.len());
            body.extend_from_slice(&got[..n]);
            r.consume(n);
        };
        if let Err(e) = read {
            self.stand_down();
            return Err(e);
        }
        Ok((status, body))
    }

    /// The copy pinned as it stands at `seq`: at once where it stands
    /// there, else by the follower as it lands the record that brings it
    /// there ([`Self::land`]), waited for `within` at most -- from the
    /// answer's head on, where it named `seq` ([`Self::ask_digest`]).
    /// Passed over where it stands past `seq` already, or lands past it.
    #[inline(never)]
    pub fn stand_at(&self, seq: u64, within: Duration) -> Stood {
        let st = &self.standing;
        let waited = match &*lock(&st.slot) {
            Slot::Waiting(want) | Slot::Past(want, _) => *want == seq,
            Slot::At(pin, _) => pin.change_seq() == seq,
            Slot::Idle => false,
        };
        if !waited {
            self.wait_for(seq);
        }
        let deadline = Instant::now() + within;
        let mut slot = lock(&st.slot);
        loop {
            match std::mem::take(&mut *slot) {
                Slot::At(pin, lineage) => {
                    st.at.store(0, Ordering::SeqCst);
                    return Stood::At(pin, lineage);
                }
                Slot::Past(_, here) => {
                    st.at.store(0, Ordering::SeqCst);
                    return Stood::Past(here);
                }
                waiting => *slot = waiting,
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.stop.load(Ordering::SeqCst) {
                *slot = Slot::Idle;
                st.at.store(0, Ordering::SeqCst);
                return Stood::Unreached;
            }
            // A simulation asks with `within` zero, once the copy it steps
            // stands at `seq` or its own time has passed.
            #[cfg(fennec_sim)]
            super::sim::never_blocks("Follower::stand_at");
            slot = st
                .told
                .wait_timeout(slot, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// A comparison waiting for the copy to stand at `seq`, settled at
    /// once where it stands there or past it. Public, hidden, for a
    /// simulation, which calls it as its primary's answer's head arrives,
    /// as [`Self::ask_digest`] does.
    #[doc(hidden)]
    pub fn wait_for(&self, seq: u64) {
        let st = &self.standing;
        *lock(&st.slot) = Slot::Waiting(seq);
        st.at.store(seq, Ordering::SeqCst);
        // The follower writes the copy under the write lock alone, and
        // looks at the slot under it: here it stands still.
        let g = self.db.read().unwrap_or_else(|e| e.into_inner());
        stood(st, &mut lock(&st.slot), &g);
    }

    /// A comparison ended: nothing waited for, no pin held.
    pub fn stand_down(&self) {
        let st = &self.standing;
        st.at.store(0, Ordering::SeqCst);
        *lock(&st.slot) = Slot::Idle;
    }

    /// `records`, the first of their writes numbered `first` -- one past
    /// where the copy stands -- landed in `g`, the copy pinned between two
    /// of them where a comparison waits for the change one ends at: the
    /// records up to it landed, the pin taken, then the rest. A load of an
    /// atomic a message where none waits, `apply` called from one place.
    pub(super) fn land(
        &self,
        g: &mut Database,
        first: u64,
        records: &[u8],
    ) -> fennec_core::error::Result<usize> {
        let want = self.standing.at.load(Ordering::SeqCst);
        let mut end = match want {
            0 => records.len(),
            _ => self.cut_at(g, first, want, records),
        };
        let (mut from, mut landed) = (0, 0usize);
        loop {
            landed = landed.saturating_add(g.apply(&records[from..end])?);
            if want != 0 {
                self.look(g);
            }
            if end == records.len() {
                return Ok(landed);
            }
            (from, end) = (end, records.len());
        }
    }

    /// Where in `records` a comparison waiting for change `want` has them
    /// cut -- after the record ending there -- once the copy is told where
    /// it stands before them; their end where none ends there.
    #[cold]
    #[inline(never)]
    fn cut_at(&self, g: &Database, first: u64, want: u64, records: &[u8]) -> usize {
        self.look(g);
        match want.checked_sub(first) {
            Some(_) => records_through(records, first, want)
                .ok()
                .flatten()
                .unwrap_or(records.len()),
            None => records.len(),
        }
    }

    /// A waiting comparison told where `g` stands, under the write lock.
    #[cold]
    #[inline(never)]
    fn look(&self, g: &Database) {
        let mut slot = lock(&self.standing.slot);
        if stood(&self.standing, &mut slot, g) {
            self.standing.told.notify_all();
        }
    }

    /// Wakes a comparison waiting on the copy: the follower is halting.
    pub(super) fn standing_halted(&self) {
        let _slot = lock(&self.standing.slot);
        self.standing.told.notify_all();
    }

    /// How a comparison came out, counted and kept for the status.
    #[inline(never)]
    pub fn compared(&self, c: Compared) {
        let i = match c.outcome {
            Outcome::Equal => Some(0),
            Outcome::Skipped => Some(1),
            Outcome::Differs => {
                COUNTS[0].fetch_add(1, Ordering::Relaxed);
                Some(2)
            }
            Outcome::Unanswered => {
                self.standing.unasked.store(true, Ordering::SeqCst);
                None
            }
        };
        if let Some(i) = i {
            COUNTS[i].fetch_add(1, Ordering::Relaxed);
        }
        *lock(&self.standing.last) = Some(c);
    }

    /// The last comparison, none before one ended.
    pub fn last_compared(&self) -> Option<Compared> {
        *lock(&self.standing.last)
    }

    /// Marks the copy compared with its primary (`--replica-compare`):
    /// its scrape shows the counts.
    pub fn comparing(&self) {
        self.standing.on.store(true, Ordering::Relaxed);
    }

    /// Whether [`Self::comparing`] marked it.
    pub fn is_compared(&self) -> bool {
        self.standing.on.load(Ordering::Relaxed)
    }

    /// Whether the primary is still asked: not once it answered no digest.
    pub fn asks_digest(&self) -> bool {
        !self.standing.unasked.load(Ordering::SeqCst)
    }

    /// The URL of the primary, for a line naming it.
    pub fn primary_url(&self) -> &str {
        self.upstream.url()
    }
}

/// `slot` settled where it waits and `g` stands at its change or past it:
/// whether it was. Settled, the follower looks no more: a primary's walk
/// may hold the comparison seconds before it takes what was settled.
#[inline(never)]
fn stood(st: &Standing, slot: &mut Slot, g: &Database) -> bool {
    let Slot::Waiting(want) = *slot else {
        return false;
    };
    let here = g.change_seq();
    *slot = match here.cmp(&want) {
        std::cmp::Ordering::Less => return false,
        std::cmp::Ordering::Equal => Slot::At(Box::new(g.pin_digest()), lineage_of(g.history())),
        std::cmp::Ordering::Greater => Slot::Past(want, here),
    };
    st.at.store(0, Ordering::SeqCst);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennec_core::engine::Sink;
    use std::io::Read;
    use std::sync::{Arc, RwLock};

    /// A file in memory keeping the records it was handed, in order, each
    /// one's end: a primary's feed as its replicas are sent it.
    #[derive(Clone, Default)]
    struct Tap(Arc<Mutex<(Vec<u8>, Vec<usize>)>>);

    impl Sink for Tap {
        fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
        fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
            let mut t = self.0.lock().unwrap();
            t.0.extend_from_slice(bytes);
            let end = t.0.len();
            t.1.push(end);
            Ok(())
        }
        fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
    }

    fn run(db: &mut Database, q: &str) {
        db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
    }

    /// A copy following the lineage `primary` is of, holding its first
    /// `upto` bytes of records, and a follower of it, never started.
    fn copy(primary: &Database, records: &[u8]) -> (Arc<RwLock<Database>>, Arc<Follower>) {
        let mut db = Database::new();
        db.follow(primary.history().lineage.clone()).unwrap();
        db.apply(records).unwrap();
        let db = Arc::new(RwLock::new(db));
        let f = Follower::new(
            "http://127.0.0.1:9",
            "t".into(),
            Arc::clone(&db),
            None,
            false,
        )
        .unwrap();
        (db, f)
    }

    /// The change a message's records end at, counted as the copy lands
    /// them: one record holding three writes, and the records ending at
    /// each of the others, a change inside a record told by none.
    #[test]
    fn a_message_is_cut_only_where_a_record_ends() {
        let tap = Tap::default();
        let mut p = Database::with_sink(Box::new(tap.clone()));
        run(&mut p, "create collection c (x int)");
        let first = p.change_seq() + 1;
        let from = tap.0.lock().unwrap().0.len();
        run(&mut p, "put c {x: 1}");
        run(&mut p, "put c [{x: 2}, {x: 3}, {x: 4}]");
        run(&mut p, "put c {x: 5}");
        let (bytes, ends) = tap.0.lock().unwrap().clone();
        let tail = &bytes[from..];
        let ends: Vec<usize> = ends
            .iter()
            .filter(|&&e| e > from)
            .map(|e| e - from)
            .collect();
        assert_eq!(ends.len(), 3);
        let through = |upto| records_through(tail, first, upto).unwrap();
        assert_eq!(through(first), Some(ends[0]));
        assert_eq!(through(first + 1), None, "inside the record of three");
        assert_eq!(through(first + 2), None, "inside the record of three");
        assert_eq!(through(first + 3), Some(ends[1]));
        assert_eq!(through(first + 4), Some(ends[2]));
        assert_eq!(through(first + 5), None, "past them");
        assert_eq!(through(first - 1), None, "before them");
    }

    /// A comparison waiting for change S while the copy stands behind it,
    /// and a message of its primary's records reaching past S: the copy is
    /// pinned between two of them at S exactly, holding what its primary
    /// held there, and lands the rest. Landed whole and pinned after, the
    /// copy stands past S: passed over.
    #[test]
    fn a_copy_is_pinned_at_the_change_its_primary_named_inside_a_message() {
        let tap = Tap::default();
        let mut p = Database::with_sink(Box::new(tap.clone()));
        run(&mut p, "create collection c (x int, s text)");
        run(&mut p, r#"put c {x: 0, s: "zero"}"#);
        let held = tap.0.lock().unwrap().0.len();
        let (db, f) = copy(&p, &tap.0.lock().unwrap().0.clone());
        let first = p.change_seq() + 1;
        assert_eq!(db.read().unwrap().change_seq(), first - 1);

        run(&mut p, r#"put c {x: 1, s: "one"}"#);
        run(&mut p, r#"set c {s: "set"} where x = 0"#);
        run(&mut p, r#"put c {x: 2, s: "two"}"#);
        let at = p.change_seq();
        let theirs = p.pin_digest().digest().unwrap();
        run(&mut p, "del c where x = 1");
        run(&mut p, r#"put c {x: 3, s: "three"}"#);
        let tail = tap.0.lock().unwrap().0[held..].to_vec();

        let asked = {
            let f = Arc::clone(&f);
            std::thread::spawn(move || f.stand_at(at, Duration::from_secs(60)))
        };
        // Waits for the comparison to wait, as the follower would find it.
        while f.standing.at.load(Ordering::SeqCst) != at {
            std::thread::yield_now();
        }
        {
            let mut g = db.write().unwrap();
            assert_eq!(f.land(&mut g, first, &tail).unwrap(), 5);
            assert_eq!(g.change_seq(), p.change_seq());
            assert_eq!(g.digest().unwrap(), p.digest().unwrap());
        }
        match asked.join().unwrap() {
            Stood::At(pin, lineage) => {
                assert_eq!(pin.change_seq(), at);
                assert_eq!(pin.digest().unwrap(), theirs);
                assert_eq!(lineage, lineage_of(p.history()));
            }
            Stood::Past(here) => panic!("passed over at {here}, not pinned at {at}"),
            Stood::Unreached => panic!("never pinned at {at}"),
        }
        assert_eq!(f.standing.at.load(Ordering::SeqCst), 0);
    }

    /// The answer's head names the change before the primary's walk: the
    /// copy, behind it as the head comes, is waited for from then on, and
    /// pinned there though it lands past it before the body comes. Waited
    /// for once the body came, it stood past it -- passed over, every time
    /// the walk took longer than the copy's lag.
    #[test]
    fn a_copy_is_waited_for_from_the_answers_head() {
        let tap = Tap::default();
        let p = RwLock::new(Database::with_sink(Box::new(tap.clone())));
        run(&mut p.write().unwrap(), "create collection c (x int)");
        run(&mut p.write().unwrap(), "put c {x: 0}");
        let held = tap.0.lock().unwrap().0.clone();
        let first = p.read().unwrap().change_seq() + 1;
        run(&mut p.write().unwrap(), "put c {x: 1}");
        let at = p.read().unwrap().change_seq();
        let body = crate::digest::json(&p).unwrap();
        let theirs = p.read().unwrap().pin_digest().digest().unwrap();
        run(&mut p.write().unwrap(), "put c {x: 2}");
        run(&mut p.write().unwrap(), "put c {x: 3}");
        let tail = tap.0.lock().unwrap().0[held.len()..].to_vec();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut db = Database::new();
        db.follow(p.read().unwrap().history().lineage.clone())
            .unwrap();
        db.apply(&held).unwrap();
        let db = Arc::new(RwLock::new(db));
        let f = Follower::new(&url, "t".into(), Arc::clone(&db), None, false).unwrap();
        // The primary: its head at once, its body once its walk is done --
        // during which the copy lands on, past the change named.
        let primary = {
            let (f, db, body) = (Arc::clone(&f), Arc::clone(&db), body.clone());
            std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    assert_eq!(s.read(&mut byte).unwrap(), 1);
                    head.push(byte[0]);
                }
                s.write_all(
                    format!("HTTP/1.1 200 OK\r\nConnection: close\r\nFennec-Seq: {at}\r\n\r\n")
                        .as_bytes(),
                )
                .unwrap();
                // Bounds the wait for what the head must bring about.
                let until = Instant::now() + Duration::from_secs(30);
                while f.standing.at.load(Ordering::SeqCst) != at && Instant::now() < until {
                    std::thread::yield_now();
                }
                f.land(&mut db.write().unwrap(), first, &tail).unwrap();
                s.write_all(body.as_bytes()).unwrap();
            })
        };
        let (status, got) = f.ask_digest().unwrap();
        primary.join().unwrap();
        assert_eq!((status, &got[..]), (200, body.as_bytes()));
        assert_eq!(db.read().unwrap().change_seq(), at + 2);
        match f.stand_at(at, Duration::from_secs(60)) {
            Stood::At(pin, lineage) => {
                assert_eq!(pin.change_seq(), at);
                assert_eq!(pin.digest().unwrap(), theirs);
                assert_eq!(lineage, lineage_of(p.read().unwrap().history()));
            }
            Stood::Past(here) => panic!("passed over at {here}: waited for once the body came"),
            Stood::Unreached => panic!("never pinned at {at}"),
        }
        f.stand_down();
        assert_eq!(f.standing.at.load(Ordering::SeqCst), 0);
    }

    /// A copy standing past the change named is passed over at once, and
    /// one standing on it is pinned where it stands, no write waited for.
    #[test]
    fn a_copy_standing_past_the_change_is_passed_over_at_once() {
        let tap = Tap::default();
        let mut p = Database::with_sink(Box::new(tap.clone()));
        run(&mut p, "create collection c (x int)");
        run(&mut p, "put c {x: 1}");
        let at = p.change_seq();
        run(&mut p, "put c {x: 2}");
        let (_db, f) = copy(&p, &tap.0.lock().unwrap().0.clone());
        match f.stand_at(at, Duration::from_secs(60)) {
            Stood::Past(here) => assert_eq!(here, at + 1),
            Stood::At(pin, _) => panic!("pinned at {} for {at}", pin.change_seq()),
            Stood::Unreached => panic!("waited for {at}"),
        }
        match f.stand_at(at + 1, Duration::from_secs(60)) {
            Stood::At(pin, _) => assert_eq!(pin.change_seq(), at + 1),
            _ => panic!("not pinned where it stands"),
        }
        // Not reached within its time: let go of, the follower no longer
        // looking for it.
        assert!(matches!(
            f.stand_at(at + 5, Duration::ZERO),
            Stood::Unreached
        ));
        assert_eq!(f.standing.at.load(Ordering::SeqCst), 0);
    }

    /// A comparison as a simulation drives it (`--cfg fennec_sim`, CI's
    /// `sim` job): the copy waited for as the answer's head arrives
    /// (`wait_for`), its records landed by its follower's step, then
    /// pinned with no time to wait; one asked with time to wait while
    /// behind reaches the condvar, which panics, as nothing on a
    /// simulation's one thread could land the record it waits for.
    #[cfg(fennec_sim)]
    mod simulation {
        use super::*;

        #[test]
        fn a_copy_is_pinned_with_no_time_to_wait() {
            let tap = Tap::default();
            let mut p = Database::with_sink(Box::new(tap.clone()));
            run(&mut p, "create collection c (x int)");
            let held = tap.0.lock().unwrap().0.clone();
            let (db, f) = copy(&p, &held);
            let first = p.change_seq() + 1;
            run(&mut p, "put c {x: 1}");
            let at = p.change_seq();
            let theirs = p.pin_digest().digest().unwrap();
            run(&mut p, "put c {x: 2}");
            let tail = tap.0.lock().unwrap().0[held.len()..].to_vec();
            f.wait_for(at);
            assert_eq!(f.land(&mut db.write().unwrap(), first, &tail).unwrap(), 2);
            match f.stand_at(at, Duration::ZERO) {
                Stood::At(pin, _) => {
                    assert_eq!(pin.change_seq(), at);
                    assert_eq!(pin.digest().unwrap(), theirs);
                }
                Stood::Past(here) => panic!("passed over at {here}"),
                Stood::Unreached => panic!("never pinned at {at}"),
            }
        }

        #[test]
        #[should_panic(expected = "blocking wait, Follower::stand_at:")]
        fn a_copy_behind_is_never_waited_for() {
            let tap = Tap::default();
            let mut p = Database::with_sink(Box::new(tap.clone()));
            run(&mut p, "create collection c (x int)");
            let (_db, f) = copy(&p, &tap.0.lock().unwrap().0.clone());
            run(&mut p, "put c {x: 1}");
            let at = p.change_seq();
            assert!(matches!(f.stand_at(at, Duration::ZERO), Stood::Unreached));
            f.stand_at(at, Duration::from_millis(50));
        }
    }
}
