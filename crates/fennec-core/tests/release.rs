//! A file a rewrite replaced is let go of in steps (`fs::release`), and
//! only once nothing maps it: a pin taken before a compact reads every page
//! of the old file after it -- cut under it, the read past its new end is
//! `SIGBUS` -- and the file is cut, a step at a time, once the pin goes. A
//! replica's image adopted lets go of the file it replaced the same way.
//! Linux and Android alone: elsewhere a file is closed as it always was.
//!
//! Each test asks after the file it replaced through a watch made while
//! the file still had its name (`ReleaseWatch`), never by its inode number:
//! closed, the number is the next file's, and a record kept by it was
//! erased as that file was let go of. A build without debug assertions
//! keeps no watch, and there what a test waits for through one is not
//! asked: the pin still reads the old file whole.

#![cfg(all(
    feature = "std-fs",
    any(target_os = "linux", target_os = "android"),
    target_pointer_width = "64"
))]

use fennec_core::engine::ImageOut;
use fennec_core::fs::{release_in, release_steps_on, ReleaseWatch, SideFile};
use fennec_core::prelude::*;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn exec(db: &mut Database, sql: &str) {
    db.execute(&fennec_ql::parse_one(sql).expect("parse"))
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennecdb-release-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Steps of 256 KiB a millisecond apart: a file of a few megabytes takes
/// dozens. Every test of the binary sets the same.
fn small_steps() {
    release_in(Some(256 << 10), Some(Duration::from_millis(1)));
}

/// Waits for `what`, 60 s at most: an event, never a time.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(60), "never: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Whether `dir` is on a file system files are let go of in steps on:
/// elsewhere (overlayfs, tmpfs) each is closed as it is.
fn steps_in(dir: &Path) -> bool {
    release_steps_on(&std::fs::File::open(dir).unwrap())
}

fn key(path: &Path) -> (u64, u64) {
    let m = std::fs::metadata(path).unwrap();
    (m.dev(), m.ino())
}

/// This process's descriptors of the file `key` names -- the releaser's or
/// its watch's, its name gone -- each its path under `/proc/self/fd` and
/// the length it sees, found without opening it. Asked only while one of
/// them holds the file: closed, its number is the next file's, and a
/// descriptor of that file is found by it -- 6 runs in 60 of these tests,
/// beside a test making files, read the old file as never closed.
fn held(key: (u64, u64)) -> Vec<(PathBuf, u64)> {
    let fds = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    fds.filter_map(|e| Some((e.path(), std::fs::metadata(e.path()).ok()?)))
        .filter(|(_, m)| m.is_file() && (m.dev(), m.ino()) == key)
        .map(|(fd, m)| (fd, m.len()))
        .collect()
}

/// A collection of a few megabytes, every row in the file.
fn seeded(db: &mut Database) {
    db.set_handover(1);
    exec(db, "create collection c (x int, body text)");
    let body = "b".repeat(1000);
    db.begin().unwrap();
    for x in 0..3000 {
        exec(db, &format!("put c {{x: {x}, body: \"{body}\"}}"));
    }
    db.commit().unwrap();
    db.sync().unwrap();
}

/// A pin taken before a compact holds the file it replaced, mapped: the
/// releaser looks at it and waits, its length as it was and every row the
/// pin reads there; once the pin goes it is cut in many steps. Cut at once,
/// the file was let go of before the looks this waits for, which ends the
/// wait as a failure, or the pin's read was the test's end (`SIGBUS`). On a
/// file system off the list the file is closed as it is. The looks waited
/// on are the old file's: counted across every file, the looks at another
/// test's could end the wait before any look at this one. Once let go of,
/// its watch keeps it, a step at most, and closes it as it goes: each asked
/// while the file is held -- by the watch, then by a second open of it --
/// for once it is closed its number is the next file's.
#[test]
fn a_compacted_file_is_cut_only_once_no_pin_maps_it() {
    small_steps();
    let d = dir("pinned");
    let steps = steps_in(&d);
    let path = d.join("db.fennec");
    let mut db = fennec_core::fs::open(&path).unwrap();
    seeded(&mut db);
    db.set_pin_at(0);
    let read = fennec_ql::parse_one("get c select x, body where x >= 0").unwrap();
    let expected = db.query(&read, &[]).unwrap();
    let pin = db.pin(&[(&read, &[][..])]).expect("a long read is pinned");
    exec(&mut db, "del c where x >= 1500");
    let old = key(&path);
    let len = std::fs::metadata(&path).unwrap().len();
    let watch = ReleaseWatch::of(&std::fs::metadata(&path).unwrap());
    exec(&mut db, "compact");
    assert_ne!(key(&path), old, "a compact renames a new file over");
    if let Some(w) = &watch {
        assert!(w.handed(), "the swap handed the old file over");
        until(
            "the releaser waiting on a mapped file, or its release",
            || w.waited() >= Some(3) || w.released().is_some(),
        );
        assert_eq!(
            w.released(),
            (!steps).then_some((0, 0)),
            "let go of under a pin"
        );
    }
    if steps {
        let under = held(old);
        let whole = !under.is_empty() && under.iter().all(|h| h.1 == len);
        assert!(whole, "cut under a pin: {under:?}");
    }
    let answered = pin.query(&read, &[]).expect("a read the pin holds");
    assert_eq!(
        answered.unwrap(),
        expected,
        "the pin reads the old file whole"
    );
    drop(pin);
    // The watch goes as its closure ends, and the file it kept with it.
    let ours = watch.map(|w| {
        until("the old file let go of", || w.released().is_some());
        let (stepped, mapped) = w.released().unwrap();
        assert!(
            (stepped > 4 && mapped > 0) || (!steps && (stepped, mapped) == (0, 0)),
            "{stepped} steps, {mapped} looks found it mapped"
        );
        // Asked while the watch keeps the file, its number its own.
        let kept = held(old);
        assert_eq!(kept.len(), 1, "kept by its watch alone: {kept:?}");
        if steps {
            assert!(kept[0].1 <= 256 << 10, "cut to a step at most: {kept:?}");
        }
        // A second open of it holds the number while the watch goes.
        let ours = std::fs::File::open(&kept[0].0).unwrap();
        let m = ours.metadata().unwrap();
        assert_eq!((m.dev(), m.ino()), old, "the kept file opened");
        ours
    });
    if ours.is_some() {
        assert_eq!(held(old).len(), 1, "closed once its watch went");
    }
    drop(ours);
    drop(db);
    let _ = std::fs::remove_dir_all(d);
}

/// A replica's image taken beside its file and adopted (`adopt_side`, a
/// reseed's way too) lets go of the file it replaced in steps.
#[test]
fn an_adopted_image_lets_go_of_the_file_it_replaced_in_steps() {
    small_steps();
    let d = dir("adopted");
    let path = d.join("copy.fennec");
    let mut db = fennec_core::fs::open(&path).unwrap();
    seeded(&mut db);
    let image = {
        let mut p = Database::new();
        exec(&mut p, "create collection c (x int, body text)");
        exec(&mut p, "put c {x: 1, body: \"one\"}");
        p.snapshot()
    };
    let old = key(&path);
    let watch = ReleaseWatch::of(&std::fs::metadata(&path).unwrap());
    let mut side = SideFile::create(&db.image_side().unwrap()).unwrap();
    ImageOut::write(&mut side, &image).unwrap();
    side.sync().unwrap();
    let fresh = Database::from_side(&mut side, db.is_mapped()).unwrap();
    db.adopt_side(fresh, side).unwrap();
    assert_ne!(key(&path), old);
    if let Some(w) = watch {
        assert!(w.handed(), "the adoption handed the old file over");
        until("the old file let go of", || w.released().is_some());
        let (stepped, _) = w.released().unwrap();
        assert!(stepped > 4 || !steps_in(&d), "{stepped} steps");
    }
    drop(db);
    let _ = std::fs::remove_dir_all(d);
}
