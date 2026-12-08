//! Records no write makes -- a damaged or hostile file's, or a primary's
//! record a replica is handed -- made here by hand, and refused as
//! `Error::Corrupt` where a file is opened and read and where a replica
//! applies them, the process whole.
//!
//! A value read off the bytes nests no deeper than a json value may be
//! written (`codec::MAX_DEPTH`, 64 levels). No write makes one deeper, so a
//! record holding 100 000 nested lists, 200 KB, is refused naming the
//! limit, never decoded a level at a time until the stack ran out, which
//! took the process down with it. And no write puts document 0.

use fennec_core::codec::{get_uvarint, put_uvarint, TAG_LIST, TAG_NULL};
use fennec_core::prelude::*;
use std::sync::{Arc, Mutex};

const LEVELS: usize = 100_000;
const REC_DATA: u8 = 3;
const REC_SEQ: u8 = 6;
const REC_NEXTID: u8 = 7;
const REC_BLOCK: u8 = 9;
const REC_SPILL: u8 = 10;
const REC_LAND: u8 = 11;
const DEEP: &str = "a value nests more than 64 levels deep";

/// Every record a database appends, in order.
#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<Vec<u8>>>>);

impl Sink for Records {
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

fn exec(db: &mut Database, sql: &str) {
    db.execute(&fennec_ql::parse_one(sql).unwrap())
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn query(db: &Database, sql: &str) -> Result<Response> {
    db.query(&fennec_ql::parse_one(sql).unwrap(), &[])
}

fn deep_refusal<T: std::fmt::Debug>(r: Result<T>) {
    match r {
        Err(Error::Corrupt(m)) => assert_eq!(m, DEEP),
        other => panic!("{other:?}"),
    }
}

/// A document of a collection whose first field is `meta json`: `meta`
/// `levels` lists deep, then `rest` -- the fields after it, as written.
fn payload(levels: usize, rest: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(levels * 2 + 1 + rest.len());
    for _ in 0..levels {
        p.extend_from_slice(&[TAG_LIST, 1]);
    }
    p.push(TAG_NULL);
    p.extend_from_slice(rest);
    p
}

/// A data record of collection `cid` putting `payload` as document `id`.
fn put_record(cid: u32, id: u64, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![fennec_core::store::OP_PUT];
    put_uvarint(&mut body, id);
    put_uvarint(&mut body, payload.len() as u64);
    body.extend_from_slice(payload);
    fennec_core::engine::record(REC_DATA, cid, &body)
}

/// The records a primary writes for `schema` and one row of it, and the
/// collection's id, read off the row's data record: `[kind][cid][len]`.
fn made(schema: &str, row: &str) -> (Vec<Vec<u8>>, u32) {
    let sink = Records::default();
    let mut db = Database::with_sink(Box::new(sink.clone()));
    exec(&mut db, schema);
    let before = sink.0.lock().unwrap().len();
    exec(&mut db, row);
    let records = sink.0.lock().unwrap().clone();
    let data = records[before..]
        .iter()
        .find(|r| fennec_core::engine::record_body(r, REC_DATA).is_some())
        .expect("the row's data record");
    let cid = get_uvarint(data, &mut 1).unwrap() as u32;
    (records[..before].to_vec(), cid)
}

/// A file of `records` after an image's head holding change counter
/// `counter`, and nothing in the image: every record is a write after it.
fn counted(counter: u64, records: &[Vec<u8>]) -> Vec<u8> {
    let mut head = vec![REC_SEQ];
    head.extend_from_slice(&counter.to_le_bytes());
    head.extend_from_slice(&0u64.to_le_bytes());
    let mut all = vec![head];
    all.extend(records.iter().cloned());
    file(&all)
}

/// What an open says of a counter that leaves the next write no number.
const NO_NUMBER: &str = "the change counter leaves no number for the next write";

/// What a write is told that would leave the counter at `u64::MAX`.
const SPENT: &str = "the change counter has no number left for these writes";

/// A change counter read off a file's head, which the writes after the
/// image add to, refused where it leaves the next write no change number:
/// near `u64::MAX` the sum wrapped -- the open went on from a counter of 0,
/// below every number the file gave, and a replica or a cursor past it read
/// nothing new -- and at it the next write's wrapped. The largest counter
/// that leaves one reads.
#[test]
fn a_change_counter_leaving_no_number_is_refused_where_a_file_is_opened() {
    let (create, cid) = made("create collection c (n int)", "put c {n: 1}");
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(7));
    // Two writes after the head: the create and a put.
    let mut records = create.clone();
    records.push(put_record(cid, 1, &n));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-seq-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("counted.fennec");
    for counter in [u64::MAX - 1, u64::MAX - 2, u64::MAX] {
        let bytes = counted(counter, &records);
        match Database::new().load(&bytes) {
            Err(Error::Corrupt(m)) => assert_eq!(m, NO_NUMBER),
            other => panic!("{counter}: {:?}", other.map(|_| ())),
        }
        std::fs::write(&path, &bytes).unwrap();
        match fennec_core::fs::open(&path) {
            Err(Error::Corrupt(m)) => assert_eq!(m, NO_NUMBER),
            other => panic!("{counter}, mapped: {:?}", other.map(|_| ())),
        }
    }
    let bytes = counted(u64::MAX - 3, &records);
    let mut db = Database::new();
    db.load(&bytes).unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 1);
    std::fs::write(&path, &bytes).unwrap();
    let db = fennec_core::fs::open(&path).unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 1);
    let rows = query(&db, "get c").unwrap();
    assert_eq!(rows.rows().map(|r| r.rows.len()), Some(1), "{rows:?}");
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A write whose change number would reach `u64::MAX` is refused before
/// any of it reaches the file, so no write leaves a file the open above
/// refuses: the counter stops at `u64::MAX - 1`, which opens. Unrefused,
/// a write took the counter to `u64::MAX` and the next open refused the
/// file the database had written, and the write after it overflowed the
/// counter -- a panic in a debug build, a counter of 0 in a release one.
/// A schema change is refused alike, the collection not made.
#[test]
fn a_write_leaving_the_counter_no_number_is_refused() {
    let (create, cid) = made("create collection c (n int)", "put c {n: 1}");
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(7));
    let mut records = create.clone();
    records.push(put_record(cid, 1, &n));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-spent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("spent.fennec");
    let run = |db: &mut Database, sql: &str| db.execute(&fennec_ql::parse_one(sql).unwrap());
    let count = |db: &Database| {
        let rows = query(db, "get c").unwrap();
        rows.rows().map(|r| r.rows.len()).unwrap()
    };
    // Two writes after the head: the database opens at `u64::MAX - 2`.
    std::fs::write(&path, counted(u64::MAX - 4, &records)).unwrap();
    let mut db = fennec_core::fs::open(&path).unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 2);
    run(&mut db, "put c {n: 2}").unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 1);
    for sql in ["put c {n: 3}", "put c [{n: 3}, {n: 4}]", "put c {n: 3}"] {
        match run(&mut db, sql) {
            Err(Error::Query(m)) => assert_eq!(m, SPENT, "{sql}"),
            other => panic!("{sql}: {other:?}"),
        }
        assert_eq!(db.change_seq(), u64::MAX - 1, "{sql}");
        assert_eq!(count(&db), 2, "{sql}");
    }
    drop(db);
    // The file the writes left opens, as the last of them left it.
    let mut db = fennec_core::fs::open(&path).unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 1);
    assert_eq!(count(&db), 2);
    match run(&mut db, "create collection d (n int)") {
        Err(Error::Query(m)) => assert_eq!(m, SPENT),
        other => panic!("create: {other:?}"),
    }
    assert!(matches!(query(&db, "get d"), Err(Error::NotFound(_))));
    assert_eq!(db.change_seq(), u64::MAX - 1);
    drop(db);
    let db = fennec_core::fs::open(&path).unwrap();
    assert_eq!(db.change_seq(), u64::MAX - 1);
    assert_eq!(count(&db), 2);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn file(records: &[Vec<u8>]) -> Vec<u8> {
    let mut f = fennec_core::engine::MAGIC.to_vec();
    for r in records {
        f.extend_from_slice(r);
    }
    f
}

/// Where the body of the record at the front of `record` starts, past its
/// kind, collection id and length, checked or not.
fn body_at(record: &[u8]) -> usize {
    let mut p = 1;
    get_uvarint(record, &mut p).unwrap();
    get_uvarint(record, &mut p).unwrap();
    p
}

/// A record as a block, a spill or a land holds it: plain, no claim and no
/// sum.
fn inner(kind: u8, cid: u32, body: &[u8]) -> Vec<u8> {
    let mut r = vec![kind];
    put_uvarint(&mut r, cid as u64);
    put_uvarint(&mut r, body.len() as u64);
    r.extend_from_slice(body);
    r
}

#[test]
fn a_record_nesting_past_the_limit_is_refused_where_a_file_is_opened() {
    let (create, cid) = made(
        "create collection d (meta json, n int)",
        "put d {meta: 'x', n: 1}",
    );
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(7));
    let mut records = create.clone();
    records.push(put_record(cid, 1, &payload(LEVELS, &n)));
    // Within the limit, the same file reads.
    let mut fine = create.clone();
    fine.push(put_record(cid, 1, &payload(64, &n)));

    let dir = std::env::temp_dir().join(format!("fennecdb-damage-deep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in [("deep", file(&records)), ("fine", file(&fine))] {
        let path = dir.join(format!("{name}.fennec"));
        std::fs::write(&path, &bytes).unwrap();
        // An open reads no document (docs/design/indexes.md#lazy-indexes);
        // what reads it whole or past it meets the limit.
        let db = fennec_core::fs::open(&path).unwrap();
        let mut memory = Database::new();
        memory.load(&bytes).unwrap();
        for db in [&db, &memory] {
            let reads = [
                "get d",
                "get d select n",
                "get d where n = 7",
                "get d where meta = 1",
            ];
            for sql in reads {
                match name {
                    "deep" => deep_refusal(query(db, sql)),
                    _ => assert!(query(db, sql).is_ok(), "{sql}"),
                }
            }
        }
        drop(db);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A vector index is linked at the open, each document's vector read past
/// the fields before it: there the open itself meets the limit.
#[test]
fn an_open_reading_past_a_value_nesting_past_the_limit_is_refused() {
    let (create, cid) = made(
        "create collection w (meta json, v vector<2> @hnsw)",
        "put w {meta: 'x', v: [1, 2]}",
    );
    let mut v = Vec::new();
    fennec_core::codec::encode_value(&mut v, &Value::Vector(vec![1.0, 2.0]));
    let mut records = create;
    records.push(put_record(cid, 1, &payload(LEVELS, &v)));
    deep_refusal(Database::new().load(&file(&records)));
}

#[test]
fn a_primarys_record_nesting_past_the_limit_is_refused_by_its_replica() {
    let (create, cid) = made("create collection d (meta json)", "put d {meta: 'x'}");
    let mut replica = Database::new();
    replica.apply(&create.concat()).unwrap();
    deep_refusal(replica.apply(&put_record(cid, 1, &payload(LEVELS, &[]))));
    // Put back whole, and the replica goes on: the row within the limit
    // lands and reads.
    let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
    assert_eq!(rows(&replica), 0);
    replica
        .apply(&put_record(cid, 1, &payload(64, &[])))
        .unwrap();
    assert_eq!(rows(&replica), 1);
}

/// A frame running past the data record holding it is damage, refused
/// where a file is opened, read into memory or mapped as a server maps it,
/// and where a replica applies the record: a record reaches the replay
/// whole by its length, and by its sum, so a crash's torn tail is the
/// record the open's walk cuts, never a frame inside one. Stopped there as
/// at a torn tail, the frames after it vanished with no word -- the open
/// answered every row but them. A length near 2^64 is one such: added
/// unchecked, it wrapped past the test and the frame was sliced backwards,
/// a panic (the fuzzer's `image` target found it).
#[test]
fn a_frame_running_past_its_record_is_refused_where_a_file_is_opened_and_applied() {
    let (create, cid) = made("create collection d (n int)", "put d {n: 1}");
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(1));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-len-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
    for (i, len) in [u64::MAX - 1, n.len() as u64 + 1].into_iter().enumerate() {
        // A whole put before it in the record, and one after: neither is
        // taken.
        let mut body = Vec::new();
        for (id, len) in [(1, n.len() as u64), (2, len)] {
            body.push(fennec_core::store::OP_PUT);
            put_uvarint(&mut body, id);
            put_uvarint(&mut body, len);
            body.extend_from_slice(&n);
        }
        let mut records = create.clone();
        records.push(fennec_core::engine::record(REC_DATA, cid, &body));
        let refused = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => assert_eq!(m, "a write record cut short", "{len}"),
            other => panic!("{len}: {other:?}"),
        };
        refused(Database::new().load(&file(&records)).map(|_| ()));
        let path = dir.join(format!("{i}.fennec"));
        std::fs::write(&path, file(&records)).unwrap();
        refused(fennec_core::fs::open(&path).map(|_| ()));

        let mut replica = Database::new();
        replica.apply(&create.concat()).unwrap();
        refused(replica.apply(&records[create.len()]).map(|_| ()));
        assert_eq!(rows(&replica), 0);

        // The same record cut short by the file's end is a torn tail: the
        // open cuts it, and answers the rows before it.
        let mut torn = file(&records[..create.len()]);
        torn.extend_from_slice(&put_record(cid, 3, &n));
        let whole = torn.len();
        let last = &records[create.len()];
        torn.extend_from_slice(&last[..last.len() - 1]);
        let mut memory = Database::new();
        assert_eq!(memory.load(&torn).unwrap(), whole);
        assert_eq!(rows(&memory), 1);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A frame whose op is neither a put (1) nor a del (2) -- a later
/// version's, or damage the replay reads unchecked -- is refused by its
/// byte and its place in the file wherever the file holds it: a data record
/// of its own, a block's, a spill's and a land's, each replayed from where
/// its bytes lie (`load_from`'s `at`, `load_block`'s inner records), read
/// into memory and mapped. A replica refuses it before it lands, the block
/// put back whole, and a mapped database handed an image walks it where
/// its file then holds it (`repoint_at`). Replayed as a frame that changed
/// nothing, as every release through 0.2.0 did, it left the version before
/// it counted dead with the index still pointing at it, and the next
/// compact dropped the frame with no word.
#[test]
fn a_frame_of_an_op_neither_a_put_nor_a_del_is_refused_where_a_file_is_opened_and_applied() {
    let (create, cid) = made("create collection d (n int)", "put d {n: 1}");
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(1));
    // A whole put of document 1, then a frame of op 3 over it, `third` bytes
    // into the record.
    let (mut body, mut third) = (Vec::new(), 0);
    for op in [fennec_core::store::OP_PUT, 3] {
        third = body.len();
        body.push(op);
        put_uvarint(&mut body, 1);
        put_uvarint(&mut body, n.len() as u64);
        body.extend_from_slice(&n);
    }
    // Where the records after the create start in the file, and where the
    // frame starts in the data record a block, a spill or a land holds.
    let from = file(&create).len();
    let data = inner(REC_DATA, cid, &body);
    let in_data = body_at(&data) + third;
    let alone = fennec_core::engine::record(REC_DATA, cid, &body);
    let block = fennec_core::engine::record(REC_BLOCK, 0, &data);
    let spill = fennec_core::engine::record(REC_SPILL, 0, &data);
    let mut named = Vec::new();
    for v in [1, from + body_at(&spill), data.len()] {
        put_uvarint(&mut named, v as u64);
    }
    let land = fennec_core::engine::record(REC_LAND, 0, &named);
    let landed = fennec_core::engine::record(REC_LAND, 0, &[&[0u8][..], &data[..]].concat());
    // Each way: the records after the create, where in them the frame
    // starts, and the record a primary's feed sends of them.
    let ways = [
        (
            "a data record",
            vec![alone.clone()],
            body_at(&alone) + third,
            alone.clone(),
        ),
        (
            "a block",
            vec![block.clone()],
            body_at(&block) + in_data,
            block,
        ),
        (
            "a spill",
            vec![spill.clone(), land.clone()],
            body_at(&spill) + in_data,
            fennec_core::engine::landed_block(&[&data], &land).unwrap(),
        ),
        (
            "a land",
            vec![landed.clone()],
            body_at(&landed) + 1 + in_data,
            fennec_core::engine::landed_block(&[], &landed).unwrap(),
        ),
    ];
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-op-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
    for (i, (what, records, at, fed)) in ways.iter().enumerate() {
        let said = format!("unknown write op 3 at {}", from + at);
        let refused = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => assert_eq!(m, said, "{what}"),
            other => panic!("{what}: {other:?}"),
        };
        let bytes = file(&[&create[..], &records[..]].concat());
        refused(Database::new().load(&bytes).map(drop));
        let path = dir.join(format!("{i}.fennec"));
        std::fs::write(&path, &bytes).unwrap();
        refused(fennec_core::fs::open(&path).map(drop));

        let mut replica = Database::new();
        replica.apply(&create.concat()).unwrap();
        match replica.apply(fed) {
            Err(Error::Corrupt(m)) => {
                assert_eq!(m, "a write op 3 is neither a put nor a del", "{what}")
            }
            other => panic!("{what}: {other:?}"),
        }
        assert_eq!(rows(&replica), 0, "{what}");
    }

    // A mapped database handed an image to adopt walks it once it is its
    // file, no places coming with it (`repoint_at`): handed one other than
    // the image its new contents were loaded from, which no caller does,
    // the walk meets the frame where the file holds it.
    let path = dir.join("adopt.fennec");
    std::fs::write(&path, file(&create)).unwrap();
    let mut db = fennec_core::fs::open(&path).unwrap();
    if db.is_mapped() {
        let mut fresh = Database::new();
        fresh.load(&file(&create)).unwrap();
        match db.adopt(fresh, &file(&[&create[..], &[alone.clone()][..]].concat())) {
            Err(Error::Corrupt(m)) => assert_eq!(
                m,
                format!("unknown write op 3 at {}", from + body_at(&alone) + third)
            ),
            other => panic!("adopt: {other:?}"),
        }
    }
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An image's index of its data record, behind the id counter (kind 7), is
/// taken by a mapped open in the place of the walk where its first byte is a
/// mark this build knows, and reads no frame's op: reading each frame's head
/// is the cost it removes. A frame of op 3 there is served as the put its
/// entry says. A version that adds an op writes its images' index under a
/// mark of its own (crates/fennec-core/CLAUDE.md's file format), which
/// `Store::adopt_index` passes over: the open walks the record, mapped and
/// read-only, and the walk refuses the frame by its byte and its place.
/// Read into memory, the walk reads every op whatever the mark.
#[test]
fn an_image_index_under_a_mark_this_build_does_not_know_leaves_its_record_to_the_walk() {
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-mark-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("image.fennec");
    let mapped = {
        let mut db = fennec_core::fs::open(&path).unwrap();
        exec(&mut db, "create collection d (n int)");
        exec(&mut db, "put d {n: 1}");
        exec(&mut db, "put d {n: 2}");
        db.checkpoint().unwrap();
        db.is_mapped()
    };
    let image = std::fs::read(&path).unwrap();
    // The index's mark and the data record's first op, found by stepping
    // over each record's head past the change counter's, 17 bytes.
    let (mut mark, mut op) = (None, None);
    let mut at = fennec_core::engine::MAGIC.len() + 17;
    while at < image.len() {
        let mut p = at + 1;
        get_uvarint(&image, &mut p).unwrap();
        let len = get_uvarint(&image, &mut p).unwrap() as usize;
        if let Some(counter) = fennec_core::engine::record_body(&image[at..], REC_NEXTID) {
            let mut q = 0;
            get_uvarint(counter, &mut q).unwrap();
            mark = Some(p + q);
        }
        if fennec_core::engine::record_body(&image[at..], REC_DATA).is_some() {
            op = op.or(Some(p));
        }
        at = p + len;
    }
    let (mark, op) = (mark.expect("an index"), op.expect("a data record"));
    assert_eq!(image[mark], fennec_core::store::FRAMES_SPLIT);
    assert_eq!(image[op], fennec_core::store::OP_PUT);
    // Each byte at `at` made 3, its record summed again: whole, so what it
    // holds is read rather than cut as torn.
    let damaged = |at: &[usize]| {
        let mut f = image.clone();
        for &a in at {
            f[a] = 3;
            assert!(fennec_core::engine::resum(&mut f, a));
        }
        std::fs::write(&path, &f).unwrap();
        f
    };
    let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
    let said = format!("unknown write op 3 at {op}");
    let refused = |r: Result<()>, how: &str| match r {
        Err(Error::Corrupt(m)) => assert_eq!(m, said, "{how}"),
        other => panic!("{how}: {other:?}"),
    };

    let op3 = damaged(&[op]);
    match mapped {
        true => assert_eq!(rows(&fennec_core::fs::open(&path).unwrap()), 2),
        false => refused(fennec_core::fs::open(&path).map(drop), "not mapped"),
    }
    refused(
        fennec_core::fs::open_in_memory(&path).map(drop),
        "in memory",
    );
    refused(Database::new().load(&op3).map(drop), "loaded");

    damaged(&[mark]);
    assert_eq!(rows(&fennec_core::fs::open(&path).unwrap()), 2);
    damaged(&[mark, op]);
    refused(fennec_core::fs::open(&path).map(drop), "mapped");
    refused(
        fennec_core::fs::open_read_only(&path).map(drop),
        "read-only",
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What counts a record's writes -- a replica's feed, an archive's
/// (`engine::writes_in`) -- holds a frame's length to its record as the
/// replay does: added, a length near 2^64 wrapped back into the record in
/// a release build, its frames counted again, and overflowed in a debug
/// one.
#[test]
fn a_frame_running_past_its_record_is_refused_where_writes_are_counted() {
    let mut whole = vec![fennec_core::store::OP_PUT];
    put_uvarint(&mut whole, 1);
    put_uvarint(&mut whole, 1);
    whole.push(TAG_NULL);
    let count = |body: &[u8]| {
        fennec_core::engine::writes_in(&fennec_core::engine::record(REC_DATA, 1, body))
    };
    assert_eq!(count(&whole).unwrap(), 1);
    for len in [u64::MAX - 1, 1 << 63, 2] {
        let mut body = whole.clone();
        body.push(fennec_core::store::OP_PUT);
        put_uvarint(&mut body, 2);
        put_uvarint(&mut body, len);
        body.push(TAG_NULL);
        match count(&body) {
            Err(Error::Corrupt(m)) => assert_eq!(m, "a frame runs past its record", "{len}"),
            other => panic!("{len}: {other:?}"),
        }
    }
}

/// No write gives a document the id 0 (`allocate_id` starts at 1, and a
/// put naming 0 is given an id) or `u64::MAX` (past which the next id has
/// nowhere to go), so a frame putting either is damage. Taken, 0 went into
/// the id index's sparse map, and the dense array growing over it for the
/// next document indexed slot -1, a panic; `u64::MAX` overflowed the next
/// id, which a release build wrapped to 0 and gave the next write. At the
/// open of a file and at a replica's apply alike (the fuzzer's `image`
/// target found both, crates/fennec-fuzz).
#[test]
fn a_frame_putting_an_id_no_write_gives_is_refused_where_a_file_is_opened_and_applied() {
    let (create, cid) = made("create collection d (n int)", "put d {n: 1}");
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(1));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-ids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for id in [0, u64::MAX] {
        let refused = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => {
                assert_eq!(
                    m,
                    format!("a frame puts document {id}, an id no write gives")
                )
            }
            other => panic!("{id}: {other:?}"),
        };
        let mut records = create.clone();
        records.push(put_record(cid, id, &n));
        records.push(put_record(cid, 1, &n));

        // Read into memory, and mapped where a server opens its file.
        refused(Database::new().load(&file(&records)).map(|_| ()));
        let path = dir.join(format!("{id}.fennec"));
        std::fs::write(&path, file(&records)).unwrap();
        refused(fennec_core::fs::open(&path).map(|_| ()));

        // A replica refuses it before it changes anything, and goes on.
        let mut replica = Database::new();
        replica.apply(&create.concat()).unwrap();
        refused(replica.apply(&records[create.len()..].concat()).map(|_| ()));
        let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
        assert_eq!(rows(&replica), 0);
        replica.apply(&records[create.len() + 1]).unwrap();
        assert_eq!(rows(&replica), 1);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A record names its collection by an id a create gives: one below the
/// last `u32`. One past `u32` was read as its low bits -- another
/// collection's id -- and the last `u32` had an open's and a replica's
/// `cid + 1` overflow, a panic (the fuzzer's `image` target, whose inputs
/// are its seeds `collection-id-u32-max-*`): each is damage, refused where
/// a file is opened, read into memory and mapped, and where a replica
/// applies it. A file whose create took the id below the last opens, and
/// its next create is refused rather than given the last, which no open
/// would read; the file goes on taking writes.
#[test]
fn a_record_naming_a_collection_no_create_gives_is_refused_where_a_file_is_opened_and_applied() {
    const REC_CREATE: u8 = 1;
    let (create, cid) = made("create collection d (n int)", "put d {n: 1}");
    let schema = create
        .iter()
        .find_map(|r| fennec_core::engine::record_body(r, REC_CREATE))
        .expect("the create's record")
        .to_vec();
    // A head as a version before sums wrote it, its id as wide as asked.
    let plain = |kind: u8, cid: u64, body: &[u8]| {
        let mut r = vec![kind];
        put_uvarint(&mut r, cid);
        put_uvarint(&mut r, body.len() as u64);
        r.extend_from_slice(body);
        r
    };
    let mut n = Vec::new();
    fennec_core::codec::encode_value(&mut n, &Value::Int(1));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-cids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for bad in [u32::MAX as u64, (1 << 32) + cid as u64, u64::MAX] {
        let refused = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => {
                assert_eq!(
                    m,
                    format!("a record names collection {bad}, an id no create gives")
                )
            }
            other => panic!("{bad}: {other:?}"),
        };
        let records = vec![plain(REC_CREATE, bad, &schema)];
        refused(Database::new().load(&file(&records)).map(|_| ()));
        let path = dir.join(format!("{bad}.fennec"));
        std::fs::write(&path, file(&records)).unwrap();
        refused(fennec_core::fs::open(&path).map(|_| ()));
        let mut replica = Database::new();
        refused(replica.apply(&records[0]).map(|_| ()));
        assert!(replica.collection_names().is_empty());
    }
    std::fs::remove_dir_all(&dir).unwrap();

    let last = u32::MAX - 1;
    let records = vec![
        fennec_core::engine::record(REC_CREATE, last, &schema),
        put_record(last, 1, &n),
    ];
    let rows = |db: &Database| query(db, "get d").unwrap().rows().unwrap().rows.len();
    let mut db = Database::new();
    db.load(&file(&records)).unwrap();
    let mut replica = Database::new();
    replica.apply(&records.concat()).unwrap();
    for db in [&db, &replica] {
        assert_eq!(rows(db), 1);
    }
    let refused = db.execute(&fennec_ql::parse_one("create collection e (n int)").unwrap());
    assert!(
        matches!(&refused, Err(Error::Query(m)) if m.starts_with("no collection id is left")),
        "{refused:?}"
    );
    exec(&mut db, "put d {n: 2}");
    assert_eq!(rows(&db), 2);
}

/// A schema read off the bytes holds its numbers to the ranges the
/// language reads them in (`Parser::int_in`): an `@hnsw` whose `m` is past
/// 32 767, or a dimension past 10^9 or of none, is damage, refused naming
/// the field and its range where a file is opened -- read into memory and
/// mapped -- and where a replica applies the record, before a document is
/// read. Read as written, a file of a few dozen bytes declaring `m` = 2^40
/// and holding one vector had the open's index ask for 2^41 links a node,
/// and the process was killed. No `create` makes such a field --
/// `Schema::new` asks the decoder's own test (`schema::out_of_range`), a
/// list's dimension too, and a create asks it again of a schema built past
/// `Schema::new` (`Schema::readable`) -- so one a version before made is
/// refused alike, a list of vectors past the range among them, which
/// `Schema::new` and SQL's `vector(1000000001)[]` took until the check
/// held a list's dimension as the decoder does: fennecdb is alpha.
#[test]
fn a_schema_past_the_languages_ranges_is_refused_where_a_file_is_opened_and_applied() {
    let hnsw = |dim: usize, m: usize| {
        let spec = VectorIndexSpec {
            m,
            ..VectorIndexSpec::default()
        };
        Field::new("v", DataType::Vector(dim, VecPrec::F32)).indexed(IndexKind::Vector(spec))
    };
    let dims = "`v`: a vector's dimension is 1 to 1000000000, not";
    let ms = "`v`: @hnsw's `m` is 2 to 32767, not";
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-ranges-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (i, (field, says)) in [
        (hnsw(2, 1 << 40), format!("{ms} 1099511627776")),
        (hnsw(2, 32_768), format!("{ms} 32768")),
        (hnsw(2, 1), format!("{ms} 1")),
        (hnsw(1 << 40, 16), format!("{dims} 1099511627776")),
        (
            Field::new("v", DataType::Vector(1_000_000_001, VecPrec::F16)),
            format!("{dims} 1000000001"),
        ),
        (
            Field::new("v", DataType::Sparse(1 << 40)),
            format!("{dims} 1099511627776"),
        ),
        (
            Field::new(
                "v",
                DataType::List(Box::new(DataType::Vector(0, VecPrec::F32))),
            ),
            format!("{dims} 0"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        // Made as no `create` makes it -- `Schema::new` refuses the field,
        // with the words the open refuses it with, and so does a create of
        // a schema it was pushed into past `Schema::new` -- and as a crafted
        // file or a version before holds it: the create's record by hand.
        let written = Schema::new("w", vec![Field::new("n", DataType::Int), field.clone()]);
        match written {
            Err(Error::Type(m)) => assert_eq!(m, says),
            other => panic!("{says}: written {:?}", other.map(|_| ())),
        }
        let mut schema = Schema::new("w", vec![Field::new("n", DataType::Int)]).unwrap();
        schema.fields.push(field);
        let mut db = Database::new();
        match db.execute(&Statement::CreateCollection {
            schema: schema.clone(),
            if_not_exists: false,
        }) {
            Err(Error::Type(m)) => assert_eq!(m, says),
            other => panic!("{says}: created {:?}", other.map(|_| ())),
        }
        assert!(db.collection_names().is_empty(), "{says}");
        let cid = 1;
        let mut records = vec![fennec_core::engine::record(1, cid, &schema.encode())];
        // And a document holding a vector, its record by hand as the
        // create's is: no database holds the collection to put it into.
        let mut doc = Vec::new();
        fennec_core::codec::encode_value(&mut doc, &Value::Int(1));
        fennec_core::codec::encode_value(&mut doc, &Value::Vector(vec![1.0, 2.0]));
        records.push(put_record(cid, 1, &doc));

        let refused = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => assert_eq!(m, says),
            other => panic!("{says}: {other:?}"),
        };
        refused(Database::new().load(&file(&records)).map(|_| ()));
        let path = dir.join(format!("{i}.fennec"));
        std::fs::write(&path, file(&records)).unwrap();
        refused(fennec_core::fs::open(&path).map(|_| ()));
        refused(Database::new().apply(&records.concat()).map(|_| ()));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A point is a level of its field's type, as it is of the value it reads
/// as: 64 lists around one are a type 65 levels deep, which `Schema::new`
/// and a create refuse, and a file declaring it is refused for, read into
/// memory, mapped and applied by a replica. Read off the bytes as it was,
/// the schema opened, and every row's point was then refused at each read
/// (the fuzz fix's second review). 63 lists down -- the most a write makes
/// -- a file opens and its row reads back. A version before bounded no
/// type's depth, so such a field one made is refused at the open as
/// damage: fennecdb is alpha.
#[test]
fn a_point_past_the_depth_a_type_nests_is_refused_where_a_file_is_opened_and_applied() {
    let around = |lists: usize| (0..lists).fold(DataType::Geo, |t, _| DataType::List(Box::new(t)));
    let brackets = |n: usize, inner: &str| format!("{}{inner}{}", "[".repeat(n), "]".repeat(n));
    let sink = Records::default();
    let mut db = Database::with_sink(Box::new(sink.clone()));
    exec(
        &mut db,
        &format!("create collection g (p {})", brackets(63, "geo")),
    );
    // Parsed for the database, whose field reads the point's numbers as
    // written.
    let put = format!("put g {{p: {}}}", brackets(64, "13.4, 52.5"));
    db.execute(&fennec_ql::parse_one_for(&db, &put).unwrap())
        .unwrap();
    let mut back = Database::new();
    back.load(&file(&sink.0.lock().unwrap())).unwrap();
    let written = query(&db, "get g").unwrap();
    assert_eq!(query(&back, "get g").unwrap(), written);

    let says = "`p`: a type nests at most 64 levels, a list one and a point one";
    match Schema::new("g", vec![Field::new("p", around(64))]) {
        Err(Error::Type(m)) => assert_eq!(m, says),
        other => panic!("written: {:?}", other.map(|_| ())),
    }
    // Nor does a create of a schema it was pushed into past `Schema::new`,
    // whose fields are public: taken as handed, it was written, and the
    // file refused at its next open (the third review).
    let mut schema = Schema::new("g", vec![Field::new("n", DataType::Int)]).unwrap();
    schema.fields.push(Field::new("p", around(64)));
    let mut db = Database::new();
    match db.execute(&Statement::CreateCollection {
        schema: schema.clone(),
        if_not_exists: false,
    }) {
        Err(Error::Type(m)) => assert_eq!(m, says),
        other => panic!("created: {:?}", other.map(|_| ())),
    }
    assert!(db.collection_names().is_empty());
    // Made as a crafted file or a version before holds it: the create's
    // record by hand.
    let records = vec![fennec_core::engine::record(1, 1, &schema.encode())];
    deep_refusal(Database::new().load(&file(&records)));
    let dir = std::env::temp_dir().join(format!("fennecdb-damage-point-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("deep.fennec");
    std::fs::write(&path, file(&records)).unwrap();
    deep_refusal(fennec_core::fs::open(&path).map(|_| ()));
    deep_refusal(Database::new().apply(&records.concat()).map(|_| ()));
    std::fs::remove_dir_all(&dir).unwrap();
}
