//! A replica applies the records its primary appended, numbered as the
//! primary numbered them, and has to end up answering every query the way
//! the primary does -- through its indexes as well as its documents -- and
//! reopening from its own file at the same change.

use fennec_core::engine::writes_in;
use fennec_core::prelude::*;
use std::sync::{Arc, Mutex};

/// Writes with their numbers, as a sink is handed them.
type Numbered = Vec<(u64, Vec<u8>)>;

/// Rows by id, as a query answers them.
type Rows = Vec<(u64, Vec<Value>)>;

/// A file in memory that also keeps the writes it was handed, with their
/// numbers: what a primary's feed would pass on.
#[derive(Clone)]
struct Tap {
    file: Arc<Mutex<Vec<u8>>>,
    writes: Arc<Mutex<Numbered>>,
}

impl Default for Tap {
    /// A new file holds its signature, as `FileSink::open` leaves one.
    fn default() -> Tap {
        Tap {
            file: Arc::new(Mutex::new(fennec_core::engine::MAGIC.to_vec())),
            writes: Arc::default(),
        }
    }
}

impl Sink for Tap {
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.file.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn record(&mut self, seq: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.file.lock().unwrap().extend_from_slice(bytes);
        self.writes.lock().unwrap().push((seq, bytes.to_vec()));
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        *self.file.lock().unwrap() = bytes.to_vec();
        Ok(())
    }
}

impl Tap {
    fn database(&self) -> Database {
        let mut db = Database::with_sink(Box::new(self.clone()));
        let file = self.file.lock().unwrap().clone();
        if file.len() > 8 {
            db.load(&file).expect("load");
        }
        db
    }
    fn reopen(&self) -> Database {
        let mut db = Database::new();
        db.load(&self.file.lock().unwrap()).expect("reopen");
        db
    }
    /// The records numbered `from + 1` on, one after another.
    fn since(&self, from: u64) -> Numbered {
        let w = self.writes.lock().unwrap();
        w.iter().filter(|(s, _)| *s > from).cloned().collect()
    }
}

fn exec(db: &mut Database, sql: &str, params: &[Value]) {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn rows(db: &Database, sql: &str, params: &[Value]) -> Rows {
    let r = db
        .query(&fennec_ql::parse_one(sql).expect("parse"), params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    r.rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| (r.id, r.values.clone()))
        .collect()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn vector(&mut self, dim: usize) -> Value {
        Value::Vector(
            (0..dim)
                .map(|_| (self.below(20_000) as f32) / 10_000.0 - 1.0)
                .collect(),
        )
    }
}

const DIM: usize = 8;

/// Everything a reader could ask for with one right answer: the documents,
/// and what the text, hash and ordered indexes and an exact `near` answer.
/// The graph gets [`graph_holds_the_live_vectors`] instead: it is built from
/// the same vectors but not in the same batches, and an approximate search
/// over a different graph may rank a close call the other way.
fn answers(db: &Database, probe: &Value) -> Vec<(String, Rows)> {
    let mut out = Vec::new();
    for name in db.collection_names() {
        out.push((name.clone(), rows(db, &format!("get {name}"), &[])));
    }
    if db.collection_names().iter().any(|n| n == "docs") {
        for sql in [
            r#"get docs select id match title "alpha""#,
            r#"get docs select id where tag = "t3""#,
            "get docs select id, n where n >= 20 and n < 60 order n desc limit 7",
            "get docs select id, score where score >= 10.0 order score limit 9",
            "get docs select id near v $1 exact limit 5",
        ] {
            out.push((sql.to_string(), rows(db, sql, std::slice::from_ref(probe))));
        }
    }
    out
}

/// The graph holds a node for every document with a vector and none for a
/// document that is gone, and at this size its search finds what an exact
/// one does.
fn graph_holds_the_live_vectors(db: &Database, probe: &Value) {
    let stats = db.stats();
    let docs = stats.iter().find(|c| c.name == "docs").unwrap();
    let with_vector = rows(db, "get docs select v", &[])
        .iter()
        .filter(|(_, v)| matches!(v[0], Value::Vector(_)))
        .count();
    assert_eq!(docs.vector_indexes[0].count, with_vector);
    let exact = rows(
        db,
        "get docs select id near v $1 exact limit 5",
        std::slice::from_ref(probe),
    );
    let ann = rows(
        db,
        "get docs select id near v $1 limit 5",
        std::slice::from_ref(probe),
    );
    assert_eq!(ann, exact);
}

/// A primary's day: collections made and dropped, an index added under
/// load, documents written, rewritten and deleted -- some of them twice in
/// one statement.
fn workload(db: &mut Database, rng: &mut Rng, rounds: usize) {
    exec(
        db,
        &format!(
            "create collection docs (title text @text, tag text @hash, n int @sorted, \
             score float, v vector<{DIM}> @hnsw(cosine, m=8, ef_construction=64))"
        ),
        &[],
    );
    exec(db, "create collection notes (body text)", &[]);
    for round in 0..rounds {
        for _ in 0..20 {
            let word = ["alpha", "beta", "gamma"][rng.below(3) as usize];
            exec(
                db,
                "put docs {title: $1, tag: $2, n: $3, score: $4, v: $5}",
                &[
                    Value::Text(format!("{word} {}", rng.below(100))),
                    Value::Text(format!("t{}", rng.below(5))),
                    Value::Int(rng.below(100) as i64),
                    Value::Float(rng.below(1000) as f64 / 10.0),
                    rng.vector(DIM),
                ],
            );
        }
        // One statement that writes the same document twice, and one that
        // puts a document back after its delete.
        let id = 1 + rng.below(20 * (round as u64 + 1));
        exec(
            db,
            &format!("put docs [{{id: {id}, n: 1, v: $1}}, {{id: {id}, n: 2, v: $2}}]"),
            &[rng.vector(DIM), rng.vector(DIM)],
        );
        exec(
            db,
            &format!(
                "set docs {{n: {}, title: \"gamma set\"}} where n < {}",
                rng.below(100),
                rng.below(30)
            ),
            &[],
        );
        exec(db, &format!("del docs where n = {}", rng.below(100)), &[]);
        exec(
            db,
            &format!(
                "put docs {{id: {}, title: \"alpha back\", v: $1}}",
                1 + rng.below(20)
            ),
            &[rng.vector(DIM)],
        );
        exec(db, "put notes {body: \"x\"}", &[]);
        if round == 1 {
            exec(db, "create index on docs (score) @sorted", &[]);
            exec(db, "drop collection notes", &[]);
            exec(
                db,
                "create collection notes (body text @text, k int @hash)",
                &[],
            );
        }
    }
}

#[test]
fn a_replica_applying_the_writes_answers_as_its_primary_does() {
    let primary_file = Tap::default();
    let mut primary = primary_file.database();
    let mut rng = Rng(0x9e3779b97f4a7c15);
    workload(&mut primary, &mut rng, 4);

    // The replica is fed in pieces of every size, and checked after each.
    let replica_file = Tap::default();
    let mut replica = replica_file.database();
    replica.follow(vec![(7, 0)]).unwrap();
    let writes = primary_file.since(0);
    // A statement's writes are one record, of as many frames.
    let counted: u64 = writes.iter().map(|(_, r)| writes_in(r).unwrap()).sum();
    assert_eq!(counted, primary.change_seq());
    assert!(writes.len() < counted as usize);
    let mut at = 0;
    let probe = rng.vector(DIM);
    while at < writes.len() {
        let n = (1 + rng.below(40) as usize).min(writes.len() - at);
        let mut records = Vec::new();
        let mut last = replica.change_seq();
        for (seq, bytes) in &writes[at..at + n] {
            // Each numbered as its last write, on from where the replica
            // stands.
            last += writes_in(bytes).unwrap();
            assert_eq!(*seq, last);
            records.extend_from_slice(bytes);
        }
        assert_eq!(replica.apply(&records).unwrap(), n);
        at += n;
        assert_eq!(replica.change_seq(), writes[at - 1].0);
    }
    assert_eq!(replica.change_seq(), primary.change_seq());
    assert_eq!(answers(&replica, &probe), answers(&primary, &probe));
    graph_holds_the_live_vectors(&replica, &probe);

    // The replica numbered each record as the primary did, so a replica of
    // the replica is fed the same stream.
    let relayed: Numbered = replica_file.since(0);
    assert_eq!(relayed, writes);

    // Its file reopens at the same change, still following.
    let reopened = replica_file.reopen();
    assert_eq!(reopened.change_seq(), primary.change_seq());
    assert!(reopened.history().following);
    assert_eq!(answers(&reopened, &probe), answers(&primary, &probe));
}

#[test]
fn a_replica_catches_up_from_an_image_then_the_writes_after_it() {
    let primary_file = Tap::default();
    let mut primary = primary_file.database();
    let mut rng = Rng(42);
    workload(&mut primary, &mut rng, 2);
    exec(&mut primary, "compact", &[]);
    let image = primary.snapshot();
    let at = primary.change_seq();
    workload_more(&mut primary, &mut rng);

    // A replica that held something else entirely.
    let replica_file = Tap::default();
    let mut replica = replica_file.database();
    exec(&mut replica, "create collection stale (x int)", &[]);
    exec(&mut replica, "put stale {x: 1}", &[]);
    let mut fresh = Database::new();
    fresh.load(&image).unwrap();
    replica.adopt(fresh, &image).unwrap();
    replica.follow(vec![(9, 0)]).unwrap();
    assert_eq!(replica.change_seq(), at);
    let mut records = Vec::new();
    for (_, bytes) in primary_file.since(at) {
        records.extend_from_slice(&bytes);
    }
    replica.apply(&records).unwrap();

    let probe = rng.vector(DIM);
    assert_eq!(answers(&replica, &probe), answers(&primary, &probe));
    graph_holds_the_live_vectors(&replica, &probe);
    // The file is the image and the records after it.
    let reopened = replica_file.reopen();
    assert_eq!(reopened.change_seq(), primary.change_seq());
    assert_eq!(answers(&reopened, &probe), answers(&primary, &probe));
    assert!(reopened.collection("stale").is_err());
}

fn workload_more(db: &mut Database, rng: &mut Rng) {
    for _ in 0..30 {
        exec(
            db,
            "put docs {title: \"alpha late\", tag: \"t3\", n: $1, v: $2}",
            &[Value::Int(rng.below(100) as i64), rng.vector(DIM)],
        );
    }
    exec(db, "del docs where n < 10", &[]);
    exec(db, "put notes {body: \"late\", k: 3}", &[]);
}

#[test]
fn a_following_database_takes_no_write_of_its_own() {
    let file = Tap::default();
    let mut db = file.database();
    exec(&mut db, "create collection c (x int)", &[]);
    exec(&mut db, "put c {x: 1}", &[]);
    db.follow(vec![(5, 0)]).unwrap();

    let put = fennec_ql::parse_one("put c {x: 2}").unwrap();
    match db.execute(&put) {
        Err(Error::ReadOnly(_)) => {}
        other => panic!("a replica took a write: {other:?}"),
    }
    let drop = fennec_ql::parse_one("drop collection c").unwrap();
    assert!(matches!(db.execute(&drop), Err(Error::ReadOnly(_))));
    // Reads go on, and so does `compact`: it changes no document.
    assert_eq!(rows(&db, "get c", &[]).len(), 1);
    exec(&mut db, "compact", &[]);

    // Promoted, it takes writes again, on a history of its own.
    let seq = db.change_seq();
    db.fork(11).unwrap();
    exec(&mut db, "put c {x: 2}", &[]);
    assert_eq!(db.history().lineage, vec![(5, 0), (11, seq)]);
    assert!(!db.history().following);

    // The history is not a write: it moved no counter, and a checkpoint's
    // image keeps it as the tail after the image does.
    assert_eq!(db.change_seq(), seq + 1);
    assert_eq!(file.reopen().history(), db.history());
    db.checkpoint().unwrap();
    assert_eq!(file.reopen().history(), db.history());
    assert_eq!(file.reopen().change_seq(), seq + 1);
}

#[test]
fn a_write_that_is_not_there_to_apply_is_refused() {
    let primary_file = Tap::default();
    let mut primary = primary_file.database();
    exec(&mut primary, "create collection c (x int @hash)", &[]);
    exec(&mut primary, "put c {x: 1}", &[]);
    exec(&mut primary, "put c {x: 2}", &[]);
    let w = primary_file.since(0);

    // A write to a collection the replica never saw.
    let mut replica = Database::new();
    match replica.apply(&w[1].1) {
        Err(Error::Corrupt(_)) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(replica.change_seq(), 0);

    // A batch cut inside a record: what came before it stays applied.
    let mut records = w[0].1.clone();
    records.extend_from_slice(&w[1].1);
    records.extend_from_slice(&w[2].1[..w[2].1.len() - 1]);
    assert!(replica.apply(&records).is_err());
    assert_eq!(replica.change_seq(), 2);
    assert_eq!(rows(&replica, "get c where x = 1", &[]).len(), 1);
    assert_eq!(rows(&replica, "get c where x = 2", &[]).len(), 0);
    replica.apply(&w[2].1).unwrap();
    assert_eq!(rows(&replica, "get c where x = 2", &[]).len(), 1);

    // A collection made twice.
    assert!(matches!(replica.apply(&w[0].1), Err(Error::Corrupt(_))));
}

/// A record of a kind no version writes, and one whose sum fails -- a
/// primary's damaged on the way, or a stand-in's at the primary's address
/// -- are each refused in words, nothing of it applied: the records before
/// it in the message landed, the counter at the last of them, and none
/// after it taken. Sent again whole, the writes land.
#[test]
fn a_record_of_an_unknown_kind_or_failing_its_sum_is_refused_and_none_of_it_applied() {
    let primary_file = Tap::default();
    let mut primary = primary_file.database();
    exec(&mut primary, "create collection c (x int @hash)", &[]);
    for x in 1..=3 {
        exec(&mut primary, "put c {x: $1}", &[Value::Int(x)]);
    }
    let w = primary_file.since(0);
    assert_eq!(w.len(), 4);
    // The second put's record, its kind made 30 under the checked bit and
    // its claim's width, and summed anew -- its CRC32C over all but its
    // last four bytes, there: framed and summed as a write is, of a kind
    // no version writes.
    let unknown = {
        let mut r = w[2].1.clone();
        assert_eq!(r[0] & 0x80, 0x80, "a checked record");
        r[0] = (r[0] & !0x1f) | 30;
        let end = r.len() - 4;
        let sum = fennec_core::crc::crc32c(0, &r[..end]);
        r[end..].copy_from_slice(&sum.to_le_bytes());
        r
    };
    // The same record with a byte of its body changed, its sum as written.
    let damaged = {
        let mut r = w[2].1.clone();
        let mid = r.len() / 2;
        r[mid] ^= 0x40;
        r
    };
    for (case, bad, says) in [
        ("an unknown kind", unknown, "kind 30"),
        ("a failing sum", damaged, "checksum"),
    ] {
        let mut replica = Database::new();
        let mut records = w[0].1.clone();
        records.extend_from_slice(&w[1].1);
        records.extend_from_slice(&bad);
        records.extend_from_slice(&w[3].1);
        let e = replica.apply(&records).expect_err(case);
        assert!(e.to_string().contains(says), "{case}: {e}");
        assert_eq!(replica.change_seq(), 2, "{case}");
        assert_eq!(rows(&replica, "get c where x = 1", &[]).len(), 1, "{case}");
        for x in [2, 3] {
            let found = rows(&replica, "get c where x = $1", &[Value::Int(x)]);
            assert!(found.is_empty(), "{case}: x = {x} applied");
        }
        replica.apply(&w[2].1).unwrap();
        replica.apply(&w[3].1).unwrap();
        assert_eq!(replica.change_seq(), 4, "{case}");
    }
}

/// A replica applies a write through the write path's index upkeep, so an
/// update of another field keeps the vector's node there as on its primary:
/// it retired the node and inserted it again, a tombstone per update.
#[test]
fn a_replica_keeps_the_nodes_of_vectors_a_rewrite_leaves_alone() {
    let primary_file = Tap::default();
    let mut primary = primary_file.database();
    let mut rng = Rng(7);
    exec(
        &mut primary,
        "create collection notes (title text, v vector<8> @hnsw(cosine, m=8))",
        &[],
    );
    for i in 0..50 {
        let title = Value::Text(format!("t{i}"));
        exec(
            &mut primary,
            "put notes {title: $1, v: $2}",
            &[title, rng.vector(DIM)],
        );
    }
    exec(&mut primary, "set notes {title: \"renamed\"}", &[]);

    let replica_file = Tap::default();
    let mut replica = replica_file.database();
    replica.follow(vec![(7, 0)]).unwrap();
    let mut records = Vec::new();
    for (_, bytes) in primary_file.since(0) {
        records.extend_from_slice(&bytes);
    }
    replica.apply(&records).unwrap();
    let dead = |db: &Database| db.collection("notes").unwrap().vectors["v"].dead();
    assert_eq!(dead(&primary), 0);
    assert_eq!(dead(&replica), 0);
    let probe = rng.vector(DIM);
    assert_eq!(answers(&replica, &probe), answers(&primary, &probe));
    let near = "get notes select id near v $1 limit 5";
    assert_eq!(
        rows(&replica, near, std::slice::from_ref(&probe)),
        rows(&primary, near, std::slice::from_ref(&probe))
    );
}

/// Where each record of `bytes` -- a file's, from `from` -- starts and
/// ends, and its kind without the checksum's bits.
#[cfg(feature = "std-fs")]
fn records_of(bytes: &[u8], from: usize) -> Vec<(usize, usize, u8)> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < bytes.len() {
        let mut p = pos + 1;
        fennec_core::codec::get_uvarint(bytes, &mut p).unwrap();
        let len = fennec_core::codec::get_uvarint(bytes, &mut p).unwrap() as usize;
        let kind = match bytes[pos] & 0x80 {
            0 => bytes[pos],
            _ => bytes[pos] & 0x1f,
        };
        out.push((pos, p + len, kind));
        pos = p + len;
    }
    out
}

/// A primary's writes, from its file: what its feed would send.
#[cfg(feature = "std-fs")]
fn writes_of(file: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (s, e, kind) in records_of(file, 8) {
        if matches!(kind, 1 | 2 | 3 | 5 | 9 | 12 | 13) {
            out.extend_from_slice(&file[s..e]);
        }
    }
    out
}

/// A replica's own compact carries a collection its primary made while it
/// ran, under an id the primary handed out again: a primary that compacted
/// a dropped collection away and opened its file again gives that id once
/// more, below the next id the replica keeps -- the highest it applied.
/// Looked for by the ids handed out since, the collection was missed, and
/// the compact refused at every try while it stood.
#[cfg(feature = "std-fs")]
#[test]
fn a_replicas_compact_carries_a_collection_made_under_an_id_handed_out_again() {
    let tap = Tap::default();
    let mut primary = tap.database();
    exec(&mut primary, "create collection a (x int)", &[]);
    exec(&mut primary, "create collection b (y int)", &[]);
    exec(&mut primary, "put b {y: 1}", &[]);
    exec(&mut primary, "drop collection b", &[]);
    for i in 0..80 {
        exec(&mut primary, &format!("put a {{x: {i}}}"), &[]);
    }
    exec(&mut primary, "del a where x < 30", &[]);
    let dir = std::env::temp_dir().join(format!("fennec-replica-ids-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let r_path = dir.join("replica.fennec");
    let mut replica = fennec_core::fs::open(&r_path).unwrap();
    replica.follow(vec![(7, 0)]).unwrap();
    for (_, rec) in tap.since(0) {
        replica.apply(&rec).unwrap();
    }
    // `b` compacted away and the file opened again: its id is free.
    exec(&mut primary, "compact", &[]);
    let mut primary = tap.database();
    let seq = primary.change_seq();
    assert_eq!(seq, replica.change_seq());
    let side = r_path.with_extension("fennec.beside");
    let replica = std::sync::RwLock::new(replica);
    let compact = fennec_ql::parse_one("compact").unwrap();
    let mut made = false;
    Database::maintain_with(&replica, &compact, &mut || {
        // Once the side file is being written, and the replica free.
        if side.exists() && !made {
            made = true;
            exec(&mut primary, "create collection c (z int)", &[]);
            exec(&mut primary, "put c {z: 5}", &[]);
            let mut w = replica.write().unwrap();
            for (_, rec) in tap.since(seq) {
                w.apply(&rec).unwrap();
            }
        }
    })
    .unwrap()
    .expect("the replica's compact carries `c`");
    assert!(made);
    let replica = replica.into_inner().unwrap();
    assert_eq!(replica.compactions(), 1);
    assert_eq!(rows(&replica, "get c", &[]), rows(&primary, "get c", &[]));
    drop(replica);
    let back = fennec_core::fs::open(&r_path).unwrap();
    assert_eq!(back.collection_names(), ["a", "c"]);
    assert_eq!(rows(&back, "get c", &[]), rows(&primary, "get c", &[]));
    assert_eq!(rows(&back, "get a", &[]), rows(&primary, "get a", &[]));
    drop(back);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record's claim is how far its own file was durable: a replica rewrites
/// the one its primary's record came with, which was the primary's. Its
/// primary synced every write; it synced none, so a page of its file lost
/// to a power cut is a torn tail, cut -- with the primary's claims, the
/// last record said the file durable past the hole, and the open was
/// refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_replica_claims_its_own_file_durable_never_its_primarys() {
    let dir = std::env::temp_dir().join(format!("fennec-replica-claims-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (p_path, r_path) = (dir.join("primary.fennec"), dir.join("replica.fennec"));
    let mut primary = fennec_core::fs::open(&p_path).unwrap();
    exec(&mut primary, "create collection t (a text)", &[]);
    primary.sync().unwrap();
    for n in 0..200 {
        let a = Value::Text(format!("row {n:03} {}", "y".repeat(60)));
        exec(&mut primary, "put t {a: $1}", &[a]);
        primary.sync().unwrap();
    }
    drop(primary);
    let records = writes_of(&std::fs::read(&p_path).unwrap());
    let mut replica = fennec_core::fs::open(&r_path).unwrap();
    replica.follow(vec![(7, 0)]).unwrap();
    replica.apply(&records).unwrap();
    replica.write_out().unwrap();
    let good = std::fs::read(&r_path).unwrap();
    drop(replica);
    fennec_core::engine::check_records(&good).expect("the replica's file whole");
    let all = records_of(&good, 8);
    let page = (good.len() / 2 / 4096) * 4096;
    let k = all
        .iter()
        .position(|&(s, e, _)| s < page && page < e)
        .unwrap();
    let mut bad = good.clone();
    bad[page..page + 4096].fill(0);
    std::fs::write(&r_path, &bad).unwrap();
    let db = fennec_core::fs::open(&r_path).expect("a torn tail, cut");
    assert_eq!(db.cut_on_open().map(|c| c.at), Some(all[k].0 as u64));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A replica of a primary from before checksums -- its records sent as
/// they came, carrying none -- frames each as this version frames one, so
/// its file holds no record without a checksum after one with, and `fennec
/// verify` holds every one; a primary of this version's records, sent to
/// a follower that does not say it reads them (`plain_records`), are the
/// ones a version before wrote, and its image too (`plain_image`), which
/// this version opens and writes after.
#[cfg(feature = "std-fs")]
#[test]
fn records_and_images_go_plain_to_a_follower_from_before_and_come_back_framed() {
    let dir = std::env::temp_dir().join(format!("fennec-replica-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (p_path, r_path, i_path) = (
        dir.join("primary.fennec"),
        dir.join("replica.fennec"),
        dir.join("image.fennec"),
    );
    let mut primary = fennec_core::fs::open(&p_path).unwrap();
    exec(
        &mut primary,
        "create collection t (a text, n int @hash)",
        &[],
    );
    for n in 0..50 {
        exec(
            &mut primary,
            "put t {a: $1, n: $2}",
            &[Value::Text(format!("r{n}")), Value::Int(n)],
        );
    }
    primary.begin().unwrap();
    exec(&mut primary, "put t {a: 'in a block', n: 99}", &[]);
    exec(&mut primary, "set t {a: 'set'} where n = 3", &[]);
    primary.commit().unwrap();
    let image = primary.snapshot();
    let want = rows(&primary, "get t select a, n", &[]);
    drop(primary);

    let checked = writes_of(&std::fs::read(&p_path).unwrap());
    let plain = fennec_core::engine::plain_records(&checked).unwrap();
    assert!(plain.len() < checked.len());
    assert!(records_of(&plain, 0)
        .iter()
        .all(|&(s, _, _)| plain[s] & 0x80 == 0));
    // Each record downgraded counts its writes as it did checked: an
    // archiver from before counts a segment's by them.
    let writes = |bytes: &[u8]| -> Vec<u64> {
        records_of(bytes, 0)
            .iter()
            .map(|&(s, e, _)| writes_in(&bytes[s..e]).unwrap())
            .collect()
    };
    assert_eq!(writes(&plain), writes(&checked));
    assert!(
        writes(&plain).contains(&2),
        "the block's record holds two writes"
    );

    let mut replica = fennec_core::fs::open(&r_path).unwrap();
    replica.follow(vec![(7, 0)]).unwrap();
    replica.apply(&plain).unwrap();
    assert_eq!(rows(&replica, "get t select a, n", &[]), want);
    drop(replica);
    let file = std::fs::read(&r_path).unwrap();
    assert!(records_of(&file, 8)
        .iter()
        .all(|&(s, _, _)| file[s] & 0x80 != 0));
    fennec_core::engine::check_records(&file).expect("the replica's file whole");

    let old = fennec_core::engine::plain_image(&image).unwrap();
    std::fs::write(&i_path, &old).unwrap();
    let mut db = fennec_core::fs::open(&i_path).expect("an image from before");
    assert_eq!(rows(&db, "get t select a, n", &[]), want);
    exec(&mut db, "put t {a: 'after', n: 100}", &[]);
    drop(db);
    let file = std::fs::read(&i_path).unwrap();
    fennec_core::engine::check_records(&file).expect("old records, then checked ones");
    let db = fennec_core::fs::open(&i_path).expect("reopened");
    assert_eq!(rows(&db, "get t select a, n", &[]).len(), want.len() + 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
