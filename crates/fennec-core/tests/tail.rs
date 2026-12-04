//! A file's writes after its image, read back by a walk of the file's own
//! (`engine::tail_find`, `tail_find_from`, `tail_read`): what a reopened
//! primary sends a replica behind it, and its `/_changes`, from the file
//! (fennec-http's `FileTail`).

use fennec_core::engine::{tail_find, tail_find_from, tail_read, TailAt};
use fennec_core::prelude::*;
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-tail-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(db: &mut Database, sql: &str) {
    db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
}

fn block(db: &mut Database, sqls: &[String]) {
    let s: Vec<Statement> = sqls
        .iter()
        .map(|q| fennec_ql::parse_one(q).unwrap())
        .collect();
    let b: Vec<(&Statement, &[Value])> = s.iter().map(|s| (s, &[][..])).collect();
    db.execute_block(&b).unwrap();
}

fn notes(from: usize, n: usize, len: usize) -> String {
    let docs: Vec<String> = (from..from + n)
        .map(|i| format!("{{title: \"{}\", n: {i}}}", "x".repeat(len)))
        .collect();
    format!("put notes [{}]", docs.join(", "))
}

/// A file of an image and, after it, statements' writes, a block across
/// two collections and a block that spilled into the file as it was built:
/// its bytes, the image's last write and the file's.
fn file_with_a_tail(name: &str) -> (Vec<u8>, u64, u64) {
    let d = dir(name);
    let p = d.join("db.fennec");
    let mut db = fennec_core::fs::open(&p).unwrap();
    run(&mut db, "create collection notes (title text, n int)");
    run(&mut db, "create collection tags (t text)");
    run(&mut db, &notes(0, 3, 10));
    db.checkpoint().unwrap();
    let image = db.change_seq();
    run(&mut db, "put notes {title: \"one\", n: 100}");
    run(&mut db, &notes(10, 4, 20));
    block(
        &mut db,
        &[notes(20, 2, 30), "put tags {t: \"a\"}".to_string()],
    );
    db.set_spill(2048);
    block(&mut db, &[notes(30, 2, 3000), notes(40, 2, 3000)]);
    run(&mut db, "del notes where n = 100");
    db.sync().unwrap();
    let last = db.change_seq();
    drop(db);
    let bytes = std::fs::read(&p).unwrap();
    let _ = std::fs::remove_dir_all(&d);
    (bytes, image, last)
}

/// Where the image ends: past its counter header and the body it names.
fn image_end(bytes: &[u8]) -> usize {
    assert_eq!(bytes[8], 6, "a file with an image's counter header");
    let len = u64::from_le_bytes(bytes[17..25].try_into().unwrap()) as usize;
    8 + 17 + len
}

/// Every record after the image, from `at`: each one's last write.
fn lasts_from(bytes: &[u8], mut at: TailAt) -> Vec<u64> {
    let mut lasts = Vec::new();
    loop {
        let before = lasts.len();
        tail_read(
            bytes,
            &mut at,
            u64::MAX,
            0,
            &mut |_| true,
            &mut Vec::new(),
            &mut lasts,
        )
        .unwrap();
        if lasts.len() == before {
            return lasts;
        }
    }
}

#[test]
fn every_write_after_the_image_is_found_where_its_record_begins() {
    let (bytes, image, last) = file_with_a_tail("found");
    for next in 0..=image {
        assert_eq!(
            tail_find(&bytes, next).unwrap(),
            None,
            "{next} is the image's"
        );
    }
    let all = lasts_from(&bytes, tail_find(&bytes, image + 1).unwrap().unwrap());
    assert_eq!(all.last(), Some(&last));
    assert!(all.windows(2).all(|w| w[0] < w[1]), "{all:?}");
    // A statement's writes are one record, a block's too, the one that
    // spilled among them: read whole, never from inside.
    assert!(all.len() < (last - image) as usize, "{all:?}");
    for next in image + 1..=last {
        let at = tail_find(&bytes, next).unwrap().unwrap();
        assert!(at.seq < next && (at.seq == image || all.contains(&at.seq)));
        let first = lasts_from(&bytes, at)[0];
        assert!(
            first >= next,
            "{next}: the record from {at:?} ends at {first}"
        );
    }
    assert_eq!(tail_find(&bytes, last + 1).unwrap(), None);
}

/// A walk from a place an earlier walk reached reads nothing before it: a
/// page of `/_changes` behind the ring goes on from where the last ended.
#[test]
fn a_walk_from_a_place_reads_nothing_before_it() {
    let (bytes, image, last) = file_with_a_tail("from");
    let mid = image + 3;
    let place = tail_find(&bytes, mid).unwrap().unwrap();
    assert!(place.pos > image_end(&bytes));
    // What lies between the image and the place, gone to garbage: a walk
    // from the image's end refuses it, one from the place never reads it.
    let mut torn = bytes.clone();
    torn[image_end(&bytes)..place.pos].fill(0xEE);
    assert!(tail_find(&torn, last).is_err());
    for next in mid..=last {
        assert_eq!(
            tail_find_from(&torn, Some(place), next).unwrap(),
            tail_find(&bytes, next).unwrap(),
            "{next}"
        );
    }
    // A place at or past the write asked for, or none: from the image.
    assert_eq!(
        tail_find_from(&bytes, Some(place), place.seq).unwrap(),
        tail_find(&bytes, place.seq).unwrap()
    );
    assert_eq!(
        tail_find_from(&bytes, None, last).unwrap(),
        tail_find(&bytes, last).unwrap()
    );
}

/// A block that spilled lands as a record naming its spills: read from the
/// file, it is the one block record the feed held, holding every write.
#[test]
fn a_spilled_block_is_read_back_as_one_record() {
    let (bytes, image, _) = file_with_a_tail("spilled");
    let mut at = tail_find(&bytes, image + 1).unwrap().unwrap();
    let (mut out, mut lasts) = (Vec::new(), Vec::new());
    tail_read(
        &bytes,
        &mut at,
        u64::MAX,
        usize::MAX,
        &mut |_| true,
        &mut out,
        &mut lasts,
    )
    .unwrap();
    // The records as the feed held them apply to a copy of the image as a
    // replica applies them, to the file's own writes.
    let mut copy = Database::new();
    copy.load(&bytes[..image_end(&bytes)]).unwrap();
    assert_eq!(copy.change_seq(), image);
    let mut full = Database::new();
    full.load(&bytes).unwrap();
    copy.apply(&out).unwrap();
    assert_eq!(copy.change_seq(), full.change_seq());
    let q = fennec_ql::parse_one("get notes count").unwrap();
    let count = |db: &Database| match db.query(&q, &[]).unwrap() {
        Response::Rows(r) => r.rows[0].values[0].clone(),
        _ => panic!("count"),
    };
    assert_eq!(count(&copy), count(&full));
}
