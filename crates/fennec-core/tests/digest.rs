//! A database's digest (`Database::digest`): each collection's rows and the
//! wrapping sum of a hash of each row's id and document. Two copies of one
//! history answer alike however they came to hold their rows -- written
//! in another order, compacted, restored from an image, applied by a
//! replica -- and otherwise wherever one row is not the other's.

use fennec_core::engine::Digest;
use fennec_core::prelude::*;
use std::sync::{Arc, Mutex};

fn exec(db: &mut Database, sql: &str) {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), &[])
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn digest(db: &Database) -> Vec<(String, Digest)> {
    db.digest().expect("digest")
}

/// The digest of `collection` alone.
fn of(db: &Database, collection: &str) -> Digest {
    let all = digest(db);
    all.into_iter()
        .find_map(|(c, d)| (c == collection).then_some(d))
        .expect("the collection")
}

const NOTES: &str = "create collection notes (title text, n int, gone text, tags [text])";

/// Row `i` of the notes.
fn note(i: u64) -> String {
    format!(r#"{{id: {i}, title: "t{i}", n: {i}, gone: "g{i}", tags: ["a", "b{i}"]}}"#)
}

/// A database holding the notes `ids`, each put by a statement of its own.
fn notes(ids: impl IntoIterator<Item = u64>) -> Database {
    let mut db = Database::new();
    exec(&mut db, NOTES);
    for i in ids {
        exec(&mut db, &format!("put notes {}", note(i)));
    }
    db
}

#[test]
fn the_same_rows_written_in_another_order_sum_alike() {
    let ascending = notes(1..=40);
    // Backwards, in one statement, a row written over and one put and
    // taken out on the way.
    let mut db = Database::new();
    exec(&mut db, NOTES);
    exec(&mut db, r#"put notes {id: 7, title: "before", n: 0}"#);
    exec(&mut db, r#"put notes {id: 41, title: "gone"}"#);
    let all: Vec<String> = (1..=40).rev().map(note).collect();
    exec(&mut db, &format!("put notes [{}]", all.join(", ")));
    exec(&mut db, "del notes where id = 41");
    assert_ne!(db.change_seq(), ascending.change_seq());
    assert_eq!(digest(&db), digest(&ascending));
    assert_eq!(of(&db, "notes").rows, 40);
}

/// A file in memory that keeps the records it was handed, as a primary's
/// feed passes them on.
#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Vec<u8>>>);

impl Sink for Tap {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// A primary, its replica, the primary compacted, an image of it restored
/// and opened from a file: one digest. The compact takes the dropped
/// field's values out of the primary's documents and the replica keeps
/// them, so their stored bytes differ for the one document -- what the
/// digest hashes is the document as a write lays it out now.
#[test]
fn a_replica_a_compact_and_a_restore_hold_what_their_primary_holds() {
    let tap = Tap::default();
    let mut primary = Database::with_sink(Box::new(tap.clone()));
    exec(&mut primary, NOTES);
    exec(&mut primary, "create collection empty (x int)");
    let all: Vec<String> = (1..=30).map(note).collect();
    exec(&mut primary, &format!("put notes [{}]", all.join(", ")));
    exec(&mut primary, r#"set notes {title: "set"} where n < 5"#);
    exec(&mut primary, "del notes where n > 25");
    // `gone` dropped with a field after it, and `more` added after rows
    // were written: their payloads end before it.
    exec(&mut primary, "alter collection notes drop field gone");
    exec(&mut primary, "alter collection notes add field more int");
    exec(
        &mut primary,
        r#"put notes {id: 31, title: "after", n: 31, more: 1}"#,
    );
    let held = digest(&primary);
    assert_eq!(held.len(), 2);
    assert_eq!(of(&primary, "notes").rows, 26);
    assert_eq!(of(&primary, "empty"), Digest::default());

    let mut replica = Database::new();
    replica.follow(vec![(7, 0)]).unwrap();
    let records = tap.0.lock().unwrap().clone();
    replica.apply(&records).unwrap();
    assert_eq!(replica.change_seq(), primary.change_seq());
    assert_eq!(digest(&replica), held);

    // The compact takes `gone`'s value out of row 1's document, which the
    // replica holds as it was written.
    let raw = |db: &Database| {
        let c = db.collection("notes").unwrap();
        c.store.raw(1).unwrap().unwrap().to_vec()
    };
    let before = raw(&primary);
    exec(&mut primary, "compact");
    assert_ne!(raw(&primary), before);
    assert_eq!(raw(&replica), before);
    assert_eq!(digest(&primary), held);

    // An image of it -- a backup, a move's install -- restored.
    let image = primary.snapshot();
    let mut restored = Database::new();
    restored.load(&image).unwrap();
    assert_eq!(digest(&restored), held);
    #[cfg(feature = "std-fs")]
    {
        let dir = std::env::temp_dir().join(format!("fennec-digest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("restored.fennec");
        std::fs::write(&path, &image).unwrap();
        let opened = fennec_core::fs::open(&path).unwrap();
        assert_eq!(digest(&opened), held);
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Asked of a pin, as a server asks it: what the database held at the
    // pin, whatever lands after it.
    let pin = primary.pin_digest();
    exec(&mut primary, r#"put notes {id: 32, title: "later"}"#);
    assert_eq!(pin.change_seq() + 1, primary.change_seq());
    assert_eq!(pin.digest().unwrap(), held);
    assert_ne!(digest(&primary), held);
}

/// One byte of one document, a row missing, a row there twice under
/// another id, and two rows' documents swapped between their ids: each a
/// digest of its own.
#[test]
fn a_row_that_is_not_the_others_is_told() {
    let held = of(&notes(1..=5), "notes");

    let mut byte = notes(1..=5);
    exec(&mut byte, r#"set notes {title: "t4"} where id = 3"#);
    assert_eq!(of(&byte, "notes").rows, held.rows);
    assert_ne!(of(&byte, "notes"), held);

    let missing = notes([1, 2, 4, 5]);
    assert_ne!(of(&missing, "notes").sum, held.sum);

    let mut twice = notes(1..=5);
    exec(
        &mut twice,
        r#"put notes {id: 6, title: "t3", n: 3, gone: "g3", tags: ["a", "b3"]}"#,
    );
    assert_ne!(of(&twice, "notes").sum, held.sum);

    // Rows 2 and 3 hold each other's documents: the same documents, the
    // same rows -- told by the ids hashed with them.
    let mut swapped = notes([1, 4, 5]);
    exec(
        &mut swapped,
        r#"put notes [{id: 2, title: "t3", n: 3, gone: "g3", tags: ["a", "b3"]},
                      {id: 3, title: "t2", n: 2, gone: "g2", tags: ["a", "b2"]}]"#,
    );
    assert_eq!(of(&swapped, "notes").rows, held.rows);
    assert_ne!(of(&swapped, "notes").sum, held.sum);
}

/// A collection's digest is the wrapping sum of its rows' hashes: the
/// rows split between two collections sum to the whole's. What makes the
/// digest a multiset's -- a row there twice is counted twice, never
/// cancelled -- and what a digest kept up to date at each write would
/// add a row's hash to and take an old row's out of.
#[test]
fn a_collections_digest_is_the_sum_of_its_rows() {
    let mut db = Database::new();
    for c in ["whole", "low", "high"] {
        exec(&mut db, &NOTES.replace("notes", c));
    }
    for i in 1..=9 {
        exec(&mut db, &format!("put whole {}", note(i)));
        let half = if i < 5 { "low" } else { "high" };
        exec(&mut db, &format!("put {half} {}", note(i)));
    }
    let (whole, low, high) = (of(&db, "whole"), of(&db, "low"), of(&db, "high"));
    assert_eq!(whole.rows, low.rows + high.rows);
    assert_eq!(whole.sum, low.sum.wrapping_add(high.sum));
}
