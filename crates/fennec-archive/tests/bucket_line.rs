//! A line in a bucket held to its guarantees with no socket: the fence by
//! generations, the writer and a restore's selection, against a store in
//! memory with faults (`bucket_line::mem`), on the real boot clock at a
//! hundredth of the server's timings -- a takeover in about a second -- each
//! test waiting on events, bounded, never on a sleep
//! (docs/design/replication.md#an-archive-in-a-bucket).

use fennec_archive::archive::Target;
use fennec_archive::bucket_line::fence::{self, Fence, How, Options, Status};
use fennec_archive::bucket_line::mem::{Client, MemObjects};
use fennec_archive::bucket_line::names::Name;
use fennec_archive::bucket_line::read;
use fennec_archive::bucket_line::records::{End, Kind, Slot, Start};
use fennec_archive::bucket_line::root;
use fennec_archive::bucket_line::writer::LineWriter;
use fennec_archive::bucket_line::{prune, Judged, Line, Timings};
use fennec_archive::seal::Key;
use fennec_http::objects::Objects;
use std::path::PathBuf;
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const T: Timings = Timings {
    renew: Duration::from_millis(100),
    valid: Duration::from_millis(300),
    lag: Duration::from_millis(300),
};

/// The longest a test waits for what must happen.
const BOUND: Duration = Duration::from_secs(20);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn opts(host: &str) -> Options {
    Options {
        kind: Kind::Server,
        host: host.into(),
        version: "0.2.0".into(),
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "fennec-bucket-line-{name}-{}",
        fennec_http::crypto::id_u64()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn key() -> Key {
    Key::from_hex(&"5a".repeat(32)).unwrap()
}

/// The records a database appends: what its stream would send.
#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Vec<Vec<u8>>>>);

impl fennec_core::engine::Sink for Tap {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// A database in memory, its writes' records taken as they come.
struct Source {
    db: fennec_core::engine::Database,
    tap: Tap,
}

impl Source {
    fn new() -> Source {
        let tap = Tap::default();
        let mut db = fennec_core::engine::Database::new();
        db.set_sink(Box::new(tap.clone()));
        Source { db, tap }
    }

    fn run(&mut self, sql: &str) -> Vec<u8> {
        self.db
            .execute(&fennec_ql::parse_one(sql).unwrap())
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        self.tap.0.lock().unwrap().pop().expect("a record")
    }

    fn at(&self) -> u64 {
        self.db.change_seq()
    }

    fn image(&self) -> Vec<u8> {
        self.db.snapshot()
    }
}

/// `line`'s writer of generation `gen` from `start`, an image of `src`
/// put first where `image`.
fn writer(
    line: &Arc<Line>,
    gen: u64,
    change: u64,
    time: u64,
    src: &Source,
    image: bool,
) -> LineWriter {
    // `after` the head of the chain as the line now reads, as a holder
    // names the head its claim's read found.
    let after = read::View::read(line)
        .unwrap()
        .below(gen)
        .head()
        .unwrap_or(0);
    let start = Start {
        change,
        time,
        history: src.db.history().current(),
        after,
    };
    let mut w = LineWriter::begin(Arc::clone(line), gen, start, src.db.history()).unwrap();
    if image {
        put_image(&mut w, src);
    }
    w
}

/// An image of `src` put, the stream going on after it.
fn put_image(w: &mut LineWriter, src: &Source) -> String {
    let key = land_image(w, src);
    w.imaged(src.at()).unwrap();
    key
}

/// An image of `src` as it stands, landed and no more: the segments `w` put
/// before it not rolled up, as a holder killed there leaves them.
fn land_image(w: &LineWriter, src: &Source) -> String {
    let bytes = src.image();
    w.images()
        .image(src.at(), bytes.len() as u64, &mut |out| {
            out.write_all(&bytes)
        })
        .unwrap()
}

/// A write of `src` put by `w` as one segment, at `time`.
fn put(w: &mut LineWriter, src: &mut Source, sql: &str, time: u64) {
    let first = src.at() + 1;
    let record = src.run(sql);
    w.segment(first, &[time], &record).unwrap();
}

/// The line restored to `to`: the change it stands at and its rows.
fn restored(line: &Line, to: Target, name: &str) -> std::io::Result<(u64, Vec<i64>)> {
    let d = dir(name);
    let out = d.join("restored.fennec");
    let restored = read::restore(line, &out, to, &d.join("scratch"));
    let restored = match restored {
        Ok(r) => r,
        Err(e) => {
            assert!(!out.exists(), "a refused restore wrote {}", out.display());
            let _ = std::fs::remove_dir_all(&d);
            return Err(e);
        }
    };
    let db = fennec_core::fs::open(&out).unwrap();
    let r = db
        .query(&fennec_ql::parse_one("get notes").unwrap(), &[])
        .unwrap();
    let mut ns: Vec<i64> = r
        .rows()
        .unwrap()
        .rows
        .iter()
        // The row's id, then `n`.
        .map(|r| match &r.values[1] {
            fennec_core::prelude::Value::Int(n) => *n,
            v => panic!("{v:?}"),
        })
        .collect();
    ns.sort();
    drop(db);
    let _ = std::fs::remove_dir_all(&d);
    Ok((restored.seq, ns))
}

/// Clients whose held puts and cut are let go of as it drops: a test that
/// fails with a fence's thread waiting on one still stops.
struct LetGo(Vec<Arc<Client>>);

impl Drop for LetGo {
    fn drop(&mut self) {
        for c in &self.0 {
            c.let_puts_go();
            c.cut(false);
        }
    }
}

fn holding(f: &Fence) -> Status {
    f.wait(BOUND, |s| matches!(s, Status::Holding { .. }))
}

fn line_of(c: Arc<Client>, key: Option<Key>) -> Arc<Line> {
    Arc::new(Line::open_or_make(c, key, now_ms()).unwrap())
}

/// A renewal and a takeover never both win: a holder and candidates create
/// one slot together from threads of their own, a thousand rounds, every
/// client's creates throttled a fifth of the time and some answers lost
/// after they landed. Exactly one wins each round; a throttled create is
/// sent again and the 412 or 200 after it read, never taken for either.
#[test]
fn slot_race() {
    let m = MemObjects::new();
    const RACERS: usize = 8;
    let clients: Vec<Arc<Client>> = (0..RACERS)
        .map(|_| {
            let c = m.client();
            c.throttle(200);
            c
        })
        .collect();
    for round in 1..=1000u64 {
        let key = Name::Slot { gen: 1, n: round }.key();
        if round % 7 == 0 {
            clients[round as usize % RACERS].lose_answers(1);
        }
        let barrier = Barrier::new(RACERS);
        let results: Vec<Judged> = std::thread::scope(|s| {
            let hs: Vec<_> = clients
                .iter()
                .enumerate()
                .map(|(k, c)| {
                    let (barrier, key) = (&barrier, &key);
                    s.spawn(move || {
                        let body = Slot {
                            holder: [k as u8; 16],
                            taken_for: (k > 0).then_some(2),
                        }
                        .encode();
                        barrier.wait();
                        fence::take(&**c, key, &body, BOUND)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let won = results.iter().filter(|&&j| j == Judged::Won).count();
        let taken = results.iter().filter(|&&j| j == Judged::Taken).count();
        assert_eq!((won, taken), (1, RACERS - 1), "round {round}: {results:?}");
    }
}

/// A stale candidate never wins a live generation: its `HEAD`s answered
/// 503 while the holder renews for many leases, it takes the slot after
/// the one it last saw, meets 412, reads the holder's slot and watches on,
/// and so again each 1.1 leases; no holder or prune deleted a live
/// generation's slot meanwhile. Throttled creates on both sides.
#[test]
fn stale_candidate_meets_412() {
    let m = MemObjects::new();
    let (ch, cc) = (m.client(), m.client());
    let (lh, lc) = (
        line_of(Arc::clone(&ch), None),
        line_of(Arc::clone(&cc), None),
    );
    ch.throttle(150);
    cc.throttle(150);
    let holder = Fence::start(lh, T, opts("a")).unwrap();
    assert!(matches!(holding(&holder), Status::Holding { gen: 1, .. }));
    let candidate = Fence::start(lc, T, opts("b")).unwrap();
    assert_eq!(
        candidate.wait(BOUND, |s| matches!(s, Status::Waiting { .. })),
        Status::Waiting {
            gen: 1,
            asked: false
        }
    );
    cc.fail_heads(true);
    let start = Instant::now();
    let mut pruned = 0;
    while start.elapsed() < T.valid * 10 {
        let line = Line::open(m.client(), None).unwrap().unwrap();
        prune::prune(&line, 0, now_ms()).unwrap();
        pruned += 1;
        assert!(
            matches!(holder.status(), Status::Holding { gen: 1, .. }),
            "{:?}",
            holder.status()
        );
        assert!(
            matches!(candidate.status(), Status::Waiting { gen: 1, .. }),
            "{:?}",
            candidate.status()
        );
        std::thread::sleep(T.poll() * 5);
    }
    assert!(pruned > 10);
    // The holder renewed for ten leases: the candidate's takes, one each
    // 1.1 leases from its old view, each met a slot the holder took.
    let slots = m
        .keys()
        .iter()
        .filter(|k| k.starts_with("lease/0000000001/"))
        .count();
    assert!(slots >= 20, "{slots} slots");
    assert!(
        !m.deleted().iter().any(|k| k.starts_with("lease/")),
        "a live generation's slot deleted: {:?}",
        m.deleted()
    );
    assert!(m.keys().iter().all(|k| !k.starts_with("gen/0000000002")));
}

/// A holder cut off from the bucket closes its fence by its lease's end,
/// and a candidate takes the line 1.1 leases after the last slot it saw:
/// read after the new holder's status, the old one's fence is closed every
/// time, so the two never overlapped. The holder, back, meets the taken
/// slot and stays out.
#[test]
fn holder_cut_off_stops_writing() {
    let m = MemObjects::new();
    let ch = m.client();
    let holder = Fence::start(line_of(Arc::clone(&ch), None), T, opts("a")).unwrap();
    assert!(matches!(holding(&holder), Status::Holding { gen: 1, .. }));
    holder.note_landed(0);
    assert!(holder.writes_open() && holder.reads_open());
    let candidate = Fence::start(line_of(m.client(), None), T, opts("b")).unwrap();
    candidate.wait(BOUND, |s| matches!(s, Status::Waiting { .. }));
    ch.cut(true);
    let cut = Instant::now();
    // The new holder's status read, then the old one's fence: open after
    // the other held, the two would have overlapped.
    let took = loop {
        let status = candidate.status();
        let open = holder.writes_open() || holder.reads_open();
        if matches!(status, Status::Holding { .. }) {
            assert!(!open, "the old holder open after the new one took the line");
            break status;
        }
        assert!(cut.elapsed() < BOUND, "{status:?}");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(
        took,
        Status::Holding {
            gen: 2,
            end: 0,
            time: 0,
            after: 0,
            how: How::Silent
        }
    );
    assert_eq!(holder.lease_left(), Duration::ZERO);
    assert!(!holder.writes_open() && !holder.reads_open());
    assert!(candidate.writes_open());
    ch.cut(false);
    assert_eq!(
        holder.wait(BOUND, |s| matches!(s, Status::Lost { .. })),
        Status::Lost { by: 2 }
    );
    assert!(!holder.writes_open() && !holder.reads_open());
}

/// A candidate dates the newest slot from when its look's answer came,
/// never from before it asked: cut off while the holder renews twice, its
/// look returns with a slot taken late in the cut, and the holder, whose
/// renewals are held from then on, keeps the lease that slot bought. Read
/// candidate first, then holder, the two fences are never open together,
/// and the candidate takes the line once the holder's lease ran out.
/// Dated from a moment taken before the look, the candidate took the line
/// up to the cut's length early, inside the holder's lease (#848's
/// review).
#[test]
fn a_slot_is_dated_from_when_it_was_seen() {
    let m = MemObjects::new();
    let (ch, cc) = (m.client(), m.client());
    let holder = Fence::start(line_of(Arc::clone(&ch), None), T, opts("a")).unwrap();
    assert!(matches!(holding(&holder), Status::Holding { gen: 1, .. }));
    holder.note_landed(0);
    let candidate = Fence::start(line_of(Arc::clone(&cc), None), T, opts("b")).unwrap();
    candidate.wait(BOUND, |s| matches!(s, Status::Waiting { .. }));
    // Dropped before the fences, so that a failed assertion lets their
    // threads' held requests go and the fences stop.
    let _let_go = LetGo(vec![Arc::clone(&ch), Arc::clone(&cc)]);
    let slots = || {
        m.keys()
            .iter()
            .filter(|k| k.starts_with("lease/0000000001/"))
            .count()
    };
    cc.cut(true);
    let before = slots();
    let cut = Instant::now();
    while slots() < before + 2 {
        assert!(cut.elapsed() < BOUND, "the holder renewed no more");
        std::thread::sleep(Duration::from_millis(1));
    }
    ch.hold_puts("lease/");
    // Read before the lift: no answer the candidate's look gets comes
    // before it.
    let lifted = Instant::now();
    cc.cut(false);
    let took = loop {
        let open = candidate.writes_open();
        assert!(
            !(open && holder.writes_open()),
            "both fences open {:?} after the cut was lifted",
            lifted.elapsed()
        );
        if open {
            break lifted.elapsed();
        }
        assert!(lifted.elapsed() < BOUND, "{:?}", candidate.status());
        std::thread::sleep(Duration::from_millis(1));
    };
    // Open the lease's length after the newest slot at the soonest: that
    // slot was taken before the cut was lifted, so its lease runs out
    // before 1.1 leases from the lift.
    assert!(took >= T.wait(), "took the line {took:?} after the lift");
    // The holder's fence stays shut from here on.
    let after = Instant::now();
    while after.elapsed() < T.valid {
        assert!(candidate.writes_open() && !holder.writes_open());
        std::thread::sleep(Duration::from_millis(1));
    }
    ch.let_puts_go();
    assert_eq!(
        holder.wait(BOUND, |s| matches!(s, Status::Lost { .. })),
        Status::Lost { by: 2 }
    );
    assert!(matches!(
        candidate.wait(BOUND, |s| matches!(s, Status::Holding { .. })),
        Status::Holding { gen: 2, .. }
    ));
}

/// A holder passed over puts a segment late, and a rollup crossing where
/// the next generation began: a restore reads neither -- the next
/// generation's writes from its start, the old one's segments up to it.
#[test]
fn late_put_of_an_ended_generation_is_passed_over() {
    for sealed in [false, true] {
        let m = MemObjects::new();
        let k = sealed.then(key);
        let (ch, cw) = (m.client(), m.client());
        let holder = Fence::start(line_of(Arc::clone(&ch), k.clone()), T, opts("a")).unwrap();
        holding(&holder);
        let mut src = Source::new();
        src.run("create collection notes (n int)");
        let line = line_of(Arc::clone(&cw), k.clone());
        let mut w = writer(&line, 1, 0, 0, &src, true);
        for n in 1..=5 {
            put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        }
        // Cut off, the holder's next segment waits on the wire.
        cw.hold_puts("writes-");
        ch.cut(true);
        let late = src.at() + 1;
        let record = src.run("put notes {n: 666}");
        let zombie = std::thread::spawn(move || {
            w.segment(late, &[now_ms()], &record).unwrap();
            // And a rollup of everything it put, the late one with it.
            w.roll().unwrap();
            w
        });
        let candidate = Fence::start(line_of(m.client(), k.clone()), T, opts("b")).unwrap();
        let Status::Holding {
            gen: 2, end, time, ..
        } = holding(&candidate)
        else {
            panic!("{:?}", candidate.status())
        };
        assert_eq!(end, late - 1);
        // The next generation from the line's end, its own writes.
        let mut next = Source::new();
        next.run("create collection notes (n int)");
        for n in 1..=5 {
            next.run(&format!("put notes {{n: {n}}}"));
        }
        // A crash's uploads in parts, of the old generation and of the new.
        let old_upload = Name::Image {
            seq: 9,
            time: 9,
            gen: 1,
        }
        .key();
        let own_upload = Name::Image {
            seq: 9,
            time: 9,
            gen: 2,
        }
        .key();
        m.left_upload(&old_upload);
        m.left_upload(&own_upload);
        let line2 = line_of(m.client(), k.clone());
        let mut w2 = writer(&line2, 2, end, time, &next, false);
        assert_eq!(m.uploads(), vec![own_upload]);
        for n in 100..103 {
            put(
                &mut w2,
                &mut next,
                &format!("put notes {{n: {n}}}"),
                now_ms(),
            );
        }
        cw.let_puts_go();
        let _ = zombie.join().unwrap();
        let rollup = m
            .keys()
            .into_iter()
            .find(|k| k.starts_with("roll-"))
            .expect("the zombie's rollup");
        assert!(rollup.ends_with(".g0000000001.log"), "{rollup}");
        assert!(m
            .keys()
            .iter()
            .any(|k| k.starts_with(&format!("writes-{late:020}.g0000000001"))));
        let (at, rows) = restored(&line2, Target::End, "late-put").unwrap();
        assert_eq!(at, next.at(), "sealed {sealed}");
        assert_eq!(rows, vec![1, 2, 3, 4, 5, 100, 101, 102], "sealed {sealed}");
        ch.cut(false);
    }
}

/// A holder's prune, its deletes held on the wire and let go after the
/// line moved on, finds nothing the line needs: a restore from the end
/// holds every write.
#[test]
fn late_delete_finds_nothing_needed() {
    let m = MemObjects::new();
    let (ch, cw) = (m.client(), m.client());
    let holder = Fence::start(line_of(Arc::clone(&ch), None), T, opts("a")).unwrap();
    holding(&holder);
    let mut src = Source::new();
    src.run("create collection notes (n int)");
    let line = line_of(Arc::clone(&cw), None);
    let mut w = writer(&line, 1, 0, 0, &src, true);
    for n in 1..=4 {
        put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
    }
    w.roll().unwrap();
    put_image(&mut w, &src);
    for n in 5..=8 {
        put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
    }
    cw.hold_deletes("");
    let zombie = {
        let line = Arc::clone(&line);
        std::thread::spawn(move || prune::prune(&line, 0, now_ms() + 1).unwrap())
    };
    ch.cut(true);
    let candidate = Fence::start(line_of(m.client(), None), T, opts("b")).unwrap();
    let Status::Holding {
        gen: 2, end, time, ..
    } = holding(&candidate)
    else {
        panic!("{:?}", candidate.status())
    };
    assert_eq!(end, src.at());
    let line2 = line_of(m.client(), None);
    let mut w2 = writer(&line2, 2, end, time, &src, false);
    for n in 9..=10 {
        put(
            &mut w2,
            &mut src,
            &format!("put notes {{n: {n}}}"),
            now_ms(),
        );
    }
    cw.let_deletes_go();
    let pruned = zombie.join().unwrap();
    assert!(pruned.images + pruned.writes > 0, "{pruned:?}");
    assert!(m
        .deleted()
        .iter()
        .all(|k| !k.starts_with("lease/") && !k.starts_with("gen/")));
    let (at, rows) = restored(&line2, Target::End, "late-delete").unwrap();
    assert_eq!(at, src.at());
    assert_eq!(rows, (1..=10).collect::<Vec<_>>());
    // The new holder's prune after its image: the generation that ended
    // lets go of its slots, its want, end and histories -- never a claim
    // nor a start, which bound what each generation's range holds.
    put_image(&mut w2, &src);
    // The live generation renewed once: its slot is there to be kept.
    let renewed = Instant::now();
    while !m.keys().iter().any(|k| k.starts_with("lease/0000000002/")) {
        assert!(renewed.elapsed() < BOUND, "no renewal of generation 2");
        std::thread::sleep(Duration::from_millis(2));
    }
    let before = m.keys();
    let pruned = prune::prune(&line2, 0, now_ms() + 1).unwrap();
    assert!(pruned.slots > 0 && pruned.records > 0, "{pruned:?}");
    let kept = m.keys();
    for k in [
        "gen/0000000001.claim",
        "gen/0000000001.start",
        "gen/0000000002.claim",
        "gen/0000000002.start",
    ] {
        assert!(kept.iter().any(|x| x == k), "{k} let go");
    }
    assert!(!kept.iter().any(|k| k.starts_with("lease/0000000001/")));
    assert!(kept.iter().any(|k| k.starts_with("lease/0000000002/")));
    assert!(before.iter().any(|k| k.starts_with("history.g0000000001")));
    assert!(!kept.iter().any(|k| k.starts_with("history.g0000000001")));
    let (at, rows) = restored(&line2, Target::End, "late-delete-pruned").unwrap();
    assert_eq!((at, rows), (src.at(), (1..=10).collect::<Vec<_>>()));
    ch.cut(false);
}

/// The archive never lags past the bound: segment puts hung while slots
/// land close the fence to writes, and to a landed write's answer, a lag
/// after the oldest write unput, and open it again as the put returns;
/// reads stay answered under the lease. An image's upload, hung, holds no
/// segment up.
#[test]
fn lag_closes_the_fence() {
    let m = MemObjects::new();
    let cw = m.client();
    let fence = Fence::start(line_of(m.client(), None), T, opts("a")).unwrap();
    holding(&fence);
    let mut src = Source::new();
    src.run("create collection notes (n int)");
    let line = line_of(Arc::clone(&cw), None);
    let mut w = writer(&line, 1, 0, 0, &src, true);
    w.on_put(fence.putting());
    fence.note_put(src.at());
    fence.note_landed(src.at());
    // An image hung on the wire, beside the segments.
    cw.hold_puts("image-");
    let images = w.images();
    let image = src.image();
    let at = src.at();
    let uploading = std::thread::spawn(move || {
        images
            .image(at, image.len() as u64, &mut |out| out.write_all(&image))
            .unwrap()
    });
    for n in 1..=3 {
        put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        fence.note_landed(src.at());
    }
    assert!(fence.writes_open(), "segments held up by an image");
    cw.hold_puts("writes-");
    let first = src.at() + 1;
    let record = src.run("put notes {n: 4}");
    let landed = Instant::now();
    fence.note_landed(src.at());
    let putting = std::thread::spawn(move || {
        w.segment(first, &[now_ms()], &record).unwrap();
        w
    });
    while fence.writes_open() {
        assert!(landed.elapsed() < BOUND);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        landed.elapsed() >= T.lag,
        "closed {:?} after the write",
        landed.elapsed()
    );
    assert!(fence.reads_open(), "reads under the lease");
    assert!(!fence.answers_open(), "a write answered past the lag bound");
    cw.let_puts_go();
    let _w = putting.join().unwrap();
    let back = Instant::now();
    while !fence.writes_open() {
        assert!(back.elapsed() < BOUND, "not opened again");
        std::thread::sleep(Duration::from_millis(2));
    }
    uploading.join().unwrap();
}

/// A generation starts at the line's end as its claim read it, its time
/// the line's latest: a file past the end ships its writes under the new
/// generation and a restore holds them all; a write of the new generation
/// stamped before the old one's last -- a clock behind -- is archived at
/// it, so a restore to a moment before reads none of them.
#[test]
fn start_is_the_lines_end() {
    let m = MemObjects::new();
    let first = Fence::start(line_of(m.client(), None), T, opts("a")).unwrap();
    holding(&first);
    let mut src = Source::new();
    src.run("create collection notes (n int)");
    let line = line_of(m.client(), None);
    let mut w = writer(&line, 1, 0, 0, &src, true);
    let later = now_ms() + 60_000;
    for n in 1..=3 {
        put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), later);
    }
    let latest = w.latest();
    first
        .end(
            End {
                change: w.at(),
                time: latest,
            },
            BOUND,
        )
        .unwrap();
    let second = Fence::start(line_of(m.client(), None), T, opts("b")).unwrap();
    let Status::Holding {
        gen: 2,
        end,
        time,
        after,
        how,
    } = holding(&second)
    else {
        panic!("{:?}", second.status())
    };
    assert_eq!((end, time, after, how), (src.at(), latest, 1, How::Over));
    let mut w2 = writer(&line, 2, end, time, &src, false);
    // The file went on past the line's end before it was archived: its
    // writes after the end, stamped by a clock behind the line's.
    let mut records = Vec::new();
    for n in 4..=7 {
        records.extend(src.run(&format!("put notes {{n: {n}}}")));
    }
    w2.segment(end + 1, &[1, 2, 3, 4], &records).unwrap();
    // Archived at the line's latest, the clock's 4 notwithstanding.
    let seg = Name::Segment {
        first: end + 1,
        gen: 2,
    };
    let bytes = m.bytes(&seg.key()).unwrap();
    let pick = read::Pick {
        name: seg,
        key: seg.key(),
        size: bytes.len() as u64,
        first: end + 1,
        last: Some(src.at()),
        short: false,
    };
    assert_eq!(
        read::checked(&line, &pick, bytes).unwrap(),
        (src.at(), latest)
    );
    let start = String::from_utf8(line.read_record(Name::Start(2), 2).unwrap().unwrap()).unwrap();
    assert!(
        start.starts_with(&format!("change {end}\ntime {latest}\n")),
        "{start}"
    );
    let (at, rows) = restored(&line, Target::End, "start-end").unwrap();
    assert_eq!((at, rows), (src.at(), (1..=7).collect::<Vec<_>>()));
    let (at, rows) = restored(&line, Target::Time(latest - 1), "start-before").unwrap();
    assert_eq!((at, rows), (1, vec![]));
    let (at, _) = restored(&line, Target::Time(latest), "start-at").unwrap();
    assert_eq!(at, src.at());
}

/// A takeover stopped half way ends: the candidate dies after the holder
/// handed over, and the old holder, finding no claim 1.1 leases on, takes
/// the line back at the end it put.
#[test]
fn handed_over_takes_back() {
    let m = MemObjects::new();
    let holder = Fence::start(line_of(m.client(), None), T, opts("a")).unwrap();
    holding(&holder);
    holder.note_landed(0);
    let candidate = Fence::start(line_of(m.client(), None), T, opts("b")).unwrap();
    candidate.wait(BOUND, |s| matches!(s, Status::Waiting { .. }));
    candidate.ask();
    assert_eq!(
        candidate.wait(BOUND, |s| matches!(s, Status::Waiting { asked: true, .. })),
        Status::Waiting {
            gen: 1,
            asked: true
        }
    );
    // Dies before the holder hands over: it claims nothing.
    candidate.stop();
    assert_eq!(
        holder.wait(BOUND, |s| matches!(s, Status::Wanted { .. })),
        Status::Wanted { gen: 1 }
    );
    assert!(!holder.writes_open() && !holder.reads_open());
    // From below: the clock read before the handover is asked.
    let handed = Instant::now();
    holder.hand_over(End { change: 0, time: 0 }, BOUND).unwrap();
    let back = holder.wait(BOUND, |s| matches!(s, Status::Holding { gen: 2, .. }));
    assert_eq!(
        back,
        Status::Holding {
            gen: 2,
            end: 0,
            time: 0,
            after: 0,
            how: How::TookBack
        }
    );
    assert!(handed.elapsed() >= T.wait(), "{:?}", handed.elapsed());
    assert!(holder.writes_open());
}

/// A slot's taker dies before claiming: the slot taken for the next
/// generation ends the generation for any candidate, which claims at once;
/// the old holder, back, meets the slot and stays out.
#[test]
fn taken_slot_lets_any_claim() {
    let m = MemObjects::new();
    let ch = m.client();
    let holder = Fence::start(line_of(Arc::clone(&ch), None), T, opts("a")).unwrap();
    holding(&holder);
    ch.cut(true);
    // Its lease out, a candidate took the next slot and died.
    std::thread::sleep(T.wait());
    let c = m.client();
    let newest = (1..)
        .take_while(|&n| m.keys().contains(&Name::Slot { gen: 1, n }.key()))
        .last()
        .unwrap_or(0);
    let body = Slot {
        holder: [9; 16],
        taken_for: Some(2),
    }
    .encode();
    let slot = Name::Slot {
        gen: 1,
        n: newest + 1,
    }
    .key();
    assert_eq!(fence::take(&*c, &slot, &body, BOUND), Judged::Won);
    let other = Fence::start(line_of(m.client(), None), T, opts("c")).unwrap();
    let started = Instant::now();
    assert_eq!(
        holding(&other),
        Status::Holding {
            gen: 2,
            end: 0,
            time: 0,
            after: 0,
            how: How::Over
        }
    );
    // At once: no wait of 1.1 leases on a generation a slot ended.
    assert!(started.elapsed() < T.wait() + BOUND / 2);
    ch.cut(false);
    assert_eq!(
        holder.wait(BOUND, |s| matches!(s, Status::Lost { .. })),
        Status::Lost { by: 2 }
    );
}

/// Waits until `f` says it waits on an error holding `what`: that error.
fn failing_with(f: &Fence, what: &str) -> String {
    let start = Instant::now();
    loop {
        if let Some(e) = f.failing(BOUND).filter(|e| e.contains(what)) {
            return e;
        }
        assert!(
            start.elapsed() < BOUND,
            "the fence never said `{what}`: {:?}, {:?}",
            f.status(),
            f.failing(BOUND)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A fence the store fails keeps what it waits on (`Fence::failing`),
/// tries again each poll and goes on once the store answers: a line of the
/// first layout -- its claim `gen/<g>`, a key its records begin with --
/// listed as R2 listed it on 14 December 2026, out of byte order, and
/// refused as the client refuses it; and a claim's create throttled past
/// the client's patience. Mutation: the error not kept.
#[test]
fn a_fence_keeps_what_it_waits_on() {
    let m = MemObjects::new();
    let line = line_of(m.client(), None);
    m.put_raw("gen/0000000001", b"");
    m.put_raw(&Name::Want(1).key(), b"");
    let f = Fence::start(line, T, opts("a")).unwrap();
    let e = failing_with(&f, "the store's listing is out of order");
    assert!(e.starts_with("gen/: "), "{e}");
    assert_eq!(f.status(), Status::Starting);
    m.client().delete("gen/0000000001").unwrap();
    // Generation 1 was asked to hand over and never began: passed over
    // once silent, and the line taken as the next.
    assert!(matches!(holding(&f), Status::Holding { gen: 2, .. }));

    let n = MemObjects::new();
    line_of(n.client(), None);
    let c = n.client();
    c.throttle(1000);
    let line = Arc::new(Line::open(c.clone(), None).unwrap().unwrap());
    let f = Fence::start(line, T, opts("b")).unwrap();
    let e = failing_with(&f, "429 Too Many Requests");
    assert!(e.starts_with(&Name::Claim(1).key()), "{e}");
    c.throttle(0);
    assert!(matches!(holding(&f), Status::Holding { gen: 1, .. }));
}

/// A restore fetches few objects: a day of one-second segments, rolled up
/// every ten minutes, is restored from at most 144 rollups and the 600
/// segments after the last.
#[test]
fn restore_reads_rollups() {
    const DAY: u64 = 86_399;
    let m = MemObjects::new();
    let line = line_of(m.client(), None);
    let mut src = Source::new();
    src.run("create collection notes (n int)");
    let mut w = writer(&line, 1, 0, 0, &src, false);
    // The fence's records, as a holder's claim and start leave them.
    m.put_raw(&Name::Claim(1).key(), b"");
    put_image(&mut w, &src);
    let t0 = now_ms();
    for s in 1..=DAY {
        put(
            &mut w,
            &mut src,
            &format!("put notes {{n: {s}}}"),
            t0 + s * 1000,
        );
        if s % 600 == 0 {
            w.roll().unwrap();
        }
    }
    m.take_gets();
    let (at, rows) = restored(&line, Target::End, "rollups").unwrap();
    assert_eq!((at, rows.len() as u64), (src.at(), DAY));
    let gets = m.take_gets();
    let rollups = gets.iter().filter(|k| k.starts_with("roll-")).count();
    let segments = gets.iter().filter(|k| k.starts_with("writes-")).count();
    assert!(
        rollups <= 144 && segments <= 600,
        "{rollups} rollups, {segments} segments"
    );
    assert_eq!(rollups, 143);
}

/// A hostile bucket's objects are refused by name before the restore's
/// file is begun: a size past any segment's, an object shorter than its
/// listing, a segment whose writes end before the next begins, a rollup
/// that lies about its last change, a key naming nothing of a line, and a
/// segment of another line sealed under the same key.
#[test]
fn hostile_bucket() {
    let k = key();
    let build = || {
        let m = MemObjects::new();
        let line = line_of(m.client(), Some(k.clone()));
        let mut src = Source::new();
        src.run("create collection notes (n int)");
        m.put_raw(&Name::Claim(1).key(), b"");
        let mut w = writer(&line, 1, 0, 0, &src, true);
        for n in 1..=4 {
            put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        }
        (m, line, src, w)
    };
    let seg = |n: u64| Name::Segment { first: n, gen: 1 }.key();
    let refused = |m: &MemObjects, line: &Line, what: &str, name: &str| {
        let e = restored(line, Target::End, name).unwrap_err().to_string();
        assert!(e.contains(what), "{name}: {e}");
        let _ = m;
    };

    let (m, line, _, _) = build();
    m.lie_size(&seg(2), 1 << 60);
    refused(&m, &line, &format!("{}: says it holds", seg(2)), "size");

    let (m, line, _, _) = build();
    m.lie_size(&seg(3), m.bytes(&seg(3)).unwrap().len() as u64 + 1);
    refused(&m, &line, &format!("{}: ", seg(3)), "short");

    // A segment holding one write fewer than its key and the next say.
    let (m, line, _, _) = build();
    m.put_raw(&seg(3), &m.bytes(&seg(4)).unwrap());
    refused(&m, &line, &seg(3), "range");

    let (m, line, _, mut w) = build();
    w.roll().unwrap();
    let lying = Name::Rollup {
        first: 1,
        last: 9,
        gen: 1,
    }
    .key();
    let honest = m
        .keys()
        .into_iter()
        .find(|k| k.starts_with("roll-"))
        .unwrap();
    m.put_raw(&lying, &m.bytes(&honest).unwrap());
    // Covering more than any other, it is the one the chain takes.
    refused(&m, &line, &lying, "rollup");

    // One ending at the counter's end: the chain ends there, and the
    // object is held to it.
    let (m, line, _, mut w) = build();
    w.roll().unwrap();
    let honest = m
        .keys()
        .into_iter()
        .find(|k| k.starts_with("roll-"))
        .unwrap();
    let endless = Name::Rollup {
        first: 2,
        last: u64::MAX,
        gen: 1,
    }
    .key();
    m.put_raw(&endless, &m.bytes(&honest).unwrap());
    refused(&m, &line, &endless, "endless");

    let (m, line, _, _) = build();
    m.put_raw("writes-00000000000000000002.g0000000001.bak", b"x");
    refused(
        &m,
        &line,
        "writes-00000000000000000002.g0000000001.bak: names nothing",
        "name",
    );
    // An object of the user's under the line's prefix that begins with a
    // line's key: R2 lists it before that key, out of byte order, and the
    // listing is refused as the client refuses it.
    let (m, line, _, _) = build();
    m.put_raw("writes-00000000000000000002.g0000000001.log.bak", b"x");
    refused(&m, &line, "the store's listing is out of order", "begins");

    // Another line's segment 2, sealed under the same key.
    let (other, _, _, _) = build();
    let (m, line, _, _) = build();
    m.put_raw(&seg(2), &other.bytes(&seg(2)).unwrap());
    refused(
        &m,
        &line,
        &format!("{}: is sealed as another line's", seg(2)),
        "another",
    );

    // Sizes a listing says, held before the bytes are read whole (#848's
    // review): a segment past a PUT's writes is one write's alone, by its
    // head -- the newest one too, as a holder reads the line's end; a
    // rollup past a PUT's writes and a `began` past a time's digits are
    // refused before they are fetched.
    let large = (16 << 20) + 1;
    let one = "one write's alone";
    let (m, line, _, _) = build();
    m.lie_size(&seg(5), large);
    refused(&m, &line, &format!("{}: is {large} bytes", seg(5)), "one");
    let e = read::line_end(&line, &read::View::read(&line).unwrap()).unwrap_err();
    assert!(e.to_string().contains(one), "{e}");

    let (m, line, _, mut w) = build();
    w.roll().unwrap();
    let rollup = m
        .keys()
        .into_iter()
        .find(|k| k.starts_with("roll-"))
        .unwrap();
    m.lie_size(&rollup, large);
    m.take_gets();
    refused(&m, &line, &format!("{rollup}: says it holds"), "rolled");
    assert!(!m.take_gets().contains(&rollup));

    let (m, line, _, _) = build();
    let began = Name::Began.key();
    m.put_raw(&began, "1".repeat(64).as_bytes());
    m.take_gets();
    refused(&m, &line, &format!("{began}: is not a time"), "began");
    assert!(!m.take_gets().contains(&began));

    // Unsealed, a segment's bytes can be anything: three writes and zeros
    // to past a PUT's size are refused by the first write's head, before
    // the rest reaches the disk.
    let m = MemObjects::new();
    let line = line_of(m.client(), None);
    let mut src = Source::new();
    src.run("create collection notes (n int)");
    m.put_raw(&Name::Claim(1).key(), b"");
    let mut w = writer(&line, 1, 0, 0, &src, true);
    for n in 1..=4 {
        put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
    }
    let mut forged = m.bytes(&seg(5)).unwrap();
    for k in 2..=4 {
        forged.extend_from_slice(&m.bytes(&seg(k)).unwrap()[8..]);
    }
    forged.resize(large as usize, 0);
    m.put_raw(&seg(5), &forged);
    let e = read::line_end(&line, &read::View::read(&line).unwrap()).unwrap_err();
    assert!(e.to_string().contains(one), "{e}");
    refused(
        &m,
        &line,
        &format!("{}: is {large} bytes", seg(5)),
        "forged",
    );
}

/// An image sent again after a call that failed once its upload landed
/// takes a key of its own: in parts the store keeps no sum, and the same
/// key would be read as another's. A write past one PUT goes alone in
/// parts, and a resend of it is judged by the bytes read back.
#[test]
fn an_image_sent_again_takes_a_key_of_its_own() {
    let m = MemObjects::new();
    let c = m.client();
    let line = line_of(Arc::clone(&c), None);
    let mut src = Source::new();
    src.run("create collection notes (n int, s string)");
    let mut w = writer(&line, 1, 0, 0, &src, true);
    let big = "x".repeat(17 << 20);
    let first = src.at() + 1;
    let record = src.run(&format!("put notes {{n: 1, s: '{big}'}}"));
    c.drop_answers(1);
    assert!(w.segment(first, &[now_ms()], &record).is_err());
    assert_eq!(w.at(), first - 1);
    // Landed, its answer lost: sent again as it was, read back, ours.
    w.flush().unwrap();
    assert_eq!(w.at(), first);
    let image = src.image();
    assert!(image.len() as u64 > 16 << 20);
    c.drop_answers(1);
    let images = w.images();
    assert!(images
        .image(src.at(), image.len() as u64, &mut |out| out
            .write_all(&image))
        .is_err());
    let landed: Vec<String> = m
        .keys()
        .into_iter()
        .filter(|k| k.starts_with(&format!("image-{:020}", src.at())))
        .collect();
    assert_eq!(landed.len(), 1);
    // The same key sent again is another's to a store keeping no sum.
    let again = c.create_with(&landed[0], image.len() as u64, &mut |out| {
        out.write_all(&image)
    });
    assert_eq!(again.unwrap(), fennec_http::objects::Created::Theirs);
    let second = images
        .image(src.at(), image.len() as u64, &mut |out| {
            out.write_all(&image)
        })
        .unwrap();
    assert_ne!(second, landed[0]);
    m.put_raw(&Name::Claim(1).key(), b"");
    let (at, rows) = restored(&line, Target::End, "big").unwrap();
    assert_eq!((at, rows), (src.at(), vec![1]));
}

/// A restore goes on: the line restored as it stands, then only the
/// segments put since fetched and applied to the same file before it is
/// finished -- a server taking a line from a live holder restores before
/// it asks, and applies the rest after the handover. Each object let go of
/// once applied; a segment beginning past the change wanted is a gap,
/// refused, the restore left as it stood. Told where to stop, a gap after
/// a segment applied is refused too, by the change missing, and a damaged
/// segment after one: what was applied stays, and the restore says it
/// stands there, going on from it once the rest is fetched (#848's
/// review: it answered Ok short of its stop, and a refusal part way left
/// writes in the file past the change it said).
#[test]
fn a_restore_goes_on_with_the_segments_put_since() {
    use fennec_archive::archive::Archive;
    for sealed in [false, true] {
        let m = MemObjects::new();
        let k = sealed.then(key);
        let line = line_of(m.client(), k.clone());
        m.put_raw(&Name::Claim(1).key(), b"");
        let mut src = Source::new();
        src.run("create collection notes (n int)");
        let mut w = writer(&line, 1, 0, 0, &src, true);
        for n in 1..=3 {
            put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        }
        let d = dir("goes-on");
        let (scratch, out) = (d.join("scratch"), d.join("restored.fennec"));
        let view = read::View::read(&line).unwrap();
        let sel = read::select(&line, &view, Target::End).unwrap();
        read::fetch(&line, &sel, &scratch).unwrap();
        let a = Archive::with_key(&scratch, k.clone()).unwrap();
        let mut r = a
            .restore_begun(&out, a.plan(Target::End).unwrap(), true)
            .unwrap();
        assert_eq!(r.at(), src.at());
        // The image and the writes let go of; `began` and the history,
        // a few bytes each, kept.
        let left: Vec<String> = std::fs::read_dir(&scratch)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("image-") || n.starts_with("writes-"))
            .collect();
        assert!(left.is_empty(), "{sealed}: {left:?} kept");
        // The holder goes on meanwhile.
        for n in 4..=5 {
            put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        }
        let since = |from: u64| {
            let sel = read::select(&line, &read::View::read(&line).unwrap(), Target::End).unwrap();
            read::Selected {
                image: None,
                writes: sel.writes.into_iter().filter(|p| p.first >= from).collect(),
                history: None,
                began: None,
            }
        };
        // One put past a gap: refused, the restore as it stood.
        let gap = since(r.at() + 2);
        read::fetch(&line, &gap, &scratch).unwrap();
        let e = a.restore_on(&mut r, None, true).unwrap_err().to_string();
        assert!(e.contains(&format!("{}", r.at() + 1)), "{sealed}: {e}");
        assert_eq!(r.at(), src.at() - 2);
        read::fetch(&line, &since(r.at() + 1), &scratch).unwrap();
        a.restore_on(&mut r, None, true).unwrap();
        assert_eq!(r.at(), src.at());
        for n in 6..=8 {
            put(&mut w, &mut src, &format!("put notes {{n: {n}}}"), now_ms());
        }
        let end = src.at();
        let one = |first: u64| {
            let s = since(first);
            read::Selected {
                writes: s.writes.into_iter().filter(|p| p.first == first).collect(),
                ..s
            }
        };
        read::fetch(&line, &one(end - 2), &scratch).unwrap();
        read::fetch(&line, &one(end), &scratch).unwrap();
        let e = a
            .restore_on(&mut r, Some(end), true)
            .expect_err("a gap before the stop")
            .to_string();
        assert!(
            e.contains(&format!("lacks change {}", end - 1)),
            "{sealed}: {e}"
        );
        assert_eq!(r.at(), end - 2, "{sealed}");
        read::fetch(&line, &one(end - 1), &scratch).unwrap();
        let last = scratch.join(Name::Segment { first: end, gen: 1 }.local().unwrap());
        let mut bytes = std::fs::read(&last).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&last, &bytes).unwrap();
        assert!(a.restore_on(&mut r, Some(end), true).is_err(), "{sealed}");
        assert_eq!(r.at(), end - 1, "{sealed}: the segment applied before");
        read::fetch(&line, &one(end), &scratch).unwrap();
        a.restore_on(&mut r, Some(end), true).unwrap();
        assert_eq!(r.at(), end);
        let restored = r.finish().unwrap();
        assert_eq!(restored.seq, src.at());
        let db = fennec_core::fs::open(&out).unwrap();
        assert_eq!(db.collection("notes").unwrap().store.len(), 8, "{sealed}");
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// An archiver away past what its primary kept goes on from an image, the
/// changes between in no object. The segment before such a gap ends where
/// its own writes do, not where the next one begins, and the line is read
/// as a directory's archive of the same is: it verifies, naming each gap;
/// a restore to the end, to a moment in a gap or after it, and to a change
/// some object holds answers; only one to a change in a gap is refused,
/// before its file is begun. Held to the next segment's first change, that
/// segment was refused from the archiver's return on: no verify of the
/// line, no restore to a change of the segment. Gaps after a segment, after
/// an image with no write since, after a rollup and at the line's end,
/// across two generations. Mutations: no segment short (`checked` refuses
/// the first); the chain ended at a gap no segment reaches into (the
/// verify); the image a gap ends at not fetched (the directory's verify:
/// missing changes); a segment rolled up alone fetched beside its rollup;
/// the line's end read off the last segment alone.
#[test]
fn a_gap_an_image_ends_is_named_and_restored_around() {
    let moment = || {
        std::thread::sleep(Duration::from_millis(3));
        let t = now_ms();
        std::thread::sleep(Duration::from_millis(3));
        t
    };
    for sealed in [false, true] {
        let m = MemObjects::new();
        let line = line_of(m.client(), sealed.then(key));
        let mut src = Source::new();
        src.run("create collection notes (n int)");
        let mut n = 0;
        let mut note = || {
            n += 1;
            format!("put notes {{n: {n}}}")
        };
        // What the line held at each change it holds, and the moments.
        let mut at: Vec<(Target, u64)> = Vec::new();
        m.put_raw(&Name::Claim(1).key(), b"");
        let mut w = writer(&line, 1, 0, 0, &src, true);
        for _ in 0..2 {
            put(&mut w, &mut src, &note(), now_ms());
        }
        at.extend([(Target::Change(2), 2), (Target::Change(3), 3)]);
        // Away for 4 and 5, back within the generation.
        src.run(&note());
        src.run(&note());
        at.push((Target::Time(moment()), 3));
        put_image(&mut w, &src);
        at.extend([(Target::Time(moment()), 5), (Target::Change(5), 5)]);
        put(&mut w, &mut src, &note(), now_ms());
        at.push((Target::Change(6), 6));
        // The next generation, away for 7 and 8, then for 9 at once.
        m.put_raw(&Name::Claim(2).key(), b"");
        let below = read::View::read(&line).unwrap().below(2);
        let (end, time) = read::line_end(&line, &below).unwrap();
        assert_eq!(end, 6);
        let mut w = writer(&line, 2, end, time, &src, false);
        src.run(&note());
        src.run(&note());
        put_image(&mut w, &src);
        at.push((Target::Change(8), 8));
        src.run(&note());
        at.push((Target::Time(moment()), 8));
        put_image(&mut w, &src);
        at.push((Target::Change(9), 9));
        for _ in 0..3 {
            put(&mut w, &mut src, &note(), now_ms());
        }
        at.push((Target::Change(11), 11));
        // Rolled up, and away for 13 and 14.
        w.roll().unwrap();
        assert_eq!(w.rollups, 1);
        src.run(&note());
        src.run(&note());
        at.push((Target::Time(moment()), 12));
        put_image(&mut w, &src);
        at.push((Target::Time(moment()), 14));
        put(&mut w, &mut src, &note(), now_ms());
        at.extend([(Target::Change(12), 12), (Target::Change(15), 15)]);
        // Away for 16, no write after it.
        src.run(&note());
        put_image(&mut w, &src);
        at.extend([(Target::Time(moment()), 16), (Target::End, 16)]);
        let ends = || {
            let view = read::View::read(&line).unwrap();
            read::line_end(&line, &view).unwrap().0
        };
        assert_eq!(ends(), 16);

        let d = dir("gaps");
        let v = root::verify_line(&line, &d.join("verify")).unwrap();
        assert_eq!((v.first, v.last), (1, 15));
        // The last gap, before no write, is known by the image alone, which
        // `fennec verify` of one line reads beside the rest.
        assert_eq!(v.gaps, [(4, 5), (7, 9), (13, 14)]);
        assert_eq!(v.images, 4, "the oldest, and those the gaps end at");
        let whole = d.join("whole");
        read::fetch_whole(&line, &whole, true).unwrap();
        let v = read::scratch_archive(&line, &whole)
            .unwrap()
            .verify()
            .unwrap();
        assert_eq!((v.first, v.last, v.images), (1, 16, 5));
        assert_eq!(v.gaps, [(4, 5), (7, 9), (13, 14), (16, 16)]);
        for (to, change) in at {
            let (got, ns) = restored(&line, to, "around").unwrap_or_else(|e| panic!("{to:?}: {e}"));
            assert_eq!(got, change, "{to:?}");
            assert_eq!(ns, (1..change as i64).collect::<Vec<_>>(), "{to:?}");
        }
        for (change, before) in [(4, 3), (7, 6), (13, 12)] {
            let e = restored(&line, Target::Change(change), "in-a-gap").unwrap_err();
            assert_eq!(
                e.to_string(),
                format!(
                    "the line lacks change {}: writes after it are kept, none holds it (a \
                     restore can reach the change before it on purpose, with --to-change \
                     {before})",
                    before + 1
                )
            );
        }

        // Away again for 18, and killed as its image landed, the write
        // before it not rolled up: the next holder begins at the image.
        put(&mut w, &mut src, &note(), now_ms());
        assert_eq!(ends(), 17);
        src.run(&note());
        land_image(&w, &src);
        drop(w);
        assert_eq!(ends(), 18);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Guarantee 17, the review's case of #854's line: a `.start` that lands
/// late cuts no range. Generation 1 holds from 0, its segment of the next
/// three writes still on its way; 2 claims and reads the line's end before
/// that segment, its `.start` on its way in turn; 1's segment lands; 3
/// claims, reads past it and begins `after` the head it read, 1; then 2's
/// `.start` lands. Along the chain 2 is off it, 1's range runs to where 3
/// began, and a restore holds every change. Mutation: a range bounded by
/// the next `.start` present, which cuts 1's at 2's and holds 1's segment
/// in no range.
#[test]
fn a_late_start_is_off_the_chain() {
    let m = MemObjects::new();
    let (c1, c2, c3) = (m.client(), m.client(), m.client());
    let _go = LetGo(vec![Arc::clone(&c1), Arc::clone(&c2)]);
    let mut src = Source::new();
    let line1 = line_of(Arc::clone(&c1), None);
    let mut w1 = writer(&line1, 1, 0, 0, &src, false);
    put(&mut w1, &mut src, "create collection notes (n int)", 1);
    put_image(&mut w1, &src);
    for n in 0..3 {
        put(&mut w1, &mut src, &format!("put notes {{n: {n}}}"), 2);
    }
    // 1's next segment, held on its way.
    let first = src.at() + 1;
    let mut records = Vec::new();
    for n in 3..6 {
        records.extend(src.run(&format!("put notes {{n: {n}}}")));
    }
    c1.hold_puts("writes-");
    let late_segment = std::thread::spawn(move || {
        w1.segment(first, &[3, 3, 3], &records).unwrap();
        w1
    });
    // 2 reads the end before it, and its `.start` is held in turn.
    let line2 = line_of(Arc::clone(&c2), None);
    let below2 = read::View::read(&line2).unwrap().below(2);
    let (end2, time2) = read::line_end(&line2, &below2).unwrap();
    assert_eq!(end2, first - 1);
    c2.hold_puts("gen/");
    let src2 = Source::new();
    let history2 = src2.db.history().clone();
    let late_start = std::thread::spawn(move || {
        let start = Start {
            change: end2,
            time: time2,
            history: history2.current(),
            after: below2.head().unwrap_or(0),
        };
        LineWriter::begin(line2, 2, start, &history2).unwrap();
    });
    // 1's segment lands; 3 claims, reads past it and begins after 1.
    c1.let_puts_go();
    let w1 = late_segment.join().unwrap();
    assert_eq!(w1.at(), src.at());
    let line3 = line_of(c3, None);
    let view3 = read::View::read(&line3).unwrap();
    assert_eq!(view3.below(3).head(), Some(1), "2's start has not landed");
    let (end3, time3) = read::line_end(&line3, &view3.below(3)).unwrap();
    assert_eq!(end3, src.at());
    let mut w3 = writer(&line3, 3, end3, time3, &src, false);
    put(&mut w3, &mut src, "put notes {n: 6}", 4);
    // Then 2's `.start` lands.
    c2.let_puts_go();
    late_start.join().unwrap();
    let view = read::View::read(&line3).unwrap();
    assert_eq!(view.head(), Some(3));
    assert_eq!(view.range(1).unwrap(), Some((0, Some(end3))));
    assert_eq!(view.range(2).unwrap(), None, "2 is off the chain");
    assert_eq!(view.range(3).unwrap(), Some((end3, None)));
    assert_eq!(view.chain().unwrap(), [3, 1]);
    let (at, ns) = restored(&line3, Target::End, "late-start").unwrap();
    assert_eq!((at, ns), (src.at(), (0..7).collect::<Vec<i64>>()));
}

/// An `after` naming a generation that holds no `.start`, or none below
/// its own, is refused by name: a hostile bucket's chain is no loop.
#[test]
fn a_chain_out_of_shape_is_refused_by_name() {
    for (after, why) in [(5, "not one below its own"), (2, "holds no .start")] {
        let m = MemObjects::new();
        let line = line_of(m.client(), None);
        let src = Source::new();
        writer(&line, 1, 0, 0, &src, false);
        let start = Start {
            change: 0,
            time: 0,
            history: 0,
            after,
        };
        m.put_raw(&Name::Start(3).key(), &start.encode());
        let e = read::View::read(&line).unwrap().range(1).unwrap_err();
        assert!(e.to_string().contains(why), "{e}");
        assert!(e.to_string().contains("gen/0000000003.start"), "{e}");
    }
}

/// One database's line followed from a primary (`follow::follow`), on a
/// thread of its own: what it said kept.
struct Following {
    stop: Arc<std::sync::atomic::AtomicBool>,
    done: std::thread::JoinHandle<std::io::Result<()>>,
    said: Arc<Mutex<Vec<String>>>,
}

fn following(line: Arc<Line>, url: &str, settle: Duration) -> Following {
    use fennec_archive::bucket_line::follow::{self, Archiving};
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let (flag, words) = (Arc::clone(&stop), Arc::clone(&said));
    let upstream =
        fennec_http::replication::Upstream::new(url, crate::archive::TOKEN.into()).unwrap();
    let a = Archiving {
        timings: Timings {
            renew: Duration::from_millis(200),
            valid: Duration::from_millis(1000),
            lag: Duration::from_millis(1000),
        },
        put_every: Duration::from_millis(20),
        image_every: Duration::from_secs(3600),
        keep: None,
        settle,
        host: "test".into(),
        version: "0.0.0".into(),
    };
    let done = std::thread::spawn(move || {
        let report = move |s: &str| words.lock().unwrap().push(s.to_string());
        follow::follow(line, &upstream, &a, &flag, &report)
    });
    Following { stop, done, said }
}

impl Following {
    fn said(&self, what: &str) -> bool {
        self.said.lock().unwrap().iter().any(|s| s.contains(what))
    }

    /// Waits until `cond` holds, [`BOUND`] at most, a failure naming what
    /// the archiver said.
    fn until(&self, what: &str, mut cond: impl FnMut() -> bool) {
        let end = Instant::now() + BOUND;
        while !cond() {
            let said = self.said.lock().unwrap().join("\n  ");
            assert!(Instant::now() < end, "{what}; the archiver said:\n  {said}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn finish(self) -> std::io::Result<()> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.done.join().unwrap()
    }

    /// How it ended by itself, [`BOUND`] at most: refused.
    fn refused(self) -> std::io::Error {
        self.until("the archiver was not refused", || self.done.is_finished());
        self.done.join().unwrap().unwrap_err()
    }
}

/// A line holds one database: an archiver of another's primary is refused
/// wherever that one stands, putting nothing of it, and the generation it
/// claimed is ended so that the next start takes the line at once. Past the
/// line's end its image was taken as the line going on. The database the
/// line holds, forked short of its end, goes on past it from an image.
/// Mutation: the place judged by its change alone (`seq <= at`).
#[test]
fn a_line_is_refused_another_databases_primary_wherever_it_stands() {
    let d = dir("another");
    let settle = Duration::from_secs(3600);
    let made = |name: &str, notes: usize| {
        let p = crate::archive::primary(&d.join(name), 1 << 20);
        p.exec("create collection notes (n int)");
        for n in 0..notes {
            p.exec(&format!("put notes {{n: {n}}}"));
        }
        p
    };
    let p = made("p.fennec", 4);
    let m = MemObjects::new();
    let line = || line_of(m.client(), None);
    let end = || {
        read::line_end(&line(), &read::View::read(&line()).unwrap())
            .unwrap()
            .0
    };
    let a = following(line(), &p.url, settle);
    a.until("the line did not reach the primary", || end() == p.seq());
    p.exec("put notes {n: 4}");
    a.until("the line did not reach the write", || end() == p.seq());
    a.finish().unwrap();
    let at = p.seq();
    for (gen, notes, why) in [
        (
            2,
            1,
            "it was restored to an earlier moment, or is another database. Its writes would \
             land among those the line holds",
        ),
        (3, 9, "it is another database, and the line holds one"),
    ] {
        let other = made(&format!("other-{notes}.fennec"), notes);
        assert_eq!(other.seq() > at, notes == 9);
        let e = following(line(), &other.url, settle).refused();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
        assert_eq!(
            e.to_string(),
            format!(
                "the primary is at change {} on a history that does not lead from the line's \
                 change {at}: {why}; archive it under a prefix of its own",
                other.seq()
            )
        );
        assert!(m.keys().contains(&Name::End(gen).key()), "{:?}", m.keys());
        assert_eq!(end(), at);
    }
    // The line's own database, restored to an earlier moment and gone on
    // past the line's end.
    let back = d.join("back.fennec");
    read::restore(&line(), &back, Target::Change(at - 1), &d.join("s")).unwrap();
    let q = crate::archive::primary(&back, 1 << 20);
    while q.seq() <= at {
        q.exec("put notes {n: 100}");
    }
    let a = following(line(), &q.url, settle);
    a.until("the line did not go on", || end() == q.seq());
    a.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// A writer given another key than its line's is refused before it claims a
/// generation: a fence, which a server's home and a node's root start as an
/// archiver does. Claimed first, the line had a generation no one read past,
/// the archiver trying again without an end and the one with the right key
/// waiting behind it. A store failing that look is no refusal: the protocol
/// asks again. Mutations: no look; the look's every error a refusal.
#[test]
fn another_key_claims_nothing_of_a_line() {
    let d = dir("another-key");
    let p = crate::archive::primary(&d.join("p.fennec"), 1 << 20);
    p.exec("create collection t (n int)");
    let m = MemObjects::new();
    let other = Key::from_hex(&"a5".repeat(32)).unwrap();
    let settle = Duration::from_secs(3600);
    let a = following(line_of(m.client(), Some(key())), &p.url, settle);
    a.until("generation 1 held", || a.said("holding generation 1"));
    a.finish().unwrap();
    let before = m.keys();
    let mis = line_of(m.client(), Some(other));
    let fence = Fence::start(Arc::clone(&mis), T, opts("other"));
    let archiver = following(mis, &p.url, settle).refused();
    for e in [fence.err().expect("a fence of another key"), archiver] {
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
        assert_eq!(
            e.to_string(),
            "the line does not open with the key given, and nothing of it was claimed: \
             gen/0000000001.start: frame 0 does not open: another key, or bytes changed"
        );
    }
    assert_eq!(m.keys(), before, "a refused writer left a key");
    let c = m.client();
    let right = line_of(Arc::clone(&c), Some(key()));
    c.fail_lists(1);
    let f = Fence::start(right, T, opts("own")).unwrap();
    assert!(matches!(holding(&f), Status::Holding { gen: 2, .. }));
    drop(f);
    let _ = std::fs::remove_dir_all(&d);
}

/// A line's archiver sweeps the uploads in parts earlier generations left
/// as it begins and again at its settle: one the begin's sweep missed --
/// its store failing the listing, as a create landing after that sweep is
/// missed -- is aborted then, never one of its own generation's, each
/// sweep said. Nothing held either until an outside review's second round
/// (21 December 2026). Mutations: no sweep at the settle; the begin's
/// failed sweep unsaid; the settle's sweep of its own generation.
#[test]
fn an_archivers_line_sweeps_earlier_generations_uploads_again_at_its_settle() {
    let d = dir("resweep");
    let p = crate::archive::primary(&d.join("p.fennec"), 1 << 20);
    p.exec("create collection t (n int)");
    p.exec("put t {n: 1}");
    let m = MemObjects::new();
    let first = following(
        line_of(m.client(), None),
        &p.url,
        Duration::from_millis(500),
    );
    first.until("generation 1 held", || first.said("holding generation 1"));
    first.finish().unwrap();
    // A crash's uploads of an image: generation 1's, and generation 2's,
    // which the next holder's sweeps never take.
    let image = |gen: u64| {
        Name::Image {
            seq: 9,
            time: 9,
            gen,
        }
        .key()
    };
    m.left_upload(&image(1));
    m.left_upload(&image(2));
    let c = m.client();
    c.fail_aborts(1);
    let next = following(line_of(c, None), &p.url, Duration::from_millis(500));
    next.until("generation 2 held", || next.said("holding generation 2"));
    assert!(next.said("were not all aborted"));
    next.until("the settle swept generation 1's upload", || {
        m.uploads() == [image(2)]
    });
    next.until("the settle's sweep said", || {
        next.said("aborted 1 uploads in parts")
    });
    next.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}
