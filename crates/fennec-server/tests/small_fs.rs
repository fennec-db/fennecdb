//! A real full disk: a server on the small filesystem `FENNEC_SMALL_FS`
//! names -- the tmpfs of 256 MiB `make enospc-test` mounts in Docker, and
//! CI's Linux test job with `mount -t tmpfs` -- where the kernel itself
//! answers `ENOSPC`. Every other test of a full disk hands the error in
//! (`a_failed_append_refuses_every_later_write`, the side file's and the
//! scratch file's). Elsewhere each test says why it did not run.

use crate::support::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One at a time: each fills the volume the other writes to.
static ONE: Mutex<()> = Mutex::new(());

/// The most a volume these tests fill may hold free as they begin: a
/// variable naming the machine's own disk would have them write its every
/// byte.
const SMALL_MOST: u64 = 1 << 30;

/// How long a server is given for what it does on its own: a compact's
/// look comes every 5 s.
const WITHIN: Duration = Duration::from_secs(120);

/// The directory of `test`'s own on the small volume, made empty; `None`,
/// said, where no volume is named.
fn small(test: &str) -> Option<Gone> {
    let Some(root) = std::env::var_os("FENNEC_SMALL_FS") else {
        eprintln!(
            "{test}: skipped: FENNEC_SMALL_FS names no small filesystem to fill \
             (`make enospc-test` runs it on a tmpfs in Docker)"
        );
        return None;
    };
    let root = PathBuf::from(root);
    let free = fennec_core::fs::free_in(&root).expect("the small filesystem says its room");
    assert!(
        free <= SMALL_MOST,
        "FENNEC_SMALL_FS ({}) has {free} bytes free: it names no small filesystem",
        root.display()
    );
    let dir = root.join(format!("{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory on the small filesystem");
    Some(Gone(dir))
}

/// A directory removed as the test ends, however it ends.
struct Gone(PathBuf);
impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file at `path` that leaves `leave` bytes of its volume free: written,
/// never sparse, since tmpfs counts the pages written.
fn ballast(path: &Path, leave: u64) {
    use std::io::Write;
    let free = fennec_core::fs::free_in(path.parent().unwrap()).expect("the volume says");
    assert!(free > leave, "{free} bytes free, {leave} to leave");
    let mut f = std::fs::File::create(path).expect("ballast");
    let chunk = vec![0x5a; 1 << 20];
    let mut left = free - leave;
    while left > 0 {
        let n = left.min(chunk.len() as u64) as usize;
        f.write_all(&chunk[..n]).expect("the ballast fits");
        left -= n as u64;
    }
    f.sync_all().expect("ballast synced");
}

/// The value of an unlabelled sample in a scrape.
fn sample(c: &mut Http, name: &str) -> f64 {
    let a = c.ask("GET", "/_metrics", "");
    assert_eq!(a.status, 200, "{}", a.body);
    a.body
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {name} in the scrape"))
}

/// Writes of 64 KiB under `--sync always` until the disk is full: the one
/// the kernel refused is refused, and every write after it, the database
/// stopped; reads are answered, `fennec_storage_failed` says so, and once
/// room is made and the server started again every write it answered is
/// there, each row whole, and the open finds no record half-written.
#[test]
fn a_full_disk_refuses_writes_answers_reads_and_keeps_every_answered_write() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = small("full") else {
        return;
    };
    let path = dir.0.join("db.fennec");
    let p = path.to_str().unwrap();
    let args = ["--file", p, "--sync", "always", "--auto-compact", "off"];
    let server = start(&args);
    let mut c = server.http();
    c.run("create collection docs (body text)");
    ballast(&dir.0.join("ballast"), 8 << 20);
    let body = "x".repeat(64 << 10);
    let put = |id: u32| format!("put docs {{id: {id}, body: \"{body}\"}}");
    let mut answered = Vec::new();
    let mut refused = None;
    // 64 MiB at most, eight times what the volume has left.
    for id in 1..=1024 {
        match c.query(&put(id)) {
            Ok(_) => answered.push(id),
            Err(e) => {
                refused = Some((id, e));
                break;
            }
        }
    }
    let (first, (status, why)) = refused.expect("the volume filled");
    assert_eq!(status, 500, "{why}");
    assert!(
        answered.len() >= 16,
        "{} written before it filled",
        answered.len()
    );
    for id in first + 1..first + 4 {
        match c.query(&put(id)) {
            Err((500, why)) => assert!(why.contains("refused after a storage error"), "{why}"),
            other => panic!("a write after the disk filled: {other:?}"),
        }
    }
    // Reads go on. The refused write, landed and then not made durable,
    // may stand in memory; nothing else does.
    let n = count(&c.run("get docs count")) as usize;
    assert!(
        n == answered.len() || n == answered.len() + 1,
        "{n} rows, {} answered",
        answered.len()
    );
    assert_eq!(sample(&mut c, "fennec_storage_failed"), 1.0);
    std::fs::remove_file(dir.0.join("ballast")).expect("room made");
    // Its stop's sync meets the failure it stopped writes for, and the room
    // made since makes it no clean one.
    let (code, log) = server.terminate();
    assert_eq!(code, 1, "{log}");

    let server = start(&args);
    let mut c = server.http();
    let n = count(&c.run("get docs count")) as usize;
    assert!(
        n == answered.len() || n == answered.len() + 1,
        "{n} rows, {} answered",
        answered.len()
    );
    for id in &answered {
        assert_eq!(
            count(&c.run(&format!("get docs where id = {id} count"))),
            1,
            "{id}"
        );
    }
    let whole = format!("get docs where body = \"{body}\" count");
    assert_eq!(count(&c.run(&whole)) as usize, n, "every row whole");
    c.run(&put(first + 10));
    assert_eq!(sample(&mut c, "fennec_storage_failed"), 0.0);
    let (code, _) = server.terminate();
    assert_eq!(code, 0);
}

/// A file due a compact -- 32 MiB live, written over until 64 MiB of it is
/// dead -- on a volume with 28 MiB free, less than its new file alone.
/// Without the room check the compact wrote 28 MiB of it and met `ENOSPC`,
/// and the writer beside it met the full volume. With it, the server's
/// compact on its own is refused before it writes, said once in its log
/// and counted; nothing is left beside the file, and the writer is
/// answered throughout. Once room is made, the next look compacts, and the
/// file reopens with every row.
#[test]
fn an_auto_compact_with_no_room_is_refused_before_it_writes_and_writes_go_on() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = small("compact") else {
        return;
    };
    let path = dir.0.join("db.fennec");
    let rows = 1024;
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        let mut run = |q: &str| {
            db.execute(&fennec_ql::parse_one(q).expect("parsed"))
                .expect("ran");
        };
        run("create collection docs (body text)");
        let body = "y".repeat(32 << 10);
        for round in 0..3 {
            for id in 1..=rows {
                run(&format!("put docs {{id: {id}, body: \"{round}{body}\"}}"));
            }
        }
        db.sync().expect("synced");
        let g = db.garbage();
        let (file, kept) = db.compact_room(None);
        assert!(g.dead() >= 64 << 20 && g.dead() > g.file / 2, "{g:?}");
        assert!(file > 28 << 20, "{file} + {kept}");
        // Less room than its new file alone: the writer's to write into.
        ballast(&dir.0.join("ballast"), 28 << 20);
    }
    let p = path.to_str().unwrap();
    let server = start(&["--file", p, "--sync", "always", "--auto-compact", "0.5"]);
    let stop = Arc::new(AtomicBool::new(false));
    let written = Arc::new(AtomicUsize::new(0));
    let writer = {
        let (stop, written, mut c) = (Arc::clone(&stop), Arc::clone(&written), server.http());
        std::thread::spawn(move || {
            let mut id = 100_000;
            while !stop.load(Ordering::Relaxed) {
                c.run(&format!("put docs {{id: {id}, body: \"w\"}}"));
                written.fetch_add(1, Ordering::Relaxed);
                id += 1;
            }
        })
    };
    // The writer stopped however the test ends: it writes until told.
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let _stop = Stop(Arc::clone(&stop));
    assert!(
        server.logged("could not compact: io error: no room to compact", WITHIN),
        "{}",
        server.log.lock().unwrap()
    );
    let mut c = server.http();
    assert!(sample(&mut c, "fennec_auto_compactions_refused_total") >= 1.0);
    assert_eq!(sample(&mut c, "fennec_auto_compactions_total"), 0.0);
    assert_eq!(sample(&mut c, "fennec_storage_failed"), 0.0);
    assert!(
        !dir.0.join("db.fennec.beside").exists(),
        "a side file written"
    );
    // The writer answered on after the refusal.
    let at = written.load(Ordering::Relaxed);
    let deadline = std::time::Instant::now() + WITHIN;
    while written.load(Ordering::Relaxed) < at + 100 {
        assert!(
            std::time::Instant::now() < deadline,
            "the writer stalled at {at}"
        );
        std::thread::yield_now();
    }
    std::fs::remove_file(dir.0.join("ballast")).expect("room made");
    assert!(
        server.logged(": compacted, ", WITHIN),
        "{}",
        server.log.lock().unwrap()
    );
    assert_eq!(sample(&mut c, "fennec_auto_compactions_total"), 1.0);
    stop.store(true, Ordering::Relaxed);
    writer.join().expect("every write answered");
    let (code, _) = server.terminate();
    assert_eq!(code, 0);
    assert_eq!(
        documents(&path, "docs"),
        rows as usize + written.load(Ordering::Relaxed)
    );
}
