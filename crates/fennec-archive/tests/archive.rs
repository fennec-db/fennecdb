//! Backups and restoring to a moment, against a primary serving in this
//! process: what a restore to a time, a change or the end holds, next to
//! what the primary held then.

use fennec_archive::archive::{self, Archive, Target};
use fennec_core::prelude::*;
use fennec_http::replication::{self, fresh_id, Replication, Upstream};
use fennec_http::{Config, Server};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const TOKEN: &str = "t";

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-archive-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub(crate) struct Primary {
    db: Arc<RwLock<Database>>,
    pub(crate) url: String,
}

pub(crate) fn primary(file: &Path, buffer: usize) -> Primary {
    let (mut db, feed) = replication::open(file.to_str().unwrap(), buffer).unwrap();
    db.fork(fresh_id()).unwrap();
    let db = Arc::new(RwLock::new(db));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        sync_on_write: true,
        ..Config::default()
    };
    let server = Server::new(Arc::clone(&db), cfg).with_replication(Replication::new(
        Some(TOKEN.into()),
        Some(feed),
        None,
    ));
    let listener = server.bind().unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Primary { db, url }
}

impl Primary {
    /// A write as a client makes one: executed, then fsynced -- which is
    /// what sends it to the archive.
    pub(crate) fn exec(&self, sql: &str) {
        let durable = {
            let mut g = self.db.write().unwrap();
            g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
            g.flush().unwrap()
        };
        if let Some(d) = durable {
            d().unwrap();
        }
    }

    pub(crate) fn seq(&self) -> u64 {
        self.db.read().unwrap().change_seq()
    }
}

fn rows(db: &Database, sql: &str) -> Vec<(u64, Vec<Value>)> {
    let r = db.query(&fennec_ql::parse_one(sql).unwrap(), &[]).unwrap();
    r.rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| (r.id, r.values.clone()))
        .collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// An archiver on its own thread, and the flag that stops it.
struct Archiver {
    stop: Arc<AtomicBool>,
    done: std::thread::JoinHandle<std::io::Result<()>>,
}

fn archiver(path: &Path, url: &str) -> Archiver {
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, path, url) = (Arc::clone(&stop), path.to_path_buf(), url.to_string());
    let done = std::thread::spawn(move || {
        let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
        Archive::new(&path)?.follow(&upstream, &flag, &|_| {})
    });
    Archiver { stop, done }
}

impl Archiver {
    fn finish(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.done.join().unwrap().unwrap();
    }
}

/// Waits until a restore to the end reaches `seq`.
fn archived(arch: &Path, seq: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let a = Archive::new(arch).unwrap();
    let probe = arch.join("probe.fennec");
    loop {
        if let Ok(r) = a.restore(&probe, Target::End) {
            if r.seq >= seq {
                return;
            }
        }
        assert!(Instant::now() < deadline, "the archive did not reach {seq}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for the image an archiver is sent as it first connects. A test
/// counting the images `consolidate` takes, or restoring to a change or a
/// moment among its writes, writes after it: an archiver that connected
/// late, under load, was sent an image holding the writes already made --
/// `consolidate` rightly found nothing after it to take, and a restore to
/// a change before it had no image to start from (in a three-core
/// container beside busy loops, 7 runs of 160). The directory too: an
/// archiver's thread makes it as it starts, which may be after the call.
fn first_image(arch: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !arch.is_dir() || files(arch, "image-") == 0 {
        assert!(Instant::now() < deadline, "the archiver was sent no image");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn restored(arch: &Path, out: &Path, to: Target) -> (Database, archive::Restored) {
    let r = Archive::new(arch).unwrap().restore(out, to).unwrap();
    (fennec_core::fs::open(out).unwrap(), r)
}

#[test]
fn a_restore_holds_what_the_primary_held_at_that_moment() {
    let d = dir("moment");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection notes (title text @text, n int @hash)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    for i in 0..20 {
        p.exec(&format!("put notes {{title: \"early {i}\", n: {i}}}"));
    }
    let early = p.seq();
    let early_rows = rows(&p.db.read().unwrap(), "get notes");
    std::thread::sleep(Duration::from_millis(30));
    let moment = now_ms();
    std::thread::sleep(Duration::from_millis(30));

    // The mistake to undo, and a compact that folds it into an image: the
    // archive holds the writes as they were made all the same.
    p.exec("del notes where n < 10");
    p.exec("put notes {title: \"late\", n: 99}");
    p.exec("compact");
    for i in 0..5 {
        p.exec(&format!(
            "put notes {{title: \"later {i}\", n: {}}}",
            100 + i
        ));
    }
    archived(&arch, p.seq());
    a.finish();

    // To the moment: the twenty notes, nothing after. A sync log a file of
    // that name left (`fennec_core::fs`) is another file's, and goes before
    // the restored one is renamed into the place -- where the system keeps
    // logs: Windows keeps and reads none (docs/design/windows.md, 3).
    let stale = fennec_core::fs::beside(&d.join("moment.fennec"), "sync");
    std::fs::write(&stale, b"FENECSYN another file's log").unwrap();
    let (db, r) = restored(&arch, &d.join("moment.fennec"), Target::Time(moment));
    assert_eq!(stale.exists(), cfg!(windows));
    assert_eq!(r.seq, early);
    assert!(r.time.unwrap() <= moment);
    assert_eq!(rows(&db, "get notes"), early_rows);
    assert_eq!(
        rows(&db, r#"get notes select id match title "early""#).len(),
        20
    );
    // Forked: this is a history of its own from here.
    let restored_history = db.history().clone();
    assert!(!restored_history.following);
    assert_ne!(
        restored_history.current(),
        p.db.read().unwrap().history().current()
    );
    // Of the primary's lineage, the top half of its first history's id: a
    // client orders positions by term within a lineage alone, and took a
    // restore's for another tenant's, at any term.
    let lineage = p.db.read().unwrap().history().lineage[0].0 >> 32;
    assert_eq!(restored_history.current() >> 32, lineage);

    // To a change: each document a statement writes is a change of its
    // own, but the statement's writes land together -- the primary never
    // held nineteen notes. Its first change is the moment before it, its
    // tenth all ten gone.
    let (db, r) = restored(&arch, &d.join("change.fennec"), Target::Change(early + 1));
    assert_eq!(r.seq, early);
    assert_eq!(rows(&db, "get notes").len(), 20);
    let (db, r) = restored(&arch, &d.join("change.fennec"), Target::Change(early + 10));
    assert_eq!(r.seq, early + 10);
    assert_eq!(rows(&db, "get notes").len(), 10);

    // To the end: what the primary holds now.
    let (db, _) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(
        rows(&db, "get notes"),
        rows(&p.db.read().unwrap(), "get notes")
    );
    assert_eq!(db.change_seq(), p.seq());

    // A restored file takes writes, as a database of its own.
    drop(db);
    let mut db = fennec_core::fs::open(d.join("end.fennec")).unwrap();
    db.execute(&fennec_ql::parse_one("put notes {title: \"after\"}").unwrap())
        .unwrap();
}

/// An archive restored to a moment after a compact, from an image taken
/// before it, reads the writes after the compact as the primary does, and
/// so does the image it takes of its own end; `verify` says it restores.
/// A compact appends no record, and keeps every place: while one took a
/// dropped field's places out, the image before it kept them and every
/// write after it was read a field early, in each restore and in each
/// image the archive took after.
#[test]
fn a_restore_across_a_compact_reads_the_writes_after_it_as_the_primary_did() {
    let d = dir("places");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection x (a int, b int, c int, d int)");
    p.exec("put x {a: 1, b: 2, c: 3, d: 4}");
    let arch = d.join("archive");
    let shared = Arc::new(Archive::new(&arch).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let follower = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), p.url.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    first_image(&arch);
    p.exec("alter collection x drop field b");
    p.exec("compact");
    p.exec("put x {a: 10, c: 30, d: 40}");
    let xs = "get x select a, c, d order id";
    let want = rows(&p.db.read().unwrap(), xs);
    assert_eq!(want[1].1, [Value::Int(10), Value::Int(30), Value::Int(40)]);
    archived(&arch, p.seq());
    // The image from before the compact alone, and the writes after it.
    assert_eq!(files(&arch, "image-"), 1);
    let (db, r) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(r.seq, p.seq());
    assert_eq!(rows(&db, xs), want);
    drop(db);
    let (db, _) = restored(&arch, &d.join("change.fennec"), Target::Change(p.seq()));
    assert_eq!(rows(&db, xs), want);
    drop(db);
    let v = shared.verify().unwrap();
    assert_eq!((v.images, v.last, v.torn), (1, p.seq(), 0));
    assert!(v.gaps.is_empty() && v.to.is_some(), "{v:?}");
    // An image of the archive's own end, and a restore from it.
    assert!(shared.consolidate().unwrap().is_some());
    p.exec("put x {a: 100, c: 300, d: 400}");
    archived(&arch, p.seq());
    stop.store(true, Ordering::SeqCst);
    follower.join().unwrap().unwrap();
    let (db, _) = restored(&arch, &d.join("again.fennec"), Target::End);
    assert_eq!(rows(&db, xs), rows(&p.db.read().unwrap(), xs));
    assert_eq!(db.collection("x").unwrap().schema.dropped, [1]);
    let v = shared.verify().unwrap();
    assert!(v.gaps.is_empty() && v.to.is_some(), "{v:?}");
}

#[test]
fn an_archiver_stopped_goes_on_and_one_behind_takes_an_image() {
    let d = dir("resume");
    // A buffer this small keeps only the last few writes.
    let p = primary(&d.join("p.fennec"), 512);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    for i in 0..10 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    let stopped_at = p.seq();
    let before = rows(&p.db.read().unwrap(), "get c");

    // Stopped, it misses more than the primary keeps: the next run takes an
    // image and goes on from there. A restore to the point it was stopped
    // at still starts from the first image.
    for i in 10..200 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    let a = archiver(&arch, &p.url);
    archived(&arch, p.seq());
    for i in 200..210 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    let images = std::fs::read_dir(&arch)
        .unwrap()
        .filter(|e| {
            let n = e.as_ref().unwrap().file_name();
            n.to_string_lossy().starts_with("image-")
        })
        .count();
    assert_eq!(images, 2);

    let (db, r) = restored(&arch, &d.join("then.fennec"), Target::Change(stopped_at));
    assert_eq!(r.seq, stopped_at);
    assert_eq!(rows(&db, "get c"), before);
    let (db, _) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));

    // Between the two images the archive holds no write: a restore there
    // says so rather than inventing one -- in its plan, before its file is
    // begun, which `fennec restore` asks before it takes the lock of a name
    // with nothing at it. Found as the writes were copied, it left
    // `gap.fennec.restoring`, and the CLI `gap.fennec.lock`, beside no
    // database.
    let a = Archive::new(&arch).unwrap();
    let err = a.plan(Target::Change(stopped_at + 5)).unwrap_err();
    assert!(err.to_string().contains("lacks change"), "{err}");
    let gap = d.join("gap.fennec");
    let err = a.restore(&gap, Target::Change(stopped_at + 5)).unwrap_err();
    assert!(err.to_string().contains("lacks change"), "{err}");
    let left: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("gap.fennec"))
        .collect();
    assert!(left.is_empty(), "left beside no database: {left:?}");
}

#[test]
fn a_backup_is_a_database_of_its_own() {
    let d = dir("backup");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int, e vector<3> @hnsw(cosine))");
    for i in 0..50 {
        p.exec(&format!("put c {{x: {i}, e: [{i}.0, 1.0, 0.0]}}"));
    }
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let file = d.join("backup.fennec");
    let seq = archive::backup(&upstream, &file, None).unwrap();
    assert_eq!(seq, p.seq());

    let mut db = fennec_core::fs::open(&file).unwrap();
    assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
    assert_eq!(db.change_seq(), seq);
    // Forked where it was taken, of the primary's lineage, and taking
    // writes.
    assert_eq!(db.history().lineage.last().unwrap().1, seq);
    assert_eq!(
        db.history().current() >> 32,
        p.db.read().unwrap().history().lineage[0].0 >> 32
    );
    db.execute(&fennec_ql::parse_one("put c {x: 1000}").unwrap())
        .unwrap();

    // Into an archive, it is a base image a restore starts from.
    let arch = d.join("archive");
    std::fs::create_dir_all(&arch).unwrap();
    archive::backup(&upstream, &arch, None).unwrap();
    let (db, r) = restored(&arch, &d.join("from-image.fennec"), Target::End);
    assert_eq!((r.seq, r.image), (seq, seq));
    assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
}

/// A block's writes are one record in the archive, as on the primary: a
/// restore to the end holds them all, and one to a change inside the block
/// stops before it -- the primary never stood there, the block landing
/// whole.
#[test]
fn a_block_is_archived_and_restored_whole() {
    let d = dir("block");
    let p = primary(&d.join("primary.fennec"), 1 << 20);
    p.exec("create collection a (n int)");
    p.exec("create collection b (n int)");
    p.exec("put a {n: 1}");
    let arch = d.join("arch");
    let a = archiver(&arch, &p.url);
    // The archive's image first: the block has to come after it.
    let before = p.seq();
    archived(&arch, before);
    let durable = {
        let mut g = p.db.write().unwrap();
        let s: Vec<Statement> = ["put a {n: 2}", "put b {n: 3}", "put a [{n: 4}, {n: 5}]"]
            .iter()
            .map(|q| fennec_ql::parse_one(q).unwrap())
            .collect();
        let block: Vec<(&Statement, &[Value])> = s.iter().map(|s| (s, &[][..])).collect();
        g.execute_block(&block).unwrap();
        g.flush().unwrap()
    };
    if let Some(d) = durable {
        d().unwrap();
    }
    p.exec("put b {n: 6}");
    let end = p.seq();
    assert_eq!(end, before + 5);
    archived(&arch, end);
    a.finish();

    let ns = |db: &Database, c: &str| -> Vec<Value> {
        rows(db, &format!("get {c} select n order n"))
            .into_iter()
            .map(|(_, v)| v[0].clone())
            .collect()
    };
    let (db, r) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(r.seq, end);
    assert_eq!(ns(&db, "a"), [1, 2, 4, 5].map(Value::Int));
    assert_eq!(ns(&db, "b"), [3, 6].map(Value::Int));
    // Inside the block: before it.
    let (db, r) = restored(&arch, &d.join("mid.fennec"), Target::Change(before + 2));
    assert_eq!(r.seq, before);
    assert_eq!(ns(&db, "a"), [Value::Int(1)]);
    assert!(ns(&db, "b").is_empty());
    // At its last write: the block whole.
    let (db, r) = restored(&arch, &d.join("whole.fennec"), Target::Change(before + 4));
    assert_eq!(r.seq, before + 4);
    assert_eq!(ns(&db, "a"), [1, 2, 4, 5].map(Value::Int));
    assert_eq!(ns(&db, "b"), [Value::Int(3)]);
}

/// A block holding schema changes is archived and restored whole as well:
/// a restore inside it stops before it, with the collection it dropped
/// still there and the one it made not yet.
#[test]
fn a_block_with_schema_changes_is_archived_and_restored_whole() {
    let d = dir("schema-block");
    let p = primary(&d.join("primary.fennec"), 1 << 20);
    p.exec("create collection a (n int)");
    p.exec("create collection b (n int)");
    p.exec("put b {n: 1}");
    let arch = d.join("arch");
    let a = archiver(&arch, &p.url);
    let before = p.seq();
    archived(&arch, before);
    let durable = {
        let mut g = p.db.write().unwrap();
        let s: Vec<Statement> = [
            "create collection c (n int @hash)",
            "put c [{n: 2}, {n: 3}]",
            "drop collection b",
            "create index on a (n) @sorted",
            "put a {n: 4}",
        ]
        .iter()
        .map(|q| fennec_ql::parse_one(q).unwrap())
        .collect();
        let block: Vec<(&Statement, &[Value])> = s.iter().map(|s| (s, &[][..])).collect();
        g.execute_block(&block).unwrap();
        g.flush().unwrap()
    };
    if let Some(d) = durable {
        d().unwrap();
    }
    let end = p.seq();
    assert_eq!(end, before + 6);
    archived(&arch, end);
    a.finish();

    let (db, r) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(r.seq, end);
    assert_eq!(db.collection_names(), ["a", "c"]);
    assert_eq!(rows(&db, "get c select n where n = 3").len(), 1);
    assert_eq!(rows(&db, "get a select n where n > 3").len(), 1);
    // Inside the block: before it, the dropped collection still there.
    let (db, r) = restored(&arch, &d.join("mid.fennec"), Target::Change(before + 3));
    assert_eq!(r.seq, before);
    assert_eq!(db.collection_names(), ["a", "b"]);
    assert_eq!(rows(&db, "get b").len(), 1);
}

/// Every file of the archive whose name starts with `prefix`.
fn files(arch: &Path, prefix: &str) -> usize {
    std::fs::read_dir(arch)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.starts_with(prefix) && !name.ends_with(".tmp")
        })
        .count()
}

/// An archive takes images of its own end, without asking the primary,
/// and a new segment begins after each: then what no restore within the
/// window needs -- the images before its start, the segments before the
/// oldest image kept -- goes, and a restore to any moment in the window, or
/// to the end, holds what the primary held.
#[test]
fn an_archive_takes_its_own_images_and_lets_go_of_what_no_restore_needs() {
    let d = dir("images");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection notes (title text, n int @hash, e vector<4> @hnsw(cosine))");
    let arch = d.join("archive");
    let shared = Arc::new(Archive::new(&arch).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let follower = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), p.url.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    let batch = |from: i64| {
        for i in from..from + 10 {
            p.exec(&format!(
                "put notes {{title: \"note {i}\", n: {i}, e: [{i}, 1, 0, 1]}}"
            ));
        }
    };
    first_image(&arch);
    batch(0);
    let seq_a = p.seq();
    archived(&arch, seq_a);
    assert_eq!(shared.consolidate().unwrap(), Some(seq_a));
    assert_eq!(shared.consolidate().unwrap(), None, "nothing after it");

    batch(10);
    let seq_b = p.seq();
    let rows_b = rows(&p.db.read().unwrap(), "get notes");
    archived(&arch, seq_b);
    std::thread::sleep(Duration::from_millis(30));
    let moment_b = now_ms();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(shared.consolidate().unwrap(), Some(seq_b));

    batch(20);
    p.exec("del notes where n = 3");
    archived(&arch, p.seq());
    stop.store(true, Ordering::SeqCst);
    follower.join().unwrap().unwrap();

    // The primary's first image and the two taken here; a segment for the
    // writes before each image taken here, and the one going on.
    assert_eq!(files(&arch, "image-"), 3);
    assert_eq!(files(&arch, "writes-"), 3);

    // Kept within the window since moment B: the image of change B, which
    // a restore to B starts from, and what came after it.
    let now = now_ms();
    let (images, segments) = shared.prune(now - moment_b, now).unwrap();
    assert_eq!((images, segments), (2, 2));
    assert_eq!(files(&arch, "image-"), 1);
    assert_eq!(files(&arch, "writes-"), 1);

    let (db, r) = restored(&arch, &d.join("b.fennec"), Target::Time(moment_b));
    assert_eq!(r.seq, seq_b);
    assert_eq!(rows(&db, "get notes"), rows_b);
    let (db, _) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(
        rows(&db, "get notes"),
        rows(&p.db.read().unwrap(), "get notes")
    );
    assert_eq!(
        rows(&db, "get notes select n near e [5, 1, 0, 1] limit 3"),
        rows(
            &p.db.read().unwrap(),
            "get notes select n near e [5, 1, 0, 1] limit 3"
        )
    );
    // Before the window, nothing to start from.
    let err = shared
        .restore(&d.join("a.fennec"), Target::Change(seq_a))
        .unwrap_err();
    assert!(err.to_string().contains("no image"), "{err}");
    // A second prune finds nothing more to let go of.
    assert_eq!(shared.prune(now - moment_b, now).unwrap(), (0, 0));
}

/// A consolidating round assembles its image in a file of its own,
/// `consolidating-<end>.fennec`, and removes what rounds before left -- as
/// it begins, and as an archiver opens the archive to write -- the name
/// every round shared before, `consolidating.fennec`, among them. Where one
/// stays -- on Windows a copier holding it, sharing no deletion (32) --
/// the round takes another name, and its image all the same, and the file
/// goes at the round after it was let go of.
#[test]
fn a_round_consolidates_in_a_file_of_its_own_and_sweeps_what_others_left() {
    let d = dir("scratch");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection notes (n int)");
    let arch = d.join("archive");
    std::fs::create_dir_all(&arch).unwrap();
    let plant = |name: &str| std::fs::write(arch.join(name), b"a round's leftovers").unwrap();
    // Left by a crash before the archiver started: gone as it opens the
    // archive, before the image its hello brings.
    plant("consolidating.fennec");
    plant("consolidating-7.fennec");
    let shared = Arc::new(Archive::new(&arch).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let follower = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), p.url.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    first_image(&arch);
    assert_eq!(files(&arch, "consolidating"), 0, "swept as it was opened");

    p.exec("put notes {n: 1}");
    let end = p.seq();
    archived(&arch, end);
    plant("consolidating.fennec");
    plant(&format!("consolidating-{end}.fennec"));
    // Held as a copier holds it on Windows: the round's own name taken.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        std::fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(arch.join(format!("consolidating-{end}.fennec")))
            .unwrap()
    };
    assert_eq!(shared.consolidate().unwrap(), Some(end));
    #[cfg(windows)]
    {
        assert_eq!(
            named(&arch, "consolidating"),
            [arch.join(format!("consolidating-{end}.fennec"))],
            "the held file stays, the round's own gone"
        );
        drop(held);
        p.exec("put notes {n: 2}");
        archived(&arch, p.seq());
        assert_eq!(shared.consolidate().unwrap(), Some(p.seq()));
    }
    assert_eq!(files(&arch, "consolidating"), 0, "swept as the round began");
    stop.store(true, Ordering::SeqCst);
    follower.join().unwrap().unwrap();
    let (db, _) = restored(&arch, &d.join("end.fennec"), Target::End);
    assert_eq!(
        rows(&db, "get notes"),
        rows(&p.db.read().unwrap(), "get notes")
    );
}

/// A copy of an archive's directory, to damage.
fn copy_of(arch: &Path, to: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(arch).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
    to.to_path_buf()
}

/// The archive's files named `prefix`..., in order.
fn named(arch: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(arch)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .collect();
    out.sort();
    out
}

/// `verify` reads an archive as a restore would and says what it holds --
/// and what no restore could be made from: a record cut short before the
/// last segment's end, an image that does not open, a change missing.
#[test]
fn verify_says_what_an_archive_can_restore() {
    let d = dir("verify");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection notes (n int @hash)");
    let arch = d.join("archive");
    let shared = Arc::new(Archive::new(&arch).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let follower = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), p.url.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    first_image(&arch);
    for round in 0..3 {
        for i in 0..5 {
            p.exec(&format!("put notes {{n: {}}}", round * 10 + i));
        }
        archived(&arch, p.seq());
        if round < 2 {
            assert!(shared.consolidate().unwrap().is_some());
        }
    }
    stop.store(true, Ordering::SeqCst);
    follower.join().unwrap().unwrap();

    let v = shared.verify().unwrap();
    assert_eq!((v.images, v.segments, v.last, v.torn), (3, 3, p.seq(), 0));
    assert!(v.gaps.is_empty() && v.to.is_some());

    // The last segment cut in a record's middle, as an archiver stopped
    // mid-write leaves it: the rest restores, and it says how much.
    let torn = copy_of(&arch, &d.join("torn"));
    let last = named(&torn, "writes-").pop().unwrap();
    let len = std::fs::metadata(&last).unwrap().len();
    let f = std::fs::OpenOptions::new().write(true).open(&last).unwrap();
    f.set_len(len - 3).unwrap();
    let v = Archive::new(&torn).unwrap().verify().unwrap();
    assert!(v.torn > 0 && v.last < p.seq(), "{v:?}");

    // Zeros after its last record, an append whose length reached the disk
    // before its bytes: a torn tail, every write before it there. Read as
    // records, each 11 zeros were a write.
    let zeros = copy_of(&arch, &d.join("zeros"));
    let last = named(&zeros, "writes-").pop().unwrap();
    let mut bytes = std::fs::read(&last).unwrap();
    bytes.resize(bytes.len() + 4096, 0);
    std::fs::write(&last, bytes).unwrap();
    let v = Archive::new(&zeros).unwrap().verify().unwrap();
    assert_eq!((v.last, v.torn), (p.seq(), 4096), "{v:?}");
    // Zeros with a byte after them, in a segment of records carrying
    // checksums: a torn tail where nothing whole follows them, judged once
    // (a MiB of them was read again at each 11), and damage refused where a
    // whole record does that says the segment was synced past them -- found
    // at whatever byte it starts.
    let mut bytes = std::fs::read(&last).unwrap();
    let at = bytes.len() - 4096 + 8;
    bytes.resize(bytes.len() + (1 << 20), 0);
    bytes.push(1);
    std::fs::write(&last, &bytes).unwrap();
    let v = Archive::new(&zeros).unwrap().verify().unwrap();
    assert_eq!((v.last, v.torn), (p.seq(), 4096 + (1 << 20) + 1), "{v:?}");
    let first = {
        let rec = &bytes[16..];
        let mut q = 1;
        fennec_core::codec::get_uvarint(rec, &mut q).unwrap();
        let body = fennec_core::codec::get_uvarint(rec, &mut q).unwrap() as usize;
        rec[..q + body].to_vec()
    };
    let whole = bytes.len() + 8;
    // Appended with nothing synced: it says nothing of the zeros, a power
    // cut's hole, cut.
    let mut unsynced = bytes.clone();
    unsynced.extend_from_slice(&bytes[8..16]);
    fennec_core::engine::claimed_into(&mut unsynced, &first, whole as u64, 0, &mut false).unwrap();
    std::fs::write(&last, &unsynced).unwrap();
    let v = Archive::new(&zeros).unwrap().verify().unwrap();
    assert_eq!(
        (v.last, v.torn),
        (p.seq(), unsynced.len() - (at - 8)),
        "{v:?}"
    );
    // Appended once the segment was synced to it: refused.
    bytes.extend_from_within(8..16);
    fennec_core::engine::claimed_into(&mut bytes, &first, whole as u64, whole as u64, &mut false)
        .unwrap();
    std::fs::write(&last, &bytes).unwrap();
    let e = Archive::new(&zeros).unwrap().verify().unwrap_err();
    let says = format!(
        "the record at {at} is damaged, and the whole record at {whole} says the segment was \
         synced past it"
    );
    assert!(e.to_string().contains(&says), "{e}");

    // Each record carries a checksum and a claim of how far the archiver
    // had synced the segment. The last one failing its checksum -- its
    // length on the disk, part of its bytes not -- is a torn tail, cut as one
    // cut short is; one failing before a whole record that says the segment
    // was synced past it is damage, refused by where it starts, and so are
    // zeros across a head before one: the whole record is found at whatever
    // byte it starts. Before a whole record that says nothing of it -- the
    // archiver had not synced it -- the same damage is a power cut's hole,
    // cut. The claims are made here as an archiver that synced before each
    // write, or never, would have made them: the archiver's own syncs, every
    // `SYNC_EVERY`, fall where the clock puts them.
    let sums = copy_of(&arch, &d.join("sums"));
    let last = named(&sums, "writes-").pop().unwrap();
    let taken = std::fs::read(&last).unwrap();
    let claimed = |synced: bool| {
        let mut out = taken[..8].to_vec();
        let mut starts = Vec::new();
        let mut pos = 8;
        while pos < taken.len() {
            let rec = &taken[pos + 8..];
            let mut p = 1;
            fennec_core::codec::get_uvarint(rec, &mut p).unwrap();
            let body = fennec_core::codec::get_uvarint(rec, &mut p).unwrap() as usize;
            let len = p + body;
            let says = fennec_core::engine::checked_claim(&rec[..len], 0);
            assert!(matches!(says, Some((true, _))), "{says:?}");
            out.extend_from_slice(&taken[pos..pos + 8]);
            let at = out.len();
            starts.push(at);
            let durable = if synced { at as u64 } else { 0 };
            fennec_core::engine::claimed_into(
                &mut out,
                &rec[..len],
                at as u64,
                durable,
                &mut false,
            )
            .unwrap();
            pos += 8 + len;
        }
        (out, starts)
    };
    let (good, starts) = claimed(true);
    assert!(starts.len() >= 3, "{starts:?}");
    let mut bytes = good.clone();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&last, &bytes).unwrap();
    let v = Archive::new(&sums).unwrap().verify().unwrap();
    let torn = good.len() - (starts[starts.len() - 1] - 8);
    assert_eq!((v.last, v.torn), (p.seq() - 1, torn), "{v:?}");
    let mut bytes = good.clone();
    bytes[starts[0] + 3] ^= 0x40;
    std::fs::write(&last, &bytes).unwrap();
    let e = Archive::new(&sums).unwrap().verify().unwrap_err();
    let says = format!(
        "the record at {} is damaged, and the whole record at {} says the segment was synced \
         past it",
        starts[0], starts[1]
    );
    assert!(e.to_string().contains(&says), "{e}");
    let mut bytes = good.clone();
    bytes[starts[1] - 8..starts[1] + 3].fill(0);
    std::fs::write(&last, &bytes).unwrap();
    let e = Archive::new(&sums).unwrap().verify().unwrap_err();
    let says = format!(
        "the record at {} is damaged, and the whole record at {} says the segment was synced \
         past it",
        starts[1], starts[2]
    );
    assert!(e.to_string().contains(&says), "{e}");
    let (unsynced, starts) = claimed(false);
    let mut bytes = unsynced.clone();
    bytes[starts[1] - 8..starts[1] + 3].fill(0);
    std::fs::write(&last, &bytes).unwrap();
    let v = Archive::new(&sums).unwrap().verify().unwrap();
    assert_eq!(v.torn, bytes.len() - (starts[1] - 8), "{v:?}");
    // An image's records too, which no open reads to the byte: one flipped
    // inside its documents opens, and verify names it.
    std::fs::write(&last, &good).unwrap();
    let image = named(&sums, "image-").pop().unwrap();
    let whole = std::fs::read(&image).unwrap();
    let mut bytes = whole.clone();
    let at = whole.len() - 6;
    bytes[at] ^= 0x01;
    std::fs::write(&image, &bytes).unwrap();
    let e = Archive::new(&sums).unwrap().verify().unwrap_err();
    assert!(e.to_string().contains("fails its checksum"), "{e}");
    std::fs::write(&image, &whole).unwrap();
    Archive::new(&sums).unwrap().verify().unwrap();

    // Cut short before the last segment's end: no restore passes it.
    let cut = copy_of(&arch, &d.join("cut"));
    let first = named(&cut, "writes-").remove(0);
    let len = std::fs::metadata(&first).unwrap().len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&first)
        .unwrap()
        .set_len(len - 3)
        .unwrap();
    let e = Archive::new(&cut).unwrap().verify().unwrap_err();
    assert!(e.to_string().contains("cut short"), "{e}");

    // A segment gone between two images: the end restores from the later
    // one, and the changes no restore can reach are named.
    let gone = copy_of(&arch, &d.join("gone"));
    std::fs::remove_file(named(&gone, "writes-").remove(1)).unwrap();
    let v = Archive::new(&gone).unwrap().verify().unwrap();
    assert_eq!(v.gaps.len(), 1, "{v:?}");
    assert_eq!(v.last, p.seq());

    // An image that does not open.
    let bad = copy_of(&arch, &d.join("bad"));
    let image = named(&bad, "image-").remove(1);
    let mut bytes = std::fs::read(&image).unwrap();
    let mid = bytes.len() / 2;
    bytes.truncate(mid);
    std::fs::write(&image, bytes).unwrap();
    let e = Archive::new(&bad).unwrap().verify().unwrap_err();
    assert!(e.to_string().contains("image-"), "{e}");
}

/// Verifies of two archives at once in one process, as tests run side by
/// side: each restores its own end. Their probes were named by the
/// millisecond, and two in the same one restored into one file -- a
/// verify of an archive at change 15 opened the other's, at 151.
#[test]
fn verifies_at_once_each_restore_their_own_archive() {
    let d = dir("verifies");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection notes (n int @hash)");
    let arch = d.join("archive");
    Archive::new(&arch).unwrap();
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    for i in 0..5 {
        p.exec(&format!("put notes {{n: {i}}}"));
    }
    archived(&arch, p.seq());
    let early = (copy_of(&arch, &d.join("early")), p.seq());
    for i in 5..50 {
        p.exec(&format!("put notes {{n: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    let late = (arch, p.seq());
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let (path, last) = if t % 2 == 0 { &early } else { &late };
            let (path, last) = (path.clone(), *last);
            std::thread::spawn(move || {
                let a = Archive::new(&path).unwrap();
                for _ in 0..25 {
                    assert_eq!(a.verify().unwrap().last, last);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

/// What a sync tool -- `rclone sync`, `aws s3 sync` -- does to an archive
/// being written: copies its files one after another, each as it stands
/// then. A copy taken so is restorable to a moment or says it is not, and
/// a copy taken again once the archive stood still is whole.
#[test]
fn a_copy_taken_while_the_archive_writes_restores_or_says_why_not() {
    let d = dir("sync");
    let p = Arc::new(primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER));
    p.exec("create collection notes (n int @hash, title text)");
    let arch = d.join("archive");
    let shared = Arc::new(Archive::new(&arch).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let follower = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), p.url.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    // Writes all along, and images taken here meanwhile, so segments end
    // and begin while the copies are made.
    let writing = Arc::new(AtomicBool::new(true));
    let writer = {
        let (p, go, a) = (Arc::clone(&p), Arc::clone(&writing), Arc::clone(&shared));
        std::thread::spawn(move || {
            let mut i = 0;
            while go.load(Ordering::SeqCst) {
                p.exec(&format!("put notes {{n: {i}, title: \"note {i}\"}}"));
                if i % 150 == 149 {
                    // Taken whatever the copies hold, on Windows too, where
                    // a copier that shares no writer -- `fs::copy` is
                    // `CopyFileExW` -- held the one file every round
                    // assembled in, and the round after it could not write
                    // over it (32): each round's file is its own, read back
                    // through the handle that wrote it.
                    a.consolidate().unwrap();
                }
                i += 1;
            }
            i
        })
    };
    let (mut whole, mut refused) = (0, 0);
    for k in 0..12 {
        std::thread::sleep(Duration::from_millis(40));
        let copy = copy_of_as_it_goes(&arch, &d.join(format!("copy{k}")));
        match Archive::new(&copy).unwrap().verify() {
            Ok(v) => {
                whole += 1;
                // What it restores is the primary as it stood at a change:
                // every note up to one, none after.
                let (db, r) = restored(&copy, &d.join(format!("copy{k}.fennec")), Target::End);
                assert_eq!(r.seq, v.last);
                let ns: Vec<i64> = rows(&db, "get notes select n")
                    .into_iter()
                    .map(|(_, v)| match v[0] {
                        Value::Int(n) => n,
                        ref other => panic!("{other:?}"),
                    })
                    .collect();
                assert!(
                    ns.iter().enumerate().all(|(i, &n)| n == i as i64),
                    "copy {k}: a prefix"
                );
            }
            Err(e) => {
                refused += 1;
                let e = e.to_string();
                assert!(
                    e.contains("cut short")
                        || e.contains("missing")
                        || e.contains("lacks")
                        || e.contains("image"),
                    "copy {k}: {e}"
                );
            }
        }
    }
    writing.store(false, Ordering::SeqCst);
    let n = writer.join().unwrap();
    archived(&arch, p.seq());
    stop.store(true, Ordering::SeqCst);
    follower.join().unwrap().unwrap();
    // Synced again once it stood still: whole, and all of it.
    let last = copy_of_as_it_goes(&arch, &d.join("last"));
    let v = Archive::new(&last).unwrap().verify().unwrap();
    assert_eq!(v.last, p.seq());
    let (db, _) = restored(&last, &d.join("last.fennec"), Target::End);
    assert_eq!(rows(&db, "get notes").len(), n as usize);
    assert!(
        whole + refused == 12 && whole > 0,
        "{whole} whole, {refused} refused"
    );
}

/// Copies an archive's files one at a time, in the order a directory
/// listing gives them, each as it stands when its turn comes -- the file
/// being written may be cut in a record's middle, and a segment just made
/// in its magic.
fn copy_of_as_it_goes(arch: &Path, to: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(arch).unwrap() {
        let e = e.unwrap();
        let name = e.file_name();
        if name.to_string_lossy().ends_with(".tmp") {
            continue;
        }
        // A file renamed away between the listing and its copy is skipped,
        // as a sync tool skips it until its next run.
        let _ = std::fs::copy(e.path(), to.join(name));
    }
    to.to_path_buf()
}

/// Waits until a restore of `a` to its end reaches `seq`.
fn reached(a: &Archive, probe: &Path, seq: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while a.restore(probe, Target::End).map_or(0, |r| r.seq) < seq {
        assert!(Instant::now() < deadline, "the archive did not reach {seq}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A segment caught as it was made -- created, its magic not yet whole,
/// as a copy taken then or an archiver stopped then finds it -- holds no
/// write: the archive verifies and restores to the segment before it. An
/// archiver stopped there, or after the magic and before the first write,
/// goes on in the segment before, sent the writes after it or an image.
/// Plain and sealed, where the magic is a frame of its own after the seal's
/// head -- its magic and the file's id.
/// `a_copy_taken_while_the_archive_writes_restores_or_says_why_not` met
/// one as "not an archive segment".
#[test]
fn a_segment_cut_as_it_was_made_holds_no_write() {
    use fennec_archive::seal::{self, Key};
    let d = dir("made");
    // A buffer this small keeps only the last few writes: an archiver
    // stopped through many is sent an image.
    let p = primary(&d.join("p.fennec"), 512);
    p.exec("create collection c (x int)");
    let probe = d.join("probe.fennec");
    let mut n = 0;
    for key in [None, Some(Key::from_hex(&"ab".repeat(32)).unwrap())] {
        let sealed = key.is_some();
        let arch = d.join(format!("archive-{sealed}"));
        let a = Archive::with_key(&arch, key.clone()).unwrap();
        let follow = || {
            let stop = Arc::new(AtomicBool::new(false));
            let (flag, path, url, key) =
                (Arc::clone(&stop), arch.clone(), p.url.clone(), key.clone());
            let done = std::thread::spawn(move || {
                let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
                Archive::with_key(&path, key)?.follow(&upstream, &flag, &|_| {})
            });
            Archiver { stop, done }
        };
        let mut put = |count: usize| {
            for _ in 0..count {
                p.exec(&format!("put c {{x: {n}}}"));
                n += 1;
            }
        };
        let archiver = follow();
        first_image(&arch);
        // Each archived before the next: never behind the small buffer, the
        // archiver is sent no image, and the writes are in a segment.
        for _ in 0..10 {
            put(1);
            reached(&a, &probe, p.seq());
        }
        archiver.finish();

        // The next segment as it was being made, cut at each length short
        // of its magic: plain, a start of it; sealed, a start of the seal's
        // magic, of the file's id, of what it is or of the frame after
        // them -- the head `take` makes for a segment of change `first`.
        let segment = std::fs::read(named(&arch, "writes-").remove(0)).unwrap();
        let head_of = |first: u64| -> Vec<u8> {
            let Some(k) = &key else {
                return segment.clone();
            };
            let mut b = seal::bound_in(&segment).unwrap();
            b.change = first;
            let mut head = Vec::new();
            let mut frames = seal::begin(k, &b, &mut head).unwrap();
            frames.seal(false, b"FENECLG\x01", &mut head).unwrap();
            head
        };
        // A whole segment of change `first` holding the first one's writes:
        // sealed, bound to that change as `take` binds one, so a reader
        // refuses it for nothing but where it stands.
        let segment_at = |first: u64| -> Vec<u8> {
            let Some(k) = &key else {
                return segment.clone();
            };
            let plain = seal::open_appended(k, &segment).unwrap().plain;
            let mut b = seal::bound_in(&segment).unwrap();
            b.change = first;
            let mut out = Vec::new();
            let mut frames = seal::begin(k, &b, &mut out).unwrap();
            frames.seal(false, &plain[..8], &mut out).unwrap();
            frames.seal(false, &plain[8..], &mut out).unwrap();
            out
        };
        let cuts: &[usize] = match sealed {
            false => &[0, 3],
            true => &[
                0,
                5,
                seal::MAGIC.len() + 6,
                seal::START - 3,
                seal::START + 10,
            ],
        };
        let next = |dir: &Path| dir.join(format!("writes-{:020}.log", p.seq() + 1));
        for &cut in cuts {
            let copy = copy_of(&arch, &d.join(format!("copy-{sealed}-{cut}")));
            std::fs::write(next(&copy), &head_of(p.seq() + 1)[..cut]).unwrap();
            let c = Archive::with_key(&copy, key.clone()).unwrap();
            let v = c
                .verify()
                .unwrap_or_else(|e| panic!("cut at {cut}, sealed {sealed}: {e}"));
            assert_eq!(v.last, p.seq(), "cut at {cut}, sealed {sealed}");
            assert!(v.torn <= cut, "{v:?}");
            let out = d.join(format!("copy-{sealed}-{cut}.fennec"));
            assert_eq!(c.restore(&out, Target::End).unwrap().seq, p.seq());
            // The end is in the segment before: an image of it is taken,
            // where reading the last segment alone took none.
            assert_eq!(c.consolidate().unwrap(), Some(p.seq()), "cut at {cut}");
            // Only the last may hold no write: with a segment after it, one
            // is refused by name.
            let after = copy.join(format!("writes-{:020}.log", p.seq() + 2));
            std::fs::write(&after, segment_at(p.seq() + 2)).unwrap();
            let e = c.verify().unwrap_err().to_string();
            let name = format!("writes-{:020}.log", p.seq() + 1);
            assert!(
                e.contains(&name) && e.contains("holds no write"),
                "cut at {cut}, sealed {sealed}: {e}"
            );
            // The one after is a segment of its own name: without the one
            // cut, all `verify` refuses is the change between them.
            std::fs::remove_file(next(&copy)).unwrap();
            let e = c.verify().unwrap_err().to_string();
            let between = format!("changes {0} to {0} are missing", p.seq() + 1);
            assert!(e.contains(&between), "cut at {cut}, sealed {sealed}: {e}");
        }

        // An archiver stopped as it made one goes on in the segment before:
        // with the one made left, it went on from its last image, and an
        // image sent put a segment after one cut short.
        let short = *cuts.last().unwrap();
        // Sealed, the magic is the seal's head and a frame: a 16-byte head
        // and tag around the log's 8.
        let whole = if sealed { seal::START + 40 } else { 8 };
        for (writes, image, cut) in [(2, false, short), (2, false, whole), (200, true, short)] {
            let (images, segments) = (files(&arch, "image-"), files(&arch, "writes-"));
            std::fs::write(next(&arch), &head_of(p.seq() + 1)[..cut]).unwrap();
            put(writes);
            let archiver = follow();
            if image {
                // Written once the image is taken, writes go in a segment
                // after it.
                let deadline = Instant::now() + Duration::from_secs(20);
                while files(&arch, "image-") == images {
                    assert!(Instant::now() < deadline, "the archiver was sent no image");
                    std::thread::sleep(Duration::from_millis(5));
                }
                put(2);
            }
            reached(&a, &probe, p.seq());
            archiver.finish();
            // Its writes in the segment before, or in one after the image.
            assert_eq!(
                (files(&arch, "image-"), files(&arch, "writes-")),
                (images + image as usize, segments + image as usize),
                "went on from {cut}, sealed {sealed}"
            );
            let v = a
                .verify()
                .unwrap_or_else(|e| panic!("went on from {cut}, sealed {sealed}: {e}"));
            assert_eq!((v.last, v.torn), (p.seq(), 0));
        }
        let out = d.join(format!("end-{sealed}.fennec"));
        a.restore(&out, Target::End).unwrap();
        let db = fennec_core::fs::open(&out).unwrap();
        assert_eq!(rows(&db, "get c").len(), n);
    }
}

/// An archive sealed with a key: every file in it encrypted, a restore and a
/// verify through the key as through a plain archive, and a file changed,
/// the wrong key or no key refused rather than read. An archiver stopped
/// mid-frame goes on from the last whole one.
#[test]
fn a_sealed_archive_restores_with_its_key_and_nothing_else() {
    use fennec_archive::seal::{self, Key};
    let d = dir("sealed");
    let key = Key::from_hex(&"ab".repeat(32)).unwrap();
    let wrong = Key::from_hex(&"cd".repeat(32)).unwrap();
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int, t text)");
    let arch = d.join("archive");
    let follow = |stop: Arc<AtomicBool>| {
        let (path, url, key) = (arch.clone(), p.url.clone(), key.clone());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            Archive::with_key(&path, Some(key))?.follow(&upstream, &stop, &|_| {})
        })
    };
    let sealed = Archive::with_key(&arch, Some(key.clone())).unwrap();
    let wait = |seq: u64| {
        let deadline = Instant::now() + Duration::from_secs(20);
        let probe = d.join("probe.fennec");
        while sealed
            .restore(&probe, Target::End)
            .map(|r| r.seq)
            .unwrap_or(0)
            < seq
        {
            assert!(Instant::now() < deadline, "the archive did not reach {seq}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let t = follow(Arc::clone(&stop));
    for i in 0..30 {
        p.exec(&format!("put c {{x: {i}, t: \"secret {i}\"}}"));
    }
    wait(p.seq());
    stop.store(true, Ordering::SeqCst);
    t.join().unwrap().unwrap();

    // Nothing of the rows in the clear, in any file.
    for e in std::fs::read_dir(&arch).unwrap() {
        let bytes = std::fs::read(e.unwrap().path()).unwrap();
        assert!(!bytes.windows(6).any(|w| w == b"secret"));
    }
    // A frame cut short at the end of the segment, as a crash leaves one:
    // passed over, and the archiver goes on after the last whole frame.
    let segment = std::fs::read_dir(&arch)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "log"))
        .unwrap();
    let whole = std::fs::read(&segment).unwrap();
    std::fs::write(&segment, [&whole[..], &whole[whole.len() - 50..]].concat()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let t = follow(Arc::clone(&stop));
    for i in 30..40 {
        p.exec(&format!("put c {{x: {i}, t: \"secret {i}\"}}"));
    }
    wait(p.seq());
    stop.store(true, Ordering::SeqCst);
    t.join().unwrap().unwrap();

    let out = d.join("restored.fennec");
    let r = sealed.restore(&out, Target::End).unwrap();
    assert_eq!(r.seq, p.seq());
    let db = fennec_core::fs::open(&out).unwrap();
    assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
    assert_eq!(sealed.verify().unwrap().last, p.seq());
    assert!(sealed.consolidate().unwrap().is_none() || sealed.verify().is_ok());

    // The wrong key, no key, a byte changed: refused, not read.
    assert!(Archive::with_key(&arch, Some(wrong))
        .unwrap()
        .verify()
        .is_err());
    assert!(Archive::new(&arch).unwrap().verify().is_err());
    // The byte is one a frame's tag covers: the first sealed byte of the
    // first write's frame, which begins past the seal's head and the frame
    // around the log's magic (a 16-byte head and tag around its 8).
    let whole = std::fs::read(&segment).unwrap();
    let frame = seal::START + 40;
    let mut bytes = whole.clone();
    bytes[frame + 16] ^= 1;
    std::fs::write(&segment, &bytes).unwrap();
    assert!(sealed.verify().is_err());
    // A frame's length is under no tag. Made to run past the segment's
    // end it is a frame cut short there, which nothing tells from the one
    // a crash leaves, and the archive verifies with the bytes from that
    // frame on as its torn tail (`seal`'s tests walk every bit). This test
    // changed the segment's middle byte once, wherever it fell, and looked
    // for a refusal: the archiver seals a frame a flush, so where the
    // frames begin is each run's own, and the run whose middle byte was
    // the third or fourth of a length verified.
    let mut bytes = whole.clone();
    bytes[frame + 3] ^= 1;
    std::fs::write(&segment, &bytes).unwrap();
    assert_eq!(sealed.verify().unwrap().torn, whole.len() - frame);

    // A backup file sealed with the key opens into the database it holds.
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let file = d.join("backup.sealed");
    let seq = archive::backup(&upstream, &file, Some(&key)).unwrap();
    assert!(fennec_core::fs::open_read_only(&file).is_err());
    let opened = d.join("unsealed.fennec");
    assert_eq!(archive::unseal(&file, &key, &opened).unwrap(), seq);
    let db = fennec_core::fs::open(&opened).unwrap();
    assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
}

/// An archive and a backup as 0.2.0 sealed them -- version 1, their frames
/// bound to their places alone (`tests/sealed-v1/`) -- and as main sealed
/// them before 1.0's review -- version 2, bound to their file's id
/// (`tests/sealed-v2/`) -- each written by that code, key `ab` 32 times,
/// open as they did: verified, restored and unsealed, the wrong key
/// refused. Files the archive takes after them are version 3 beside them;
/// a segment an older archiver began is gone on in by none, its tail cut
/// short cut off, and the next write begins a segment of version 3, after
/// an image of version 3 of the line's end.
#[test]
fn older_sealed_archives_still_open() {
    use fennec_archive::seal::{self, Frames, Key};
    let key = Key::from_hex(&"ab".repeat(32)).unwrap();
    let wrong = Key::from_hex(&"cd".repeat(32)).unwrap();
    let want: Vec<Vec<Value>> = (0..6)
        .map(|i| vec![Value::Int(i), Value::Text(format!("secret {i}"))])
        .collect();
    let values = |db: &Database| -> Vec<Vec<Value>> {
        let rows = rows(db, "get c select x, t order x");
        rows.into_iter().map(|r| r.1).collect()
    };
    for (version, magic) in [(1, seal::MAGIC_V1), (2, seal::MAGIC_V2)] {
        let d = dir(&format!("sealed-v{version}"));
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/sealed-v{version}"));
        let arch = copy_of(&fixture.join("archive"), &d.join("archive"));
        for e in std::fs::read_dir(&arch).unwrap() {
            let bytes = std::fs::read(e.unwrap().path()).unwrap();
            assert!(bytes.starts_with(magic), "version {version}");
        }
        let a = Archive::with_key(&arch, Some(key.clone())).unwrap();
        let v = a.verify().unwrap();
        assert_eq!((v.images, v.segments, v.last, v.torn), (1, 1, 7, 0));
        let out = d.join("restored.fennec");
        assert_eq!(a.restore(&out, Target::End).unwrap().seq, 7);
        assert_eq!(values(&fennec_core::fs::open(&out).unwrap()), want);
        assert!(Archive::with_key(&arch, Some(wrong.clone()))
            .unwrap()
            .verify()
            .is_err());
        let opened = d.join("unsealed.fennec");
        let backup = fixture.join("backup.sealed");
        assert!(std::fs::read(&backup).unwrap().starts_with(magic));
        assert_eq!(archive::unseal(&backup, &key, &opened).unwrap(), 7);
        assert_eq!(values(&fennec_core::fs::open(&opened).unwrap()), want);
        assert!(archive::unseal(&backup, &wrong, &d.join("wrong.fennec")).is_err());
        // A backup of the database it holds goes on from its image alone,
        // whose history is read off its first frame.
        let alone = d.join("alone");
        std::fs::create_dir_all(&alone).unwrap();
        for image in named(&arch, "image-") {
            std::fs::copy(&image, alone.join(image.file_name().unwrap())).unwrap();
        }
        let from = d.join("from.fennec");
        let b = Archive::with_key(&alone, Some(key.clone())).unwrap();
        assert_eq!(b.restore(&from, Target::End).unwrap().seq, 1);
        let p = primary(&from, replication::DEFAULT_BUFFER);
        p.exec("put c {x: 0, t: \"after\"}");
        let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
        assert_eq!(
            archive::backup(&upstream, &alone, Some(&key)).unwrap(),
            p.seq()
        );
        assert_eq!(b.verify().unwrap().images, 2);
        // An image of its end taken beside the older files is version 3,
        // and the archive reads them all.
        assert_eq!(a.consolidate().unwrap(), Some(7));
        let images = named(&arch, "image-");
        assert_eq!(images.len(), 2);
        assert!(std::fs::read(&images[1]).unwrap().starts_with(seal::MAGIC));
        assert_eq!(a.verify().unwrap().last, 7);
        assert_eq!(a.restore(&out, Target::End).unwrap().seq, 7);
    }

    // A segment an older archiver began, its writes in version 1 frames
    // and a frame cut short after them: the archiver cuts that off, durably,
    // and begins a segment of this version after it.
    let d = dir("sealed-older-segment");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let live = d.join("live");
    let follow = || {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, path, url, key) = (Arc::clone(&stop), live.clone(), p.url.clone(), key.clone());
        let done = std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            Archive::with_key(&path, Some(key))?.follow(&upstream, &flag, &|_| {})
        });
        Archiver { stop, done }
    };
    let b = Archive::with_key(&live, Some(key.clone())).unwrap();
    let probe = d.join("probe.fennec");
    let archiver = follow();
    first_image(&live);
    for i in 0..5 {
        p.exec(&format!("put c {{x: {i}}}"));
        reached(&b, &probe, p.seq());
    }
    archiver.finish();
    let segment = named(&live, "writes-").remove(0);
    let opened = seal::open_appended(&key, &std::fs::read(&segment).unwrap()).unwrap();
    assert_eq!(opened.next.version(), 3, "a segment begun now is version 3");
    let mut older = seal::MAGIC_V1.to_vec();
    let mut frames = Frames::v1(&key);
    frames.seal(false, &opened.plain[..8], &mut older).unwrap();
    frames.seal(false, &opened.plain[8..], &mut older).unwrap();
    let whole = older.len();
    older.extend_from_slice(&[1, 2, 3]);
    std::fs::write(&segment, &older).unwrap();
    // Its image and history as that archiver sealed them too: an older
    // segment after an image of this version is no older archiver's, and
    // is refused (`older_files_put_past_a_lines_newer_ones_are_refused`).
    let (images, history) = (named(&live, "image-"), live.join("history"));
    for path in images.iter().chain([&history]) {
        let (plain, _) = seal::open_whole(&key, &std::fs::read(path).unwrap()).unwrap();
        let mut v1 = seal::MAGIC_V1.to_vec();
        let mut frames = Frames::v1(&key);
        let chunks: Vec<&[u8]> = plain.chunks(seal::FRAME).collect();
        for (i, c) in chunks.iter().enumerate() {
            frames.seal(i + 1 == chunks.len(), c, &mut v1).unwrap();
        }
        std::fs::write(path, v1).unwrap();
    }
    // Read afresh: what an archive is, from its files, is learned once.
    let b = Archive::with_key(&live, Some(key.clone())).unwrap();
    let older_end = p.seq();
    let archiver = follow();
    for i in 5..10 {
        p.exec(&format!("put c {{x: {i}}}"));
        reached(&b, &probe, p.seq());
    }
    archiver.finish();
    // The line's first file of version 3 is an image of its end as the
    // older archiver left it, sealed as the archiver went on and before its
    // first segment of version 3: an older image is read only before it.
    let images = named(&live, "image-");
    assert_eq!(images.len(), 2, "{images:?}");
    let upgrade = seal::bound_in(&std::fs::read(&images[1]).unwrap()).unwrap();
    assert_eq!(
        (upgrade.role, upgrade.change),
        (seal::Role::Image, older_end)
    );
    let segments = named(&live, "writes-");
    assert_eq!((segments.len(), &segments[0]), (2, &segment));
    let bytes = std::fs::read(&segment).unwrap();
    let o = seal::open_appended(&key, &bytes).unwrap();
    assert_eq!(
        (o.next.version(), o.next.index(), o.end, bytes.len()),
        (1, 2, whole, whole),
        "cut, and gone on in by none"
    );
    assert!(std::fs::read(&segments[1])
        .unwrap()
        .starts_with(seal::MAGIC));
    let v = b.verify().unwrap();
    assert_eq!((v.last, v.torn), (p.seq(), 0));
    let out = d.join("live.fennec");
    assert_eq!(b.restore(&out, Target::End).unwrap().seq, p.seq());
    let db = fennec_core::fs::open(&out).unwrap();
    assert_eq!(rows(&db, "get c").len(), 10);
}

/// 1.0's review: a sealed segment was bound to its own id and nothing
/// more, and a write's record carries no change number -- a segment's are
/// numbered from its name. A middle segment deleted and the next renamed
/// into its name, where it began after an image of the archive's own,
/// verified, naming a gap after the writes, and a restore to a change
/// inside it held the later segment's writes in place of the deleted
/// one's. Its first change is sealed in its head, and every reader holds
/// the name to it.
#[test]
fn a_segment_renamed_into_anothers_place_is_refused() {
    use fennec_archive::seal::Key;
    let d = dir("renamed");
    let key = Key::from_hex(&"ab".repeat(32)).unwrap();
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let (shared, stop, done) = sealed_follow(&arch, &p.url, &key);
    let probe = d.join("probe.fennec");
    first_image(&arch);
    let mut x = 0;
    let mut batch = |n: usize| {
        for _ in 0..n {
            p.exec(&format!("put c {{x: {x}}}"));
            x += 1;
        }
        reached(&shared, &probe, p.seq());
    };
    batch(5);
    assert_eq!(shared.consolidate().unwrap(), Some(p.seq()));
    let b = p.seq() + 1;
    batch(10);
    assert_eq!(shared.consolidate().unwrap(), Some(p.seq()));
    let c = p.seq() + 1;
    batch(3);
    stop.store(true, Ordering::SeqCst);
    done.join().unwrap().unwrap();
    let seg = |first: u64| arch.join(format!("writes-{first:020}.log"));
    assert!(seg(b).is_file() && seg(c).is_file());
    std::fs::remove_file(seg(b)).unwrap();
    std::fs::rename(seg(c), seg(b)).unwrap();
    let said =
        format!("writes-{b:020}.log: its writes begin at change {c}, where its name says {b}");
    let e = shared.verify().unwrap_err().to_string();
    assert!(e.contains(&said), "{e}");
    let e = shared
        .restore(&d.join("inside.fennec"), Target::Change(b + 1))
        .unwrap_err()
        .to_string();
    assert!(e.contains(&said), "{e}");
    // Named back, the archive verifies, the deleted segment's changes a
    // gap the image after them ends.
    std::fs::rename(seg(b), seg(c)).unwrap();
    let v = shared.verify().unwrap();
    assert_eq!(v.gaps, [(b, c - 1)]);
}

/// An archive's image and a backup are each sealed as what they are: an
/// image -- its history its primary's, no database of its own -- given to
/// `unseal` as a backup is refused, and a backup put in an image's place is
/// refused by every read of the archive. Both opened before.
#[test]
fn an_image_and_a_backup_do_not_stand_in_for_each_other() {
    use fennec_archive::seal::Key;
    let d = dir("roles");
    let key = Key::from_hex(&"ab".repeat(32)).unwrap();
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let (shared, stop, done) = sealed_follow(&arch, &p.url, &key);
    first_image(&arch);
    stop.store(true, Ordering::SeqCst);
    done.join().unwrap().unwrap();
    let image = named(&arch, "image-").remove(0);
    let e = archive::unseal(&image, &key, &d.join("from-image.fennec")).unwrap_err();
    assert!(
        e.to_string()
            .contains("sealed as an archive's image, not a backup"),
        "{e}"
    );
    assert!(!d.join("from-image.fennec").exists());
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let backup = d.join("backup.sealed");
    assert_eq!(
        archive::backup(&upstream, &backup, Some(&key)).unwrap(),
        p.seq()
    );
    std::fs::copy(&backup, &image).unwrap();
    let e = shared.verify().unwrap_err().to_string();
    assert!(
        e.contains("sealed as a backup, read as an archive's image"),
        "{e}"
    );
    assert!(shared.restore(&d.join("end.fennec"), Target::End).is_err());
}

/// An archive is sealed or it is not, and whatever writes one is held to
/// what it is before it writes: a backup, and an archiver as it opens it --
/// with no key into a sealed one, its rows went out in the clear and no
/// restore read it after; with a key into a plain one, no restore did
/// either. An archiver's archive says it by its `history`, one of backups
/// alone by its newest image, which the archiver looked at no more than the
/// backup did.
#[test]
fn an_archive_is_written_sealed_or_plain_as_it_is() {
    let key = fennec_archive::seal::Key::from_hex(&"5a".repeat(32)).unwrap();
    let d = dir("one-kind");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x text)");
    p.exec("put c {x: \"kept to itself\"}");
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let follow = |arch: &Path, key: Option<&fennec_archive::seal::Key>| {
        Archive::with_key(arch, key.cloned())
            .unwrap()
            .follow(&upstream, &AtomicBool::new(false), &|line| {
                panic!("went on: {line}")
            })
            .unwrap_err()
    };
    for sealed in [true, false] {
        let (own, wrong) = match sealed {
            true => (Some(&key), None),
            false => (None, Some(&key)),
        };
        let said = |e: std::io::Error, arch: &Path| {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
            let e = e.to_string();
            match sealed {
                true => assert!(
                    e.starts_with(&format!("{}", arch.display()))
                        && e.ends_with(
                            ": sealed; give the key it was sealed with (--key-file, or a server's \
                             --archive-key-file)"
                        ),
                    "{e}"
                ),
                false => assert_eq!(
                    e,
                    format!(
                        "{}: not sealed, and a key was given: an archive is sealed whole or not \
                         at all, so make a directory of its own (mkdir) for a sealed one",
                        arch.display()
                    )
                ),
            }
        };
        let alone = d.join(format!("alone-{sealed}"));
        std::fs::create_dir_all(&alone).unwrap();
        archive::backup(&upstream, &alone, own).unwrap();
        let arch = d.join(format!("archive-{sealed}"));
        let done = Arc::new(AtomicBool::new(false));
        let a = {
            let (arch, flag, url, key) =
                (arch.clone(), Arc::clone(&done), p.url.clone(), own.cloned());
            std::thread::spawn(move || {
                let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
                Archive::with_key(&arch, key)?.follow(&upstream, &flag, &|_| {})
            })
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !arch.join("history").exists() {
            assert!(Instant::now() < deadline, "no history written");
            std::thread::sleep(Duration::from_millis(5));
        }
        done.store(true, Ordering::SeqCst);
        a.join().unwrap().unwrap();
        for arch in [&alone, &arch] {
            let before = whole(arch);
            said(archive::backup(&upstream, arch, wrong).unwrap_err(), arch);
            said(follow(arch, wrong), arch);
            assert!(whole(arch) == before, "a refusal changed the archive");
            archive::backup(&upstream, arch, own).unwrap();
            Archive::with_key(arch, own.cloned())
                .unwrap()
                .verify()
                .unwrap();
        }
    }
}

/// An archiver of `arch` sealing with `key` on its own thread, the archive
/// it writes through shared: what it takes images of is its own.
fn sealed_follow(
    arch: &Path,
    url: &str,
    key: &fennec_archive::seal::Key,
) -> (
    Arc<Archive>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    let shared = Arc::new(Archive::with_key(arch, Some(key.clone())).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let done = {
        let (a, flag, url) = (Arc::clone(&shared), Arc::clone(&stop), url.to_string());
        std::thread::spawn(move || {
            let upstream = Upstream::new(&url, TOKEN.into()).unwrap();
            a.follow(&upstream, &flag, &|_| {})
        })
    };
    (shared, stop, done)
}

/// A primary restored to an earlier moment and served again is on a history
/// of its own, behind the archive: its image and writes would land among
/// changes of the same numbers the archive holds -- a segment of the same
/// name written over -- so the archiver refuses it and leaves the archive as
/// it was.
#[test]
fn a_primary_restored_to_an_earlier_moment_is_refused_not_mixed_in() {
    let d = dir("diverged");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    for i in 0..10 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    let end = p.seq();
    let (db, _) = restored(&arch, &d.join("back.fennec"), Target::Change(end - 5));
    drop(db);
    let q = primary(&d.join("back.fennec"), replication::DEFAULT_BUFFER);
    q.exec("put c {x: 100}");
    let upstream = Upstream::new(&q.url, TOKEN.into()).unwrap();
    let err = Archive::new(&arch)
        .unwrap()
        .follow(&upstream, &AtomicBool::new(false), &|_| {})
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    assert!(err.to_string().contains("does not lead from"), "{err}");
    let (db, r) = restored(&arch, &d.join("still.fennec"), Target::End);
    assert_eq!(r.seq, end);
    assert_eq!(rows(&db, "get c").len(), 10);
    assert_eq!(Archive::new(&arch).unwrap().verify().unwrap().images, 1);
}

/// Every file of an archive, and what it holds.
fn whole(arch: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(arch)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let name = e.file_name().into_string().unwrap();
            (name, std::fs::read(e.path()).unwrap())
        })
        .collect()
}

/// An archive holds one database: an archiver given another's primary is
/// refused wherever that one stands, the archive as it was. Past the
/// archive's end its image was taken as the database going on: a restore to
/// the end gave the other database, and the one archived was refused from
/// then on. An archive an archiver wrote tells it by its `history`, one of
/// backups alone by the image it ends on. The database it holds, forked
/// short of its end, goes on past it from an image -- a primary restored to
/// an earlier moment here, a replica promoted short of the archive's last
/// writes where the primary is lost.
#[test]
fn an_archiver_of_another_database_is_refused_wherever_it_stands() {
    let d = dir("another");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let (arch, alone) = (d.join("archive"), d.join("alone"));
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    for i in 0..5 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    std::fs::create_dir_all(&alone).unwrap();
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    archive::backup(&upstream, &alone, None).unwrap();
    let end = p.seq();

    let other = primary(&d.join("other.fennec"), replication::DEFAULT_BUFFER);
    other.exec("create collection u (w int)");
    let refused = |arch: &Path, why: &str| {
        let before = whole(arch);
        let upstream = Upstream::new(&other.url, TOKEN.into()).unwrap();
        let e = Archive::new(arch)
            .unwrap()
            .follow(&upstream, &AtomicBool::new(false), &|line| {
                panic!("went on: {line}")
            })
            .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
        assert_eq!(
            e.to_string(),
            format!(
                "the primary is at change {} on a history that does not lead from this \
                 archive's change {end}: {why}; archive it into a directory of its own",
                other.seq()
            )
        );
        assert!(whole(arch) == before, "a refusal changed the archive");
    };
    assert!(other.seq() < end);
    for arch in [&arch, &alone] {
        refused(
            arch,
            "it was restored to an earlier moment, or is another database. Its writes would \
             land among those this archive holds",
        );
    }
    while other.seq() <= end {
        other.exec("put u {w: 1}");
    }
    for arch in [&arch, &alone] {
        refused(arch, "it is another database, and this archive holds one");
    }

    let back = d.join("back.fennec");
    drop(restored(&arch, &back, Target::Change(end - 2)));
    let q = primary(&back, replication::DEFAULT_BUFFER);
    while q.seq() <= end {
        q.exec("put c {x: 100}");
    }
    let then = rows(&p.db.read().unwrap(), "get c");
    for (arch, at) in [(&arch, "arch"), (&alone, "alone")] {
        let a = archiver(arch, &q.url);
        archived(arch, q.seq());
        a.finish();
        let (db, _) = restored(arch, &d.join(format!("{at}-end.fennec")), Target::End);
        assert_eq!(rows(&db, "get c"), rows(&q.db.read().unwrap(), "get c"));
        let out = d.join(format!("{at}-then.fennec"));
        let (db, _) = restored(arch, &out, Target::Change(end));
        assert_eq!(rows(&db, "get c"), then);
    }
}

/// A backup into `arch`, refused for a history that does not lead from its
/// change `end`, with nothing of the archive changed.
fn not_led(p: &Primary, arch: &Path, end: u64) {
    let before = whole(arch);
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let e = archive::backup(&upstream, arch, None).unwrap_err();
    assert_eq!(
        e.to_string(),
        format!(
            "the primary is at change {} on a history that does not lead from this archive's \
             change {end}: it was restored to an earlier moment, or is another database; make a \
             directory of its own (mkdir) and back it up into that",
            p.seq()
        )
    );
    assert!(
        whole(arch) == before,
        "the refused backup changed the archive"
    );
}

/// A backup into an archive's directory is an image of the database the
/// archive holds, going on from its end, or it is refused before a byte of
/// it is read: another database's, behind the archive or past it, was the
/// one the next restore gave, and one of the same database restored to an
/// earlier moment had the writes the archive held after it laid over it by
/// a restore, `verify` finding nothing wrong. The archive an archiver
/// wrote, going on or stopped, and one of backups alone, which holds no
/// `history`, hold it alike; the database's own backups go on through each
/// history it forks, as an open after an unclean stop does.
#[test]
fn a_backup_into_an_archive_goes_on_from_its_end() {
    let d = dir("backup-leads");
    let file = d.join("p.fennec");
    let p = primary(&file, replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let backup = |p: &Primary, arch: &Path| {
        let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
        assert_eq!(archive::backup(&upstream, arch, None).unwrap(), p.seq());
    };
    let alone = d.join("alone");
    std::fs::create_dir_all(&alone).unwrap();
    backup(&p, &alone);
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    for i in 0..10 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    // Beside the archiver, and again where it goes on.
    backup(&p, &arch);
    p.exec("put c {x: 10}");
    archived(&arch, p.seq());
    a.finish();
    backup(&p, &alone);
    let end = p.seq();

    // Another database, behind the archive, then past it.
    let other = primary(&d.join("other.fennec"), replication::DEFAULT_BUFFER);
    other.exec("create collection u (w int)");
    for past in [false, true] {
        while past && other.seq() <= end {
            other.exec("put u {w: 1}");
        }
        for arch in [&arch, &alone] {
            not_led(&other, arch, end);
        }
    }

    // The database restored to an earlier moment: as it was then, the
    // archive holds it; written since, nothing of it goes on.
    let back = d.join("back.fennec");
    drop(restored(&arch, &back, Target::Change(end - 5)));
    let q = primary(&back, replication::DEFAULT_BUFFER);
    let was = d.join("was");
    std::fs::create_dir_all(&was).unwrap();
    for name in whole(&arch).keys() {
        std::fs::copy(arch.join(name), was.join(name)).unwrap();
    }
    backup(&q, &was);
    q.exec("put c {x: 100}");
    for arch in [&arch, &alone] {
        not_led(&q, arch, end);
    }
    while q.seq() <= end {
        q.exec("put c {x: 101}");
    }
    for arch in [&arch, &alone] {
        not_led(&q, arch, end);
    }

    // A replica of the primary promoted, the archive gone on to it, and the
    // old primary still up, writing its own: that one's image would stand
    // among the new one's writes, and a restore lay them over it. The
    // archive's last image is on the history the old primary is on still,
    // but the new one's writes go past it, so it says nothing of the end.
    let (at, promoted) = (d.join("old.fennec"), d.join("promoted.fennec"));
    std::fs::copy(&file, &at).unwrap();
    let old = primary(&at, replication::DEFAULT_BUFFER);
    let two = d.join("two");
    let a = archiver(&two, &old.url);
    first_image(&two);
    old.exec("put c {x: 300}");
    archived(&two, old.seq());
    a.finish();
    std::fs::copy(&at, &promoted).unwrap();
    let new = primary(&promoted, replication::DEFAULT_BUFFER);
    let a = archiver(&two, &new.url);
    for i in 0..4 {
        new.exec(&format!("put c {{x: {}}}", 301 + i));
    }
    archived(&two, new.seq());
    a.finish();
    assert_eq!(files(&two, "image-"), 1);
    for i in 0..5 {
        old.exec(&format!("put c {{x: {}}}", 400 + i));
        not_led(&old, &two, new.seq());
    }

    // The database opened again on a history of its own from its end, twice
    // over: its nightly backup goes on, the archive's `history` a fork
    // behind the image before it.
    let mut last = file;
    for night in 0..3 {
        let copy = d.join(format!("night-{night}.fennec"));
        std::fs::copy(&last, &copy).unwrap();
        let p = primary(&copy, replication::DEFAULT_BUFFER);
        p.exec(&format!("put c {{x: {}}}", 200 + night));
        for arch in [&arch, &alone] {
            backup(&p, arch);
            let (db, r) = restored(arch, &d.join("night.fennec"), Target::End);
            assert_eq!(r.seq, p.seq());
            assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
            drop(db);
            Archive::new(arch).unwrap().verify().unwrap();
        }
        last = copy;
    }
}

/// What of an archive does not read refuses the backup into it by its own
/// name, as `verify` names it: a `history` cut short said "corrupt: history
/// record", of which archive a nightly job's log did not say.
#[test]
fn a_damaged_history_is_named_by_the_backup_it_refuses() {
    let d = dir("history-named");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    archived(&arch, p.seq());
    a.finish();
    let history = arch.join("history");
    let bytes = std::fs::read(&history).unwrap();
    std::fs::write(&history, &bytes[..bytes.len() - 1]).unwrap();
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let e = archive::backup(&upstream, &arch, None).unwrap_err();
    assert_eq!(
        e.to_string(),
        format!("{}: corrupt: history record", history.display())
    );
}

/// A copy is written beside its file at the file's whole name and a suffix
/// of ours, no other file's name: a backup into `app.fennec` was written at
/// `app.tmp`, and removed the file of that name, a database another server
/// had open among them. What a copy cut short left at the side file's name
/// is written anew; one with a lock file beside it, a database a user named
/// so, is kept and the copy refused, the file it was to replace as it was --
/// a backup's `.copying`, and a restore's `.restoring` from an archive and
/// from a sealed backup.
#[test]
fn a_copy_leaves_the_files_beside_its_own_as_they_are() {
    let key = fennec_archive::seal::Key::from_hex(&"5a".repeat(32)).unwrap();
    let d = dir("copy-beside");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    p.exec("put c {x: 1}");
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let (arch, sealed) = (d.join("archive"), d.join("sealed"));
    std::fs::create_dir_all(&arch).unwrap();
    archive::backup(&upstream, &arch, None).unwrap();
    archive::backup(&upstream, &sealed, Some(&key)).unwrap();
    type Copy<'a> = &'a dyn Fn(&Path) -> std::io::Result<u64>;
    let restore: Copy = &|out| {
        let restored = Archive::new(&arch)?.restore(out, Target::End)?;
        Ok(restored.seq)
    };
    let unseal: Copy = &|out| archive::unseal(&sealed, &key, out);
    let copies: [(&str, Copy); 5] = [
        ("copying", &|out| archive::backup(&upstream, out, None)),
        ("restoring", restore),
        ("restoring", unseal),
        ("saving", restore),
        ("saving", unseal),
    ];
    for (i, (suffix, copy)) in copies.into_iter().enumerate() {
        let d = d.join(format!("copy-{i}"));
        std::fs::create_dir_all(&d).unwrap();
        let out = d.join("app.fennec");
        let side = d.join(format!("app.fennec.{suffix}"));
        std::fs::write(d.join("app.tmp"), b"another's").unwrap();
        std::fs::write(&side, b"cut short").unwrap();
        assert_eq!(copy(&out).unwrap(), p.seq());
        assert!(!side.exists());
        std::fs::write(&side, b"a database").unwrap();
        std::fs::write(d.join(format!("app.fennec.{suffix}.lock")), b"").unwrap();
        let before = whole(&d);
        let e = copy(&out).unwrap_err().to_string();
        assert!(
            e.starts_with(&format!("{}: kept: a lock file beside it", side.display())),
            "{e}"
        );
        assert!(whole(&d) == before, "{suffix}: a refused copy left a mark");
        assert_eq!(before["app.tmp"], b"another's");
        let db = fennec_core::fs::open_read_only(&out).unwrap();
        assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
    }
}

/// A database made at `<file>.saving` while a restore writes its file, from
/// an archive or from a sealed backup, is met before that file is renamed
/// there: the restore is refused, naming it, and it stays, as do the file at
/// the name being restored and the times beside that one. Looked at as the
/// restore began alone, the database made since went under the rename.
#[test]
fn a_database_made_at_a_restores_last_name_as_it_runs_is_kept() {
    let key = fennec_archive::seal::Key::from_hex(&"5a".repeat(32)).unwrap();
    let d = dir("saving-meanwhile");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    p.exec("put c {x: 1}");
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let (arch, sealed) = (d.join("archive"), d.join("sealed"));
    std::fs::create_dir_all(&arch).unwrap();
    archive::backup(&upstream, &arch, None).unwrap();
    archive::backup(&upstream, &sealed, Some(&key)).unwrap();
    let to = d.join("to");
    std::fs::create_dir_all(&to).unwrap();
    let out = to.join("app.fennec");
    std::fs::write(&out, b"a database there").unwrap();
    std::fs::write(to.join("app.fennec.times"), b"its times").unwrap();
    let there = whole(&to);
    let side = to.join("app.fennec.saving");
    let make = || {
        std::fs::write(&side, b"a database").unwrap();
        std::fs::write(to.join("app.fennec.saving.lock"), b"").unwrap();
    };
    let from_archive = |make: &dyn Fn()| {
        let arch = Archive::new(&arch)?;
        let begun = arch.restore_begun(&out, arch.plan(Target::End)?, false)?;
        make();
        begun.finish().map(|r| r.seq)
    };
    let from_sealed = |make: &dyn Fn()| {
        let bytes = archive::open_sealed(&sealed, &key)?;
        archive::unseal_into_by(&sealed, &out, &mut |f| {
            make();
            std::io::Write::write_all(f, &bytes)
        })
    };
    type Restore<'a> = &'a dyn Fn(&dyn Fn()) -> std::io::Result<u64>;
    let restores: [(&str, Restore); 2] = [("archive", &from_archive), ("sealed", &from_sealed)];
    for (what, restore) in restores {
        let e = restore(&make).unwrap_err().to_string();
        let kept = format!("{}: kept: a lock file beside it", side.display());
        assert!(e.starts_with(&kept), "{what}: {e}");
        let mut now = whole(&to);
        assert_eq!(now.remove("app.fennec.saving").unwrap(), b"a database");
        now.remove("app.fennec.saving.lock").unwrap();
        // The restore's own file, whole, is its next run's to write anew.
        now.remove("app.fennec.restoring").unwrap();
        assert!(now == there, "{what}: a refused restore left a mark");
        std::fs::remove_file(&side).unwrap();
        std::fs::remove_file(to.join("app.fennec.saving.lock")).unwrap();
    }
    for (what, restore) in restores {
        assert_eq!(restore(&|| ()).unwrap(), p.seq(), "{what}");
        let db = fennec_core::fs::open_read_only(&out).unwrap();
        assert_eq!(rows(&db, "get c"), rows(&p.db.read().unwrap(), "get c"));
    }
}

/// An archiver behind the primary's feed is sent an image; with no write
/// after it, no segment follows the gap it leaves, and verify names that
/// gap all the same -- counted only before a segment, it said none.
#[test]
fn verify_names_a_gap_an_image_alone_ends() {
    let d = dir("trailing");
    let p = primary(&d.join("p.fennec"), 512);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    for i in 0..5 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    archived(&arch, p.seq());
    a.finish();
    let stopped = p.seq();
    for i in 5..200 {
        p.exec(&format!("put c {{x: {i}}}"));
    }
    let a = archiver(&arch, &p.url);
    archived(&arch, p.seq());
    a.finish();
    let v = Archive::new(&arch).unwrap().verify().unwrap();
    assert_eq!(v.gaps, vec![(stopped + 1, p.seq())], "{v:?}");
}

/// A restore to a moment past a gap is answered by the image that ends it: a
/// backup put into an archive its archiver had stopped in, here. Answered by
/// the last write kept, it gave the database as it was when the archiver
/// stopped, hours or days before, and said nothing of the image. A moment in
/// the gap is the last write's still, and an image of a change the segments
/// hold decides nothing by its time, this machine's clock where the writes'
/// are the primary's: named before a write it holds, as a clock behind names
/// one, it brings that write into no restore before it. Mutations: the write
/// kept first whatever image stands; an image taken by then first whatever
/// the segments hold.
#[test]
fn a_moment_past_a_gap_is_answered_by_the_image_that_ends_it() {
    let moment = || {
        std::thread::sleep(Duration::from_millis(5));
        let t = now_ms();
        std::thread::sleep(Duration::from_millis(5));
        t
    };
    let d = dir("moment-past-a-gap");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    p.exec("put c {x: 0}");
    let early = moment();
    p.exec("put c {x: 1}");
    archived(&arch, p.seq());
    a.finish();
    let stopped = p.seq();
    let archive = Archive::new(&arch).unwrap();
    assert_eq!(archive.consolidate().unwrap(), Some(stopped));
    let at = |to: u64| {
        let (db, r) = restored(&arch, &d.join("out.fennec"), Target::Time(to));
        (r.seq, rows(&db, "get c").len())
    };
    // The image of the end, as a clock behind would have named it.
    let image = named(&arch, "image-").pop().unwrap();
    let name = image.file_name().unwrap().to_str().unwrap().to_string();
    let (change, _) = name.rsplit_once('-').unwrap();
    std::fs::rename(&image, arch.join(format!("{change}-{early}.fennec"))).unwrap();
    assert_eq!(at(early), (stopped - 1, 1));
    assert_eq!(at(now_ms()), (stopped, 2));

    p.exec("put c {x: 2}");
    p.exec("put c {x: 3}");
    let gap = moment();
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let backed = archive::backup(&upstream, &arch, None).unwrap();
    assert_eq!(backed, stopped + 2);
    let after = moment();
    assert_eq!(at(gap), (stopped, 2));
    assert_eq!(at(after), (backed, 4));
    // Gone on with from there: the moment before the next write too.
    let a = archiver(&arch, &p.url);
    p.exec("put c {x: 4}");
    archived(&arch, p.seq());
    a.finish();
    assert_eq!(at(gap), (stopped, 2));
    assert_eq!(at(after), (backed, 4));
    assert_eq!(at(now_ms()), (p.seq(), 5));
}

/// A hello's image is renamed in, then the `history` naming its lineage,
/// and the directory is synced only before the first segment after them
/// (`Archive::sync_dir`): a crash before it can land the image without the
/// history -- the state left here by hand, the file removed. The primary,
/// written nothing since, sends the same change's image again, and the
/// archive reads the history off the image it holds and goes on, where it
/// refused the primary as another database.
#[test]
fn an_image_whose_history_a_crash_lost_goes_on() {
    let d = dir("history-lost");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    p.exec("put c {x: 1}");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !arch.join("history").exists() {
        assert!(Instant::now() < deadline, "no history written");
        std::thread::sleep(Duration::from_millis(20));
    }
    a.finish();
    std::fs::remove_file(arch.join("history")).unwrap();
    let at = p.seq();

    // Stopped once it said hello: what it heard is the image taken again.
    let stop = AtomicBool::new(false);
    let heard = std::sync::Mutex::new(Vec::new());
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    Archive::new(&arch)
        .unwrap()
        .follow(&upstream, &stop, &|line| {
            heard.lock().unwrap().push(line.to_string());
            stop.store(true, Ordering::SeqCst);
        })
        .unwrap();
    let heard = heard.into_inner().unwrap();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(
        heard[0].starts_with(&format!("image at change {at} (")),
        "{heard:?}"
    );
    assert!(arch.join("history").exists());

    let a = archiver(&arch, &p.url);
    p.exec("put c {x: 2}");
    archived(&arch, p.seq());
    a.finish();
    let (db, _) = restored(&arch, &d.join("back.fennec"), Target::End);
    assert_eq!(rows(&db, "get c").len(), 2);
    Archive::new(&arch).unwrap().verify().unwrap();
}

/// The image the archive ends at is held to its change before its history
/// is read for a hello (`ends_on_image`), as `verify` holds every image:
/// one holding another change than its name says is refused as the corrupt
/// file it is, never read for what it does not vouch for.
#[test]
fn an_image_of_another_change_than_its_name_is_refused() {
    let d = dir("image-misnamed");
    let p = primary(&d.join("p.fennec"), replication::DEFAULT_BUFFER);
    p.exec("create collection c (x int)");
    p.exec("put c {x: 1}");
    let arch = d.join("archive");
    let a = archiver(&arch, &p.url);
    first_image(&arch);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !arch.join("history").exists() {
        assert!(Instant::now() < deadline, "no history written");
        std::thread::sleep(Duration::from_millis(20));
    }
    a.finish();
    let before = p.seq();
    p.exec("put c {x: 2}");
    let at = p.seq();

    // The image of `before` under `at`'s name, alone, with no history: the
    // primary sends `at`'s image, which no history there takes.
    let image = std::fs::read_dir(&arch)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|n| n.starts_with("image-") && n.ends_with(".fennec"))
        .unwrap();
    let time = image
        .trim_end_matches(".fennec")
        .rsplit('-')
        .next()
        .unwrap();
    let other = d.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(
        arch.join(&image),
        other.join(format!("image-{at:020}-{time}.fennec")),
    )
    .unwrap();

    let stop = AtomicBool::new(false);
    let upstream = Upstream::new(&p.url, TOKEN.into()).unwrap();
    let err = Archive::new(&other)
        .unwrap()
        .follow(&upstream, &stop, &|line| panic!("went on: {line}"))
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    assert!(
        err.to_string()
            .contains(&format!("the image is at change {before}, not {at}")),
        "{err}"
    );
}
