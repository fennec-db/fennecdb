//! Persistence: record framing and the id counter.
//!
//! The counter is derived from the records; since `compact` throws away the
//! tombstones the derivation falls short there, and the image carries the
//! counter explicitly (`REC_NEXTID`). The tests here hold both ends of that
//! gate: the highest deleted id must not come back, and collections must not
//! interfere with each other's counter.
//!
//! Framing as well: every record is laid out as
//! `[kind][collection-id][length][body]` and the read side *must* consume the
//! length. If it does not, the leftover byte is read as the next record kind
//! -- and the whole file becomes unopenable.

use fennec_core::prelude::*;

fn run(db: &mut Database, sql: &str) {
    for stmt in fennec_ql::parse(sql).expect("parse") {
        db.execute(&stmt).expect("execute");
    }
}

fn names(db: &mut Database) -> Vec<String> {
    let stmt = fennec_ql::parse_one("collections").expect("parse");
    let Response::Schemas(schemas) = db.execute(&stmt).expect("execute") else {
        panic!("expected a schema list");
    };
    schemas.iter().map(|s| s.name.clone()).collect()
}

fn ids(db: &mut Database, collection: &str) -> Vec<u64> {
    let stmt = fennec_ql::parse_one(&format!("get {collection}")).expect("parse");
    let Response::Rows(rs) = db.execute(&stmt).expect("execute") else {
        panic!("expected rows");
    };
    rs.rows.iter().map(|r| r.id).collect()
}

fn reload(db: &Database) -> Database {
    let mut fresh = Database::new();
    fresh.load(&db.snapshot()).expect("load");
    fresh
}

#[cfg(feature = "std-fs")]
fn tmp_path(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("fennecdb-persist-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("data.fennec");
    let _ = std::fs::remove_file(&path);
    (dir, path)
}

#[cfg(feature = "std-fs")]
fn cleanup(dir: std::path::PathBuf, path: std::path::PathBuf) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_dir(dir);
}

/// Once the document with the highest id is deleted and `compact` runs, that
/// id must never be handed out again -- not even after a restart.
#[test]
fn compaction_keeps_the_id_watermark() {
    let mut db = Database::new();
    run(&mut db, "create collection t (a text)");
    run(&mut db, r#"put t [{a: "one"}, {a: "two"}, {a: "three"}]"#);
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);

    run(&mut db, "del t where id = 3");
    run(&mut db, "compact");

    let mut db = reload(&db);
    run(&mut db, r#"put t {a: "four"}"#);
    assert_eq!(
        ids(&mut db, "t"),
        vec![1, 2, 4],
        "id 3 was handed out again"
    );
}

/// An externally supplied sparse id raises the watermark too, and survives
/// compaction.
#[test]
fn explicit_ids_raise_the_watermark_too() {
    let mut db = Database::new();
    run(&mut db, "create collection t (a text)");
    run(&mut db, r#"put t {id: 9000000000, a: "far"}"#);
    run(&mut db, "del t where id = 9000000000");
    run(&mut db, "compact");

    let mut db = reload(&db);
    run(&mut db, r#"put t {a: "new"}"#);
    assert_eq!(ids(&mut db, "t"), vec![9000000001]);
}

/// The counter is per collection: one must not shift another's ids.
#[test]
fn counters_are_per_collection() {
    let mut db = Database::new();
    run(&mut db, "create collection a (x text)");
    run(&mut db, "create collection b (x text)");
    run(&mut db, r#"put a [{x: "1"}, {x: "2"}, {x: "3"}]"#);
    run(&mut db, r#"put b {x: "1"}"#);
    run(&mut db, "del a where id = 3");
    run(&mut db, "compact");

    let mut db = reload(&db);
    run(&mut db, r#"put a {x: "new"}"#);
    run(&mut db, r#"put b {x: "new"}"#);
    assert_eq!(ids(&mut db, "a"), vec![1, 2, 4]);
    assert_eq!(ids(&mut db, "b"), vec![1, 2]);
}

/// A file with no counter record (WAL tail only, never compacted) must load
/// as before: there the counter is counted from the records.
#[cfg(feature = "std-fs")]
#[test]
fn images_without_the_counter_record_still_load() {
    let (dir, path) = tmp_path("wal");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t [{a: "one"}, {a: "two"}]"#);
        run(&mut db, "del t where id = 2");
        db.sync().expect("sync");
    }
    let mut db = fennec_core::fs::open(&path).expect("reopen");
    assert_eq!(ids(&mut db, "t"), vec![1]);
    run(&mut db, r#"put t {a: "three"}"#);
    assert_eq!(
        ids(&mut db, "t"),
        vec![1, 3],
        "the tombstone must carry the counter"
    );
    cleanup(dir, path);
}

/// The real restart path: compaction rewrites the file and later writes are
/// appended to the tail. Together they must still give the right counter.
#[cfg(feature = "std-fs")]
#[test]
fn watermark_survives_a_file_restart() {
    let (dir, path) = tmp_path("compact");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t [{a: "one"}, {a: "two"}, {a: "three"}]"#);
        run(&mut db, "del t where id = 3");
        run(&mut db, "compact");
        // The write that arrives *after* compaction lands in the tail.
        run(&mut db, r#"put t {a: "four"}"#);
        db.sync().expect("sync");
    }

    let mut db = fennec_core::fs::open(&path).expect("reopen");
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 4]);
    run(&mut db, r#"put t {a: "five"}"#);
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 4, 5]);

    cleanup(dir, path);
}

/// What a release took and is refused now where it is written -- an
/// `@text`'s `b` past 1 and a `prefix` under its `prefix_min`, a collection
/// with no name -- opens and goes on: a schema read off the bytes is asked
/// none of it. The index is listed as it acts, `b` 1 and no prefix, which a
/// text may write: a replica makes its own of the listing.
#[test]
fn a_schema_a_release_took_opens_as_it_was() {
    let spec = TextIndexSpec {
        b_pct: 400,
        prefix_max: 2,
        ..TextIndexSpec::default()
    };
    let body = Field::new("body", DataType::Text);
    let mut schema = Schema::new("t", vec![body]).expect("a schema");
    schema.fields[0].index = IndexKind::Text(spec);
    let mut db = Database::new();
    for name in ["t", ""] {
        schema.name = name.into();
        let create = Statement::CreateCollection {
            schema: schema.clone(),
            if_not_exists: false,
        };
        db.execute(&create).expect("create");
    }
    run(&mut db, "put t [{body: 'one fox'}, {body: 'two hens'}]");

    let index = |db: &Database| {
        db.collection("t").expect("t").schema.fields[0]
            .index
            .clone()
    };
    assert_eq!(index(&db), IndexKind::Text(spec), "as it was written");

    let mut db = reload(&db);
    assert_eq!(names(&mut db), ["t", ""]);
    let acting = TextIndexSpec {
        b_pct: 100,
        ..TextIndexSpec::default()
    };
    assert_eq!(index(&db), IndexKind::Text(acting));
    let listed =
        fennec_core::declared::field_text(&db.collection("t").expect("t").schema.fields[0], true);
    assert_eq!(listed, "body text @text(k1=0.9, b=1)");
    run(&mut db, &format!("create collection again ({listed})"));
    run(&mut db, "put t {body: 'a fox and a hen'}");
    let found = fennec_ql::parse_one("get t match body 'fox' order id").expect("parse");
    let Response::Rows(rs) = db.execute(&found).expect("execute") else {
        panic!("expected rows");
    };
    assert_eq!(rs.rows.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 3]);
}

/// A crash in the middle of an append leaves the last record cut short, in
/// its body or its header. The open loads what came before it and cuts it
/// off the file: left there, it swallowed the first record appended after
/// it -- a write acknowledged, and gone on the open after -- and a header cut
/// short left the file unopenable.
#[cfg(feature = "std-fs")]
#[test]
fn a_record_cut_short_is_cut_off_before_the_next_write() {
    use std::io::Write;
    let torn: [(&str, &[u8]); 3] = [
        // A data record promising 100 bytes, 8 of them there.
        ("body", &[3, 1, 100, 0, 1, 2, 3, 4, 5, 6, 7, 8]),
        // Its kind and half its collection id.
        ("header", &[3, 0x81]),
        ("kind", &[3]),
    ];
    for (tag, bytes) in torn {
        let (dir, path) = tmp_path(&format!("torn-{tag}"));
        {
            let mut db = fennec_core::fs::open(&path).expect("open");
            run(&mut db, "create collection t (a text)");
            run(&mut db, r#"put t {a: "before"}"#);
            db.sync().expect("sync");
        }
        let kept = std::fs::read(&path).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(bytes).unwrap();
        drop(f);
        {
            let mut db = fennec_core::fs::open(&path).expect("the open after the crash");
            assert_eq!(ids(&mut db, "t"), vec![1], "{tag}");
            // Cut, the close's mark ending what it keeps
            // (`fs::FileSink::cut`).
            let file = std::fs::read(&path).unwrap();
            assert!(kept.ends_with(&mark()), "{tag}: no close's mark");
            assert!(file == cut_to(&kept), "{tag}: {} bytes", file.len());
            run(&mut db, r#"put t {a: "after"}"#);
            db.sync().expect("sync");
        }
        let mut db = fennec_core::fs::open(&path).expect("the open after that");
        assert_eq!(ids(&mut db, "t"), vec![1, 2], "{tag}");
        cleanup(dir, path);
    }
}

/// Zeros from a record's head to the end are a torn tail too: an append
/// whose length reached the disk before its bytes, as Windows power-cut run
/// 42533808035 left one ("unknown record kind 0"). Cut as a torn tail is,
/// mapped or read into memory, after a tail or right after the image; a
/// read-only open reads up to them and cuts nothing.
#[cfg(feature = "std-fs")]
#[test]
fn zeros_to_the_end_are_cut_as_a_torn_tail() {
    use std::io::Write;
    for zeros in [1usize, 4096, 1 << 20] {
        for (way, tail) in [("mapped", true), ("in-memory", true), ("image", false)] {
            let tag = format!("zeros-{zeros}-{way}");
            let (dir, path) = tmp_path(&tag);
            let open = |p: &std::path::Path| match way {
                "in-memory" => fennec_core::fs::open_in_memory(p),
                _ => fennec_core::fs::open(p),
            };
            {
                let mut db = open(&path).expect("open");
                run(&mut db, "create collection t (a text)");
                run(&mut db, r#"put t {a: "one"}"#);
                db.checkpoint().expect("checkpoint");
                if tail {
                    run(&mut db, r#"put t {a: "two"}"#);
                }
                db.sync().expect("sync");
            }
            let rows: Vec<u64> = (1..=1 + tail as u64).collect();
            let kept = std::fs::read(&path).unwrap();
            let whole = kept.len() as u64;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(&vec![0; zeros]).unwrap();
            drop(f);
            let len = || std::fs::metadata(&path).unwrap().len();
            {
                let mut db = fennec_core::fs::open_read_only(&path).expect("read-only open");
                assert_eq!(ids(&mut db, "t"), rows, "{tag}");
            }
            assert_eq!(len(), whole + zeros as u64, "{tag}: the read-only open cut");
            {
                let mut db = open(&path).expect("the open after the cut");
                assert_eq!(ids(&mut db, "t"), rows, "{tag}");
                // Cut, and marked unless a close's mark ends what it keeps
                // (`fs::FileSink::cut`): after the tail's write, not the
                // checkpoint's image.
                let file = std::fs::read(&path).unwrap();
                assert!(file == cut_to(&kept), "{tag}: {} bytes", file.len());
                assert_eq!(kept.ends_with(&mark()), tail, "{tag}");
                run(&mut db, r#"put t {a: "after"}"#);
                db.sync().expect("sync");
            }
            let mut db = open(&path).expect("the open after that");
            let mut want = rows.clone();
            want.push(rows.len() as u64 + 1);
            assert_eq!(ids(&mut db, "t"), want, "{tag}");
            drop(db);
            cleanup(dir, path);
        }
    }
}

/// Zeros inside the checkpoint image are damage, as a record cut short
/// there is: refused, naming the byte, the file left as it was. Past the
/// image of a file this version wrote, zeros with a byte after them are a
/// power cut's lost bytes when nothing after them claims the file durable
/// past them -- cut, and said -- and damage when something does: refused.
#[cfg(feature = "std-fs")]
#[test]
fn zeros_inside_the_image_or_before_a_claim_past_them_refuse_the_open() {
    let (dir, path) = tmp_path("zeros-refused");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "one"}"#);
        run(&mut db, r#"put t {a: "two"}"#);
        db.checkpoint().expect("checkpoint");
        run(&mut db, r#"put t {a: "three"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    let refused = |bad: &[u8], says: &str| {
        std::fs::write(&path, bad).unwrap();
        let err = fennec_core::fs::open(&path)
            .err()
            .unwrap_or_else(|| panic!("opened, where it {says}"));
        assert!(err.to_string().contains(says), "{err}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bad,
            "the open wrote to the file"
        );
    };
    for zeros in [1usize, 4096, 1 << 20] {
        let mut bad = good.clone();
        bad.resize(good.len() + zeros, 0);
        bad.push(3);
        std::fs::write(&path, &bad).unwrap();
        {
            let mut db = fennec_core::fs::open(&path).expect("zeros nothing claims past");
            assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);
            assert_eq!(
                db.cut_on_open().map(|c| c.at),
                Some(good.len() as u64),
                "said"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), cut_to(&good), "cut");
        let mut bad = good.clone();
        bad.resize(good.len() + zeros, 0);
        let at = bad.len() as u64;
        bad.extend(fennec_core::engine::record_claiming(14, 0, &[], at, at));
        refused(
            &bad,
            &format!(
                "no whole record starts at {}, and the whole record at {at} says the file was \
                 durable past it",
                good.len()
            ),
        );
    }
    // The image's data record, past the counter header: zeroed alone, the
    // tail's record after it; zeroed to the end, inside the image still --
    // or, after a zero byte, a head that is no kind.
    let mut pos = 8 + 17;
    let (data, end) = loop {
        let kind = good[pos] & 0x1f;
        let mut p = pos + 1;
        let _cid = varint(&good, &mut p);
        let len = varint(&good, &mut p) as usize;
        if kind == 3 {
            break (pos, p + len);
        }
        pos = p + len;
    };
    let mut bad = good.clone();
    bad[data..end].fill(0);
    refused(&bad, &format!("unknown record kind 0 at {data}"));
    let mut bad = good.clone();
    bad[data..].fill(0);
    let says = match good[data - 1] {
        0 => format!("unknown record kind 0 at {data}"),
        _ => format!("checkpoint image at {data}"),
    };
    refused(&bad, &says);

    std::fs::write(&path, &good).unwrap();
    let mut db = fennec_core::fs::open(&path).expect("the mended file");
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);
    drop(db);
    cleanup(dir, path);
}

/// Zeros from a 4 KiB boundary inside a record to the end, as a power cut
/// leaves a record whose head and first page reached the disk, in a file
/// written before records carried a checksum: the record's length still
/// fits, so it reads as whole, and the zero head after it follows a zero
/// byte -- the disk's, not a record's own. Cut there, the open went on and
/// read the big text back as NULs; it is refused, mapped and in memory, and
/// the file left as it was. A record with a checksum is cut instead
/// (`a_record_whose_end_the_disk_lost_is_cut`).
#[cfg(feature = "std-fs")]
#[test]
fn zeros_from_inside_a_record_without_a_checksum_refuse_the_open() {
    let (dir, path) = tmp_path("zeros-inside");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, &format!(r#"put t {{a: "{}"}}"#, "x".repeat(8000)));
        run(&mut db, r#"put t {a: "small"}"#);
        db.sync().expect("sync");
    }
    let good = without_sums(&std::fs::read(&path).unwrap());
    let (big, next) = big_record(&good);
    let page = (big / 4096 + 1) * 4096;
    assert!(
        big + 16 < page && page < next && next < good.len(),
        "{big} {page} {next}"
    );
    let mut bad = good.clone();
    bad[page..].fill(0);
    for way in ["mapped", "in-memory"] {
        std::fs::write(&path, &bad).unwrap();
        let err = match way {
            "mapped" => fennec_core::fs::open(&path),
            _ => fennec_core::fs::open_in_memory(&path),
        }
        .err()
        .unwrap_or_else(|| panic!("{way}: opened a record with the disk's zeros in it"));
        let says = format!("unknown record kind 0 at {next}");
        assert!(err.to_string().contains(&says), "{way}: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), bad, "{way}: the open wrote");
    }
    std::fs::write(&path, &good).unwrap();
    let mut db = fennec_core::fs::open(&path).expect("the mended file");
    assert_eq!(ids(&mut db, "t"), vec![1, 2]);
    drop(db);
    cleanup(dir, path);
}

/// Where the first record longer than 8 000 bytes starts in a file with no
/// image, and where it ends.
#[cfg(feature = "std-fs")]
fn big_record(file: &[u8]) -> (usize, usize) {
    let mut pos = 8;
    loop {
        let mut p = pos + 1;
        let _cid = varint(file, &mut p);
        let len = varint(file, &mut p) as usize;
        if len > 8000 {
            return (pos, p + len);
        }
        pos = p + len;
    }
}

/// A record whose length reached the disk and whose later bytes did not --
/// zeros from a page inside it, or stale bytes, to the end of the file, or
/// its middle lost and its end there -- fails its checksum, and with
/// nothing whole after it is a torn tail: cut, mapped and in memory, as a
/// record cut short is, and the next write lands where it began. Before
/// checksums it loaded as it read, or the open was refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_record_whose_end_the_disk_lost_is_cut() {
    let (dir, path) = tmp_path("lost-end");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "first"}"#);
        run(&mut db, &format!(r#"put t {{a: "{}"}}"#, "x".repeat(12000)));
        run(&mut db, r#"put t {a: "small"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    let (big, next) = big_record(&good);
    let page = (big / 4096 + 1) * 4096;
    assert!(big + 16 < page && page + 4096 < next, "{big} {page} {next}");
    let lost: [(&str, Vec<u8>); 4] = [
        ("zeros to the end", {
            let mut b = good.clone();
            b[page..].fill(0);
            b
        }),
        ("stale bytes to the end", {
            let mut b = good.clone();
            b[page..].fill(0xee);
            b
        }),
        ("its middle, the last record", {
            let mut b = good[..next].to_vec();
            b[page..page + 4096].fill(0);
            b
        }),
        ("its last byte, the last record", {
            let mut b = good[..next].to_vec();
            b[next - 1] ^= 1;
            b
        }),
    ];
    for (what, bad) in lost {
        for way in ["mapped", "in-memory"] {
            std::fs::write(&path, &bad).unwrap();
            let open = |p: &std::path::Path| match way {
                "mapped" => fennec_core::fs::open(p),
                _ => fennec_core::fs::open_in_memory(p),
            };
            {
                let mut db = open(&path).unwrap_or_else(|e| panic!("{what}, {way}: {e}"));
                assert_eq!(ids(&mut db, "t"), vec![1], "{what}, {way}");
                assert_eq!(
                    crate::unforked(std::fs::read(&path).unwrap(), &cut_to(&good[..big])),
                    cut_to(&good[..big]),
                    "{what}, {way}: cut where the record began"
                );
                run(&mut db, r#"put t {a: "after"}"#);
                db.sync().expect("sync");
            }
            let mut db = open(&path).expect("the open after that");
            assert_eq!(ids(&mut db, "t"), vec![1, 2], "{what}, {way}");
        }
    }
    cleanup(dir, path);
}

/// Where each record of a file with no image starts and ends.
#[cfg(feature = "std-fs")]
fn heads(file: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 8;
    while pos < file.len() {
        let mut p = pos + 1;
        let _cid = varint(file, &mut p);
        let len = varint(file, &mut p) as usize;
        out.push((pos, p + len));
        pos = p + len;
    }
    out
}

/// What a file's bytes are once written and before any close: a write out
/// with no fsync, so that a close's own sync and mark are not among them.
#[cfg(feature = "std-fs")]
fn written(db: &mut Database, path: &std::path::Path) -> Vec<u8> {
    db.write_out().expect("write out");
    std::fs::read(path).unwrap()
}

/// A close's mark (`REC_SYNCED`, kind 14): claiming its own start, the
/// same eight bytes wherever it lies.
#[cfg(feature = "std-fs")]
fn mark() -> Vec<u8> {
    fennec_core::engine::record_claiming(14, 0, &[], 4096, 4096)
}

/// A file cut by an open to write it, `kept` the bytes before the cut: the
/// open marks the cut where a record it keeps carries a sum, and no close's
/// mark ends them already, which claims them as one would
/// (`fs::FileSink::cut`).
#[cfg(feature = "std-fs")]
fn cut_to(kept: &[u8]) -> Vec<u8> {
    match kept.ends_with(&mark()) {
        true => kept.to_vec(),
        false => [kept, &mark()[..]].concat(),
    }
}

/// Each row of `collection`, its id and its text field `a`.
#[cfg(feature = "std-fs")]
fn texts(db: &mut Database, collection: &str) -> Vec<(u64, String)> {
    let stmt = fennec_ql::parse_one(&format!("get {collection} select a")).expect("parse");
    let Response::Rows(rs) = db.execute(&stmt).expect("execute") else {
        panic!("expected rows");
    };
    rs.rows
        .iter()
        .map(|r| match r.values.first() {
            Some(Value::Text(a)) => (r.id, a.clone()),
            other => panic!("{}: {other:?}", r.id),
        })
        .collect()
}

/// Each way an open reads a file: refused with `says`, and the file left
/// as it was.
#[cfg(feature = "std-fs")]
fn refused_every_way(path: &std::path::Path, bad: &[u8], says: &str) {
    for way in ["mapped", "in-memory", "read-only"] {
        std::fs::write(path, bad).unwrap();
        let err = match way {
            "mapped" => fennec_core::fs::open(path),
            "in-memory" => fennec_core::fs::open_in_memory(path),
            _ => fennec_core::fs::open_read_only(path),
        }
        .err()
        .unwrap_or_else(|| panic!("{way}: opened, where it {says}"));
        assert!(err.to_string().contains(says), "{way}: {err}");
        assert_eq!(std::fs::read(path).unwrap(), bad, "{way}: the open wrote");
    }
}

/// A close after an fsync covered everything it wrote leaves a mark of
/// that (`REC_SYNCED`), and an open reads the records before it as it
/// reads an image, unchecked: a record damaged there opens as it reads,
/// and `fennec verify`'s check finds it. The image's records are never
/// checked by an open either.
#[cfg(feature = "std-fs")]
#[test]
fn records_before_the_durable_point_are_read_as_the_image_is() {
    let (dir, path) = tmp_path("below-durable");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "first"}"#);
        run(&mut db, &format!(r#"put t {{a: "{}"}}"#, "x".repeat(8000)));
        run(&mut db, r#"put t {a: "small"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    let last = *heads(&good).last().unwrap();
    assert_eq!(
        (good[last.0], last.1 - last.0),
        (0x80 | 14, 8),
        "the close's mark"
    );
    // Opened, read, synced and closed with nothing written: no byte more.
    for _ in 0..2 {
        let mut db = fennec_core::fs::open(&path).expect("open");
        assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);
        db.sync().expect("sync");
    }
    assert_eq!(std::fs::read(&path).unwrap(), good, "a mark a close");
    let (big, next) = big_record(&good);
    let mut bad = good.clone();
    bad[big + 4096] = b'y';
    assert!(big + 4096 < next);
    for way in ["mapped", "in-memory", "read-only"] {
        std::fs::write(&path, &bad).unwrap();
        let mut db = match way {
            "mapped" => fennec_core::fs::open(&path),
            "in-memory" => fennec_core::fs::open_in_memory(&path),
            _ => fennec_core::fs::open_read_only(&path),
        }
        .unwrap_or_else(|e| panic!("{way}: {e}"));
        assert_eq!(ids(&mut db, "t"), vec![1, 2, 3], "{way}");
        assert!(db.cut_on_open().is_none(), "{way}");
    }
    let err = fennec_core::engine::check_records(&bad).expect_err("check_records reads it");
    assert!(
        err.to_string()
            .contains(&format!("the record at {big} fails its checksum")),
        "{err}"
    );
    let n = fennec_core::engine::check_records(&good).expect("the file whole");
    // Streamed, as `fennec verify` reads a file, a stretch at a time.
    let streamed = fennec_core::engine::check_reader(&mut &bad[..]).unwrap_err();
    assert_eq!(streamed.to_string(), err.to_string());
    assert_eq!(
        fennec_core::engine::check_reader(&mut &good[..]).unwrap(),
        n
    );
    let mut flipped = good.clone();
    let second = heads(&good)[1].0;
    flipped[second] &= 0x7f;
    assert!(fennec_core::engine::check_reader(&mut &flipped[..])
        .unwrap_err()
        .to_string()
        .contains("carries no checksum, after records that do"));
    let cut = &good[..good.len() - 3];
    assert!(fennec_core::engine::check_reader(&mut &cut[..])
        .unwrap_err()
        .to_string()
        .contains("runs past the end of the file"));
    // The image's data record, damaged the same way, is not read by an open.
    std::fs::write(&path, &good).unwrap();
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        db.checkpoint().expect("checkpoint");
    }
    let image = std::fs::read(&path).unwrap();
    let at = image
        .windows(8000)
        .position(|w| w.iter().all(|&b| b == b'x'))
        .unwrap();
    let mut bad = image.clone();
    bad[at + 100] = b'y';
    std::fs::write(&path, &bad).unwrap();
    let mut db = fennec_core::fs::open(&path).expect("an image is not checked by an open");
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);
    drop(db);
    let err = fennec_core::engine::check_records(&bad).expect_err("check_records reads it");
    assert!(err.to_string().contains("fails its checksum"), "{err}");
    let n = fennec_core::engine::check_records(&image).expect("the image whole");
    let streamed = fennec_core::engine::check_reader(&mut &bad[..]).unwrap_err();
    assert_eq!(streamed.to_string(), err.to_string());
    assert_eq!(
        fennec_core::engine::check_reader(&mut &image[..]).unwrap(),
        n
    );
    cleanup(dir, path);
}

/// An image says at its front the change it is of and the history it holds,
/// read off its first bytes alone (`engine::image_front`), as the image
/// loaded whole says them: on the root's history, which it writes no record
/// of, and on one forked, checked and plain. Cut inside that record or with
/// a byte of it changed it is refused, never read as the root's.
#[test]
fn an_image_says_its_change_and_history_at_its_front() {
    use fennec_core::engine::{image_front, plain_image, MAGIC};
    let mut db = Database::new();
    run(&mut db, "create collection t (v text)");
    run(&mut db, "put t {v: \"one\"}");
    let root = db.snapshot();
    assert_eq!(
        image_front(&root).unwrap(),
        (db.change_seq(), Default::default())
    );
    db.fork(7).unwrap();
    run(&mut db, &format!("put t {{v: \"{}\"}}", "x".repeat(4096)));
    db.fork(9).unwrap();
    let image = db.snapshot();
    assert_eq!(db.history().lineage, [(7, 2), (9, 3)]);
    for image in [plain_image(&image).unwrap(), image] {
        let mut whole = Database::new();
        whole.load(&image).unwrap();
        let said = (whole.change_seq(), whole.history().clone());
        assert_eq!(said, (3, db.history().clone()));
        assert_eq!(image_front(&image).unwrap(), said);
        assert_eq!(image_front(&image[..128]).unwrap(), said);
        // The signature, the counter's head, then the history's record.
        let at = MAGIC.len() + 17;
        let e = image_front(&image[..at + 8]).unwrap_err().to_string();
        assert!(e.contains("runs past the image's first 33 bytes"), "{e}");
    }
    let mut changed = db.snapshot();
    changed[MAGIC.len() + 17 + 8] ^= 1;
    let e = image_front(&changed).unwrap_err().to_string();
    assert!(e.contains("fails its checksum"), "{e}");
    assert!(image_front(b"no image").is_err());
}

/// A page lost across a record's head -- a disk's write cache, out of
/// order -- stops the walk at the head, and the records after it are found
/// at whatever byte they start. One whole after it claims the file durable
/// past the lost page -- an fsync covered it before that record was
/// written -- so the page was synced: the open is refused, naming where the
/// damage starts and the record that says so, and the file left as it was.
/// Cut there, as before records claimed anything, every write after it went,
/// acknowledged ones among them.
#[cfg(feature = "std-fs")]
#[test]
fn a_page_lost_across_heads_before_a_claim_past_it_refuses_the_open() {
    let (dir, path) = tmp_path("lost-page-synced");
    let good = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        for n in 0..200 {
            run(
                &mut db,
                &format!(r#"put t {{a: "row {n:03} {}"}}"#, "y".repeat(60)),
            );
        }
        db.sync().expect("sync");
        run(&mut db, r#"put t {a: "after the sync"}"#);
        let good = written(&mut db, &path);
        drop(db);
        good
    };
    let all = heads(&good);
    let (z, _) = *all.last().unwrap();
    // A page that starts inside a record and holds the next one's head.
    let page = (good.len() / 2 / 4096) * 4096;
    let k = all.iter().position(|&(s, e)| s < page && page < e).unwrap();
    assert!(all[k + 1].0 < page + 4096 && page + 4096 < z, "{page} {z}");
    let mut bad = good.clone();
    bad[page..page + 4096].fill(0);
    refused_every_way(
        &path,
        &bad,
        &format!(
            "the record at {} fails its checksum, and the whole record at {z} says the file \
             was durable past it",
            all[k].0
        ),
    );
    // The page lost from a head on: no record of it read.
    let at = all[k + 1].0;
    let mut bad = good.clone();
    bad[at..at + 4096].fill(0);
    refused_every_way(
        &path,
        &bad,
        &format!("no whole record starts at {at}, and the whole record at {z}"),
    );
    std::fs::write(&path, &good).unwrap();
    let mut db = fennec_core::fs::open(&path).expect("the mended file");
    assert_eq!(ids(&mut db, "t").len(), 201);
    drop(db);
    cleanup(dir, path);
}

/// The same page lost where nothing after it claims the file durable past
/// it -- written since the last fsync, which a power cut may take in any
/// order -- is a torn tail: cut where the damage starts, said by the open,
/// and the next write lands there. None of what went was answered as
/// durable.
#[cfg(feature = "std-fs")]
#[test]
fn a_page_lost_across_heads_past_the_durable_point_is_cut() {
    let (dir, path) = tmp_path("lost-page-unsynced");
    let good = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "synced"}"#);
        db.sync().expect("sync");
        for n in 0..200 {
            run(
                &mut db,
                &format!(r#"put t {{a: "row {n:03} {}"}}"#, "y".repeat(60)),
            );
        }
        let good = written(&mut db, &path);
        drop(db);
        good
    };
    let all = heads(&good);
    let page = (good.len() / 2 / 4096) * 4096;
    let k = all.iter().position(|&(s, e)| s < page && page < e).unwrap();
    for (what, from) in [("inside a record", page), ("from a head", all[k + 1].0)] {
        let mut bad = good.clone();
        bad[from..from + 4096].fill(0);
        let at = match from == page {
            true => all[k].0,
            false => from,
        };
        for way in ["mapped", "in-memory"] {
            std::fs::write(&path, &bad).unwrap();
            let open = |p: &std::path::Path| match way {
                "mapped" => fennec_core::fs::open(p),
                _ => fennec_core::fs::open_in_memory(p),
            };
            {
                let mut db = open(&path).unwrap_or_else(|e| panic!("{what}, {way}: {e}"));
                let kept = all.iter().filter(|&&(s, _)| s < at).count() - 1;
                assert_eq!(ids(&mut db, "t").len(), kept, "{what}, {way}");
                let cut = db.cut_on_open().expect("the cut said").clone();
                assert_eq!(
                    (cut.at, cut.bytes),
                    (at as u64, (bad.len() - at) as u64),
                    "{what}, {way}"
                );
                assert_eq!(
                    crate::unforked(std::fs::read(&path).unwrap(), &cut_to(&good[..at])),
                    cut_to(&good[..at]),
                    "{what}, {way}"
                );
                run(&mut db, r#"put t {a: "after"}"#);
                db.sync().expect("sync");
            }
            let mut db = open(&path).expect("the open after that");
            assert!(db.cut_on_open().is_none());
            let kept = all.iter().filter(|&&(s, _)| s < at).count();
            assert_eq!(ids(&mut db, "t").len(), kept, "{what}, {way}");
        }
    }
    cleanup(dir, path);
}

/// A power cut whose cache wrote the unflushed pages out of order can leave
/// a hole in a record with a later record whole: that one claims nothing
/// past the hole, both written since the last fsync, so the hole is a torn
/// tail, cut with everything after it -- a server comes back after a power
/// cut that lost nothing it answered. Refused, it did not.
#[cfg(feature = "std-fs")]
#[test]
fn a_hole_in_an_unsynced_record_before_a_whole_one_is_cut() {
    let (dir, path) = tmp_path("hole");
    let good = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "first"}"#);
        db.sync().expect("sync");
        run(&mut db, &format!(r#"put t {{a: "{}"}}"#, "x".repeat(12000)));
        run(&mut db, r#"put t {a: "small"}"#);
        let good = written(&mut db, &path);
        drop(db);
        good
    };
    let (big, next) = big_record(&good);
    let page = (big / 4096 + 1) * 4096;
    assert!(
        page + 4096 < next && next < good.len(),
        "{big} {page} {next}"
    );
    let mut bad = good.clone();
    bad[page..page + 4096].fill(0);
    for way in ["mapped", "in-memory"] {
        std::fs::write(&path, &bad).unwrap();
        let mut db = match way {
            "mapped" => fennec_core::fs::open(&path),
            _ => fennec_core::fs::open_in_memory(&path),
        }
        .unwrap_or_else(|e| panic!("{way}: {e}"));
        assert_eq!(ids(&mut db, "t"), vec![1], "{way}");
        assert_eq!(db.cut_on_open().map(|c| c.records), Some(2), "{way}");
        let left = std::fs::read(&path).unwrap();
        assert_eq!(
            crate::unforked(left, &cut_to(&good[..big])),
            cut_to(&good[..big]),
            "{way}"
        );
    }
    cleanup(dir, path);
}

/// A file torn as v0.2.0's `torn-wide.fennec` is: a synced row a disk
/// flipped a bit of, below the point the claims after it name, which an
/// open reads unchecked, and a page of the first write after that fsync a
/// power cut lost, past it, where the open cuts the file -- the records
/// claiming the point going with the tail. Opened again, every way a file
/// opens, it cuts nothing and answers as the open that cut it did: the cut
/// leaves a close's mark after it, synced before the cut (`fs::FileSink::cut`).
/// Without one, the rows left claimed only the fsync before the flipped
/// row, the next open held that row to its sum and cut it with the synced
/// row after it -- silently on a Unix; on Windows, whose open cuts and
/// opens again at once, the open was refused ("cut short again").
#[cfg(feature = "std-fs")]
#[test]
fn a_file_an_open_cut_opens_again_as_that_open_read_it() {
    let (dir, path) = tmp_path("cut-twice");
    let synced = "a synced row after it ".repeat(240);
    let good = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "first"}"#);
        db.sync().expect("sync");
        run(&mut db, r#"put t {a: "the row a disk flipped a bit of"}"#);
        // More than a page: the claims after the next fsync, rounded down a
        // page from their records, name a point past the row before it.
        run(&mut db, &format!(r#"put t {{a: "{synced}"}}"#));
        db.sync().expect("sync");
        run(
            &mut db,
            r#"put t {a: "the row a power cut lost a page of"}"#,
        );
        for n in 0..20 {
            run(&mut db, &format!(r#"put t {{a: "after the fsync, {n}"}}"#));
        }
        let good = written(&mut db, &path);
        drop(db);
        good
    };
    let all = heads(&good);
    let find = |what: &[u8]| good.windows(what.len()).position(|w| w == what).unwrap();
    let holding = |at: usize| *all.iter().find(|&&(s, e)| s <= at && at < e).unwrap();
    let flipped = holding(find(b"the row a disk flipped"));
    let kept = holding(find(b"a synced row after it"));
    let lost = holding(find(b"the row a power cut lost"));
    assert_eq!((flipped.1, kept.1), (kept.0, lost.0), "{all:?}");
    let records = all.iter().filter(|&&(s, _)| s >= lost.0).count();
    assert_eq!(records, 21, "the lost row and 20 after it");
    let claim = |(at, end): (usize, usize)| {
        fennec_core::engine::checked_claim(&good[at..end], at)
            .map(|(_, point)| point)
            .unwrap()
    };
    // The rows the cut keeps claim the fsync before the flipped row; the
    // ones it takes, the fsync after it: the point the open reads to.
    assert!(claim(kept) <= flipped.0, "{} {flipped:?}", claim(kept));
    let point = claim(*all.last().unwrap());
    assert!(flipped.1 < point && point <= lost.0, "{point} {all:?}");
    let mut bad = good.clone();
    bad[find(b"the row a disk flipped") + 15] ^= 0x20;
    bad[find(b"the row a power cut lost") + 25] ^= 0x20;
    let want: Vec<(u64, String)> = vec![
        (1, "first".into()),
        (2, "the row a disk Flipped a bit of".into()),
        (3, synced),
    ];
    let open = |way: &str, p: &std::path::Path| match way {
        "mapped" => fennec_core::fs::open(p),
        "in-memory" => fennec_core::fs::open_in_memory(p),
        "serving" => fennec_core::fs::open_serving(p, true, Box::new(Ok)),
        "serving in memory" => fennec_core::fs::open_serving(p, false, Box::new(Ok)),
        _ => fennec_core::fs::open_read_only(p),
    };
    let said = Some((lost.0 as u64, (bad.len() - lost.0) as u64, records as u64));
    // A look first: what an open to write reads, nothing cut.
    std::fs::write(&path, &bad).unwrap();
    {
        let mut db = open("read-only", &path).expect("a look");
        assert_eq!(texts(&mut db, "t"), want, "read-only");
        let cut = db.cut_on_open().map(|c| (c.at, c.bytes, c.records));
        assert_eq!(cut, said, "read-only");
    }
    assert_eq!(std::fs::read(&path).unwrap(), bad, "the look wrote");
    let writing = ["mapped", "in-memory", "serving", "serving in memory"];
    for way in writing {
        std::fs::write(&path, &bad).unwrap();
        let after = {
            let mut db = open(way, &path).unwrap_or_else(|e| panic!("{way}: {e}"));
            assert_eq!(texts(&mut db, "t"), want, "{way}");
            let cut = db.cut_on_open().map(|c| (c.at, c.bytes, c.records));
            assert_eq!(cut, said, "{way}");
            drop(db);
            std::fs::read(&path).unwrap()
        };
        for again in writing.iter().chain(&["read-only"]) {
            let mut db = open(again, &path).unwrap_or_else(|e| panic!("{way}, then {again}: {e}"));
            let cut = db.cut_on_open().cloned();
            assert_eq!(cut, None, "{way}, then {again}: cut again");
            assert_eq!(texts(&mut db, "t"), want, "{way}, then {again}");
            drop(db);
            let now = std::fs::read(&path).unwrap();
            assert!(now == after, "{way}, then {again}: the open wrote");
        }
        // Every byte before the mark was durable once the cut's fsync ran.
        let cut = cut_to(&bad[..lost.0]);
        assert!(
            crate::unforked(after, &cut) == cut,
            "{way}: not cut and marked"
        );
        // The next write lands after the mark, and every open reads it.
        {
            let mut db = open(way, &path).expect("the open after");
            run(&mut db, r#"put t {a: "after the cut"}"#);
            db.sync().expect("sync");
        }
        for again in writing.iter().chain(&["read-only"]) {
            let mut db = open(again, &path).expect("the open after the write");
            assert_eq!(db.cut_on_open(), None, "{way}, written, then {again}");
            let mut more = want.clone();
            more.push((4, "after the cut".into()));
            assert_eq!(texts(&mut db, "t"), more, "{way}, written, then {again}");
        }
    }
    cleanup(dir, path);
}

/// `n` rows of `vector<64>` put in one statement, one record of their
/// `f32`s -- 256 bytes a row -- each a number of its own: bytes that read as
/// record heads by chance, about one in twenty, as a model's vectors do.
#[cfg(feature = "std-fs")]
fn put_vectors(db: &mut Database, n: usize, seed: &mut u64) {
    let mut text = String::with_capacity(n * 64 * 12);
    text.push_str("put v [");
    for k in 0..n {
        text.push_str(if k == 0 { "{e: [" } else { ", {e: [" });
        for d in 0..64 {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let x = ((*seed >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0;
            if d > 0 {
                text.push_str(", ");
            }
            text.push_str(&format!("{x:.6}"));
        }
        text.push_str("]}");
    }
    text.push(']');
    run(db, &text);
}

/// The records of a file of vectors written as `steps` says -- `'s'` a
/// sync, a number that many rows put in one statement -- and what its
/// bytes are before any close, with each record's start and end.
#[cfg(feature = "std-fs")]
fn vector_file(path: &std::path::Path, steps: &[&str]) -> (Vec<u8>, Vec<(usize, usize)>) {
    let _ = std::fs::remove_file(path);
    let mut db = fennec_core::fs::open(path).expect("open");
    run(&mut db, "create collection v (e vector<64>)");
    let mut seed = 7;
    for step in steps {
        match *step {
            "s" => db.sync().expect("sync"),
            n => put_vectors(&mut db, n.parse().unwrap(), &mut seed),
        }
    }
    let good = written(&mut db, path);
    drop(db);
    let all = heads(&good);
    (good, all)
}

/// Each way an open writes a file -- mapped, in memory -- over `bad`: the
/// rows kept, the cut said where it starts, the file cut there, and a write
/// after it read back by the next open.
#[cfg(feature = "std-fs")]
fn cut_every_way(path: &std::path::Path, bad: &[u8], at: usize, rows: usize, what: &str) {
    for way in ["mapped", "in-memory"] {
        std::fs::write(path, bad).unwrap();
        let open = |p: &std::path::Path| match way {
            "mapped" => fennec_core::fs::open(p),
            _ => fennec_core::fs::open_in_memory(p),
        };
        {
            let mut db = open(path).unwrap_or_else(|e| panic!("{what}, {way}: {e}"));
            assert_eq!(ids(&mut db, "v").len(), rows, "{what}, {way}");
            let cut = db.cut_on_open().expect("the cut said").clone();
            assert_eq!(cut.at, at as u64, "{what}, {way}");
            assert_eq!(
                crate::unforked(std::fs::read(path).unwrap(), &cut_to(&bad[..at])),
                cut_to(&bad[..at]),
                "{what}, {way}"
            );
            run(
                &mut db,
                &format!("put v {{e: [{}]}}", ["0.5"; 64].join(", ")),
            );
            db.sync().expect("sync");
        }
        let mut db = open(path).expect("the open after that");
        assert!(db.cut_on_open().is_none(), "{what}, {way}");
        assert_eq!(ids(&mut db, "v").len(), rows + 1, "{what}, {way}");
    }
}

/// A record of 16 000 vectors -- 4 MiB of `f32`s -- cut short 3 MiB in, as
/// a crash leaves its last append: a torn tail, cut where it began without
/// a look at its bytes. Looked through a byte at a time for a whole record
/// after it, a tear 1.2 MB into 2 MB of vectors was refused, the look's
/// work spent on vectors' bytes reading as heads.
#[cfg(feature = "std-fs")]
#[test]
fn a_tear_inside_a_large_vector_record_is_cut() {
    let (dir, path) = tmp_path("vector-tear");
    let (good, all) = vector_file(&path, &["10", "s", "16000"]);
    let (big, end) = *all.last().unwrap();
    assert!(end - big > 4 << 20 && end == good.len(), "{big} {end}");
    let bad = &good[..big + (3 << 20)];
    cut_every_way(&path, bad, big, 10, "cut 3 MiB in");
    // Its length's own bytes cut short, and zeros from its head to the end.
    cut_every_way(&path, &good[..big + 2], big, 10, "cut in its head");
    let mut zeros = good.clone();
    zeros[big..].fill(0);
    cut_every_way(&path, &zeros, big, 10, "zeros from its head");
    cleanup(dir, path);
}

/// A page of a 4 MiB record of vectors lost -- zeros, or another file's
/// stale bytes -- where it was written after the last fsync, with whole
/// records after it written since too: the record frames, fails its sum,
/// and the walk goes on at its end, a head at a time, to the end of the
/// file -- nothing there claims the file durable past it -- and the file is
/// cut where it starts. Looked through a byte at a time, as the first
/// version of this change did, a 1 MB one was refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_page_lost_inside_an_unsynced_vector_record_is_cut() {
    let (dir, path) = tmp_path("vector-hole");
    let (good, all) = vector_file(&path, &["10", "s", "16000", "1", "1"]);
    let (big, end) = all[all.len() - 3];
    assert!(end - big > 4 << 20, "{big} {end}");
    let page = (big / 4096 + 300) * 4096;
    for (what, fill) in [("zeros", 0u8), ("stale bytes", 0x5a)] {
        let mut bad = good.clone();
        bad[page..page + 4096].fill(fill);
        cut_every_way(&path, &bad, big, 10, what);
    }
    cleanup(dir, path);
}

/// The same page lost from a 4 MiB record of vectors synced before the
/// records after it: the first of those claims the file durable past where
/// the record starts -- an fsync covered the page before that record was
/// written -- so the page changed after it was durable, and the open is
/// refused, the file left as it is. The record ends past the newest
/// record's claim, which is rounded down a page from its own start, so the
/// open checks it.
#[cfg(feature = "std-fs")]
#[test]
fn a_page_lost_inside_a_synced_vector_record_refuses_the_open() {
    let (dir, path) = tmp_path("vector-hole-synced");
    let (good, all) = vector_file(&path, &["10", "s", "16000", "s", "1", "1"]);
    let (big, end) = all[all.len() - 3];
    assert!(end - big > 4 << 20, "{big} {end}");
    let next = all[all.len() - 2].0;
    let page = (big / 4096 + 300) * 4096;
    let mut bad = good.clone();
    bad[page..page + 4096].fill(0);
    refused_every_way(
        &path,
        &bad,
        &format!(
            "the record at {big} fails its checksum, and the whole record at {next} says the \
             file was durable past it"
        ),
    );
    cleanup(dir, path);
}

/// A page lost from the head of a 4 MiB record of vectors on: no record
/// reads from its head, and its vectors are looked through a byte at a time
/// -- a twentieth of them read as heads -- for the next whole record. Synced
/// before the record after it, which claims the file durable past the lost
/// head: refused, naming both. Written since the last fsync, the record
/// after it claiming no more than the fsync before: a torn tail, cut where
/// the head was, which a version before checksums refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_head_lost_before_vectors_is_judged_by_the_records_after_them() {
    let (dir, path) = tmp_path("vector-head");
    let (good, all) = vector_file(&path, &["10", "s", "8000", "16000", "s", "1", "1"]);
    let (big, end) = all[all.len() - 3];
    assert!(end - big > 4 << 20, "{big} {end}");
    let next = all[all.len() - 2].0;
    let mut bad = good.clone();
    bad[big..big + 4096].fill(0);
    refused_every_way(
        &path,
        &bad,
        &format!(
            "no whole record starts at {big}, and the whole record at {next} says the file \
             was durable past it"
        ),
    );
    let (good, all) = vector_file(&path, &["10", "s", "8000", "16000", "1", "1"]);
    let (big, _) = all[all.len() - 3];
    let mut bad = good.clone();
    bad[big..big + 4096].fill(0);
    cut_every_way(&path, &bad, big, 8010, "the head lost, unsynced");
    cleanup(dir, path);
}

/// Stale bytes past the durable point that read as a record of no checksum
/// -- a newline is kind 10, a tab kind 9, a 4 a graph's whose field does
/// not read -- or as the counter's head, which is at the front alone:
/// judged as a head no record reads from, by the records after them.
/// Nothing after them claiming the file durable past them, they are cut;
/// read as a plain record after checked ones they were refused at once, a
/// stray 6 read as a counter moved the image's end, and a 4 was refused by
/// the walk that looks for each index's last graph before the load, its
/// field read as a name ("varint ended early", "invalid utf8": 2 or 3 of
/// 300 random stale tails in review). A head naming collection `u32::MAX`,
/// an id no create gives -- plain, or checked of kind 3 -- reads as no
/// record too: refused where its head was read past the walk's judgment of
/// it, it refused the open a version before had cut (the fuzz fix's
/// review). A checked one framed by its length whose sum fails is judged
/// from its end, as a version before judged it; one whole by its sum --
/// of a kind this version knows, or of one it does not -- is no crash's
/// leaving, and is refused naming what it holds: judged as a head no
/// record reads from, it was cut, the file truncated (the second review).
/// What a cut takes counts the records a walk frames in it, as a version
/// before counted them, a head naming that collection among them. Every
/// way an open reads a file alike, a look cutting nothing.
#[cfg(feature = "std-fs")]
#[test]
fn stale_bytes_past_the_durable_point_are_judged_as_damage() {
    let (dir, path) = tmp_path("stale-plain");
    let good = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "synced"}"#);
        db.sync().expect("sync");
        run(&mut db, r#"put t {a: "since"}"#);
        let good = written(&mut db, &path);
        drop(db);
        good
    };
    let (last, _) = *heads(&good).last().unwrap();
    let x = good.len();
    // A checked record naming collection `u32::MAX`, its kind 3 (a data
    // record's) or 15 (none this version knows), whole by its sum, and the
    // same with its sum's last byte flipped.
    let named =
        |kind| fennec_core::engine::record_claiming(kind, u32::MAX, b"", x as u64, x as u64);
    let torn = |kind| {
        let mut r = named(kind);
        *r.last_mut().unwrap() ^= 1;
        r
    };
    for (whole, says) in [
        (
            named(3),
            "a record names collection 4294967295, an id no create gives".to_string(),
        ),
        (named(15), format!("unknown record kind 143 at {x}")),
    ] {
        let mut bad = good.clone();
        bad.extend_from_slice(&whole);
        refused_every_way(&path, &bad, &says);
    }
    // Each tail; how many records a walk frames in it; and what it is
    // judged as by a whole record after it claiming the file durable past
    // it: no record's head -- the counter's away from the front, a plain
    // record naming a collection no create gives, a kind this version does
    // not know -- a plain record after checked ones, or a record failing
    // its sum.
    let (no_record, plain, fails) = ("no record", "plain", "fails");
    let stale: [(Vec<u8>, u64, &str); 9] = [
        (b"\n\0\x05hello".to_vec(), 1, plain),
        (b"\t\0\x03abc".to_vec(), 1, plain),
        (vec![6; 17], 0, no_record),
        (b"\x04\0\x05\xff\xff\xff\xff\xff".to_vec(), 1, plain),
        (b"\x04\x01\x03\x02\xc3\x28".to_vec(), 1, plain),
        (b"\n\xff\xff\xff\xff\x0f\x05hello".to_vec(), 1, no_record),
        (b"\x83\xff\xff\xff\xff\x0f\x05hello".to_vec(), 1, fails),
        (torn(3), 1, fails),
        (torn(15), 0, no_record),
    ];
    for (bytes, records, judged) in stale {
        let mut bad = good.clone();
        bad.extend_from_slice(&bytes);
        for way in ["mapped", "in-memory", "read-only"] {
            std::fs::write(&path, &bad).unwrap();
            let mut db = match way {
                "mapped" => fennec_core::fs::open(&path),
                "in-memory" => fennec_core::fs::open_in_memory(&path),
                _ => fennec_core::fs::open_read_only(&path),
            }
            .unwrap_or_else(|e| panic!("{bytes:?}, {way}: {e}"));
            assert_eq!(ids(&mut db, "t"), vec![1, 2], "{bytes:?}, {way}");
            let cut = db.cut_on_open().map(|c| (c.at, c.records));
            assert_eq!(cut, Some((x as u64, records)), "{bytes:?}, {way}");
            drop(db);
            let left = match way {
                "read-only" => bad.clone(),
                _ => cut_to(&good),
            };
            let file = std::fs::read(&path).unwrap();
            assert_eq!(crate::unforked(file, &left), left, "{bytes:?}, {way}");
        }
        // A whole record after them claiming the file durable past them:
        // they were durable once, and refused -- a plain record framed by
        // its length is then below the point that record's claim makes,
        // refused as a checked record whose high bit flipped is.
        let mut p = last + 1;
        let cid = varint(&good, &mut p) as u32;
        let len = varint(&good, &mut p) as usize;
        let body = &good[p..p + len - 1 - 4];
        let at = bad.len();
        let claiming = fennec_core::engine::record_claiming(3, cid, body, at as u64, at as u64);
        bad.extend_from_slice(&claiming);
        let past = format!("and the whole record at {at} says the file was durable past it");
        let says = match judged {
            "no record" => format!("no whole record starts at {x}, {past}"),
            "fails" => format!("the record at {x} fails its checksum, {past}"),
            _ => format!("the record at {x} carries no checksum, after records that do"),
        };
        refused_every_way(&path, &bad, &says);
    }
    cleanup(dir, path);
}

/// A checked record of a kind this version knows naming collection
/// `u32::MAX`, its sum failing, at the end of a file whose records so far
/// carry no sum -- the magic and the counter alone, an empty database's
/// image, or a file a version before checksums wrote -- is a torn tail and
/// cut, as after checked records, and so is one zeros follow to the end: a
/// version before read it as the file's first checked record, judged it
/// by its sum and cut it. The walk refuses such a head by the collection
/// it names, and the load judged what stopped its walk only once a record
/// had carried a sum, so it refused the open by name ("a record names
/// collection 4294967295") where a crash's stale bytes start at a record's
/// head on a block's boundary (the fuzz fix's third review). Whole by its
/// sum it is no crash's leaving, and is refused by name as before; so is
/// one in the middle of such a file, plain records after it, whatever its
/// sum, nothing cut: nothing there tells a crash's tail from damage, and
/// judged, it was cut with every record after it, as a version before cut
/// it (the third review's check). A checked head of a kind this version
/// does not know is refused by its number at the end of such a file, its
/// sum failing or not, as every version refused it there: a later
/// version's kind (a decision taken).
#[cfg(feature = "std-fs")]
#[test]
fn a_torn_tail_naming_an_unmade_collection_is_cut_in_a_file_of_no_sums() {
    let (dir, path) = tmp_path("stale-no-sums");
    // A file a version before checksums wrote, and what a write after it
    // appended: plain records to follow a head in its middle.
    let (old, after) = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "one"}"#);
        run(&mut db, r#"put t {a: "two"}"#);
        let file = without_sums(&written(&mut db, &path));
        run(&mut db, r#"put t {a: "three"}"#);
        let more = without_sums(&written(&mut db, &path));
        drop(db);
        assert!(more.len() > file.len() && more.starts_with(&file));
        let after = more[file.len()..].to_vec();
        (file, after)
    };
    let says = "a record names collection 4294967295, an id no create gives";
    let review = b"\x83\xff\xff\xff\xff\x0f\x05hello".to_vec();
    let failing = |x: usize| {
        let mut r = fennec_core::engine::record_claiming(3, u32::MAX, b"", x as u64, x as u64);
        *r.last_mut().unwrap() ^= 1;
        r
    };
    let zeroed = |r: &[u8]| [r, &[0u8; 9][..]].concat();
    // The magic, then the counter's head: a base of 0, an image of no bytes.
    let mut empty = old[..8].to_vec();
    empty.push(6);
    empty.extend_from_slice(&[0; 16]);
    for (good, rows) in [(empty, None), (old.clone(), Some(vec![1, 2]))] {
        let x = good.len();
        let torn = failing(x);
        // (a), (b): at the file's end, or zeros after it to the end.
        for tail in [review.clone(), torn.clone(), zeroed(&review), zeroed(&torn)] {
            let mut bad = good.clone();
            bad.extend_from_slice(&tail);
            for way in ["mapped", "in-memory", "read-only"] {
                let open = |p: &std::path::Path| match way {
                    "mapped" => fennec_core::fs::open(p),
                    "in-memory" => fennec_core::fs::open_in_memory(p),
                    _ => fennec_core::fs::open_read_only(p),
                };
                let what = format!("{x} bytes, then {tail:?}, {way}");
                std::fs::write(&path, &bad).unwrap();
                let mut db = open(&path).unwrap_or_else(|e| panic!("{what}: {e}"));
                match &rows {
                    Some(rows) => assert_eq!(&ids(&mut db, "t"), rows, "{what}"),
                    None => assert!(db.collection_names().is_empty(), "{what}"),
                }
                let cut = db.cut_on_open().map(|c| (c.at, c.records));
                assert_eq!(cut, Some((x as u64, 1)), "{what}");
                drop(db);
                if way == "read-only" {
                    assert_eq!(std::fs::read(&path).unwrap(), bad, "{what}");
                    continue;
                }
                // Cut, and opened again as it was before the tail.
                assert_eq!(
                    crate::unforked(std::fs::read(&path).unwrap(), &good),
                    good,
                    "{what}"
                );
                let db = open(&path).unwrap_or_else(|e| panic!("{what}, again: {e}"));
                assert_eq!(db.cut_on_open(), None, "{what}, again");
            }
        }
        // (c) Whole by its sum: refused by name.
        let mut bad = good.clone();
        bad.extend_from_slice(&fennec_core::engine::record_claiming(
            3,
            u32::MAX,
            b"",
            x as u64,
            x as u64,
        ));
        refused_every_way(&path, &bad, says);
        // (d) A kind this version does not know, 15 with a one-byte claim:
        // refused by the byte it starts with, its sum failing or holding.
        let unknown = fennec_core::engine::record_claiming(15, 0, b"", x as u64, x as u64);
        assert_eq!(unknown[0], 143);
        let mut torn = unknown.clone();
        *torn.last_mut().unwrap() ^= 1;
        for tail in [torn, unknown] {
            let mut bad = good.clone();
            bad.extend_from_slice(&tail);
            refused_every_way(&path, &bad, &format!("unknown record kind 143 at {x}"));
        }
    }
    // (e) In the middle of the old file, a plain record after it: refused
    // by name whatever its sum, the file left as it was.
    for head in [review, failing(old.len())] {
        let bad = [&old[..], &head[..], &after[..]].concat();
        refused_every_way(&path, &bad, says);
    }
    cleanup(dir, path);
}

/// A torn tail is cut before a byte of its documents is read. What the
/// fuzz fix refuses in a document an open reads -- a point 64 lists down
/// (`codec::decode_point`, met skipping the fields before a vector), a
/// stored vector's count past its bytes (`Store::read_vector_into`), both
/// read where the open restores an `@hnsw` graph and takes the writes
/// after it -- in the last record, past the durable point and failing its
/// sum, is cut with the rest of that record, the rows before it kept; only
/// summed whole does that record refuse the open, naming what it holds.
/// A sparse vector's numbers (`codec::decode_at`) no open reads at all.
#[cfg(feature = "std-fs")]
#[test]
fn a_torn_tail_is_cut_before_its_documents_are_read() {
    let (dir, path) = tmp_path("torn-docs");
    // 63 lists around a text of 17 bytes: `[TAG_TEXT, 17, ..17]`, the 19
    // bytes `[TAG_LIST, 1, TAG_GEO, ..16]` take, 64 lists around a point.
    let mut deep = String::from("'abcdefghijklmnopq'");
    for _ in 0..63 {
        deep = format!("[{deep}]");
    }
    let (good, last) = {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection v (m json, e vector<4> @hnsw)");
        run(&mut db, "put v {m: 1, e: [1, 2, 3, 4]}");
        // An image holding the graph, which the open restores, reading the
        // vectors of the documents written after it (`read_vector_into`;
        // building the graph anew, it decodes them).
        run(&mut db, "compact v");
        let last = written(&mut db, &path).len();
        run(
            &mut db,
            &format!("put v {{m: {deep}, e: [0.5, 0.25, 1, 2]}}"),
        );
        let good = written(&mut db, &path);
        drop(db);
        (good, last)
    };
    let find = |what: &[u8]| {
        last + good[last..]
            .windows(what.len())
            .position(|w| w == what)
            .unwrap_or_else(|| panic!("{what:?} in the last record"))
    };
    let text = find(b"abcdefghijklmnopq") - 2;
    let mut point = vec![7, 1, 15];
    point.extend_from_slice(&13.4f64.to_le_bytes());
    point.extend_from_slice(&52.5f64.to_le_bytes());
    let vector = find(&[6, 4, 0, 0, 0, 0x3f]) + 1;
    // A count of 2^62 over the count's byte and the first two `f32`s.
    let count = [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x40];
    for (at, bytes, says) in [
        (text, &point[..], "a value nests more than 64 levels deep"),
        (vector, &count[..], "vector outside the segment"),
    ] {
        let mut bad = good.clone();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        for way in ["mapped", "in-memory"] {
            std::fs::write(&path, &bad).unwrap();
            let mut db = match way {
                "mapped" => fennec_core::fs::open(&path),
                _ => fennec_core::fs::open_in_memory(&path),
            }
            .unwrap_or_else(|e| panic!("{says}, {way}: {e}"));
            assert_eq!(ids(&mut db, "v"), vec![1], "{says}, {way}");
            assert_eq!(db.cut_on_open().map(|c| c.at), Some(last as u64));
            drop(db);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                cut_to(&good[..last]),
                "{says}, {way}"
            );
        }
        assert!(fennec_core::engine::resum(&mut bad, at));
        refused_every_way(&path, &bad, says);
    }
    cleanup(dir, path);
}

/// A close's mark, appended with no fsync of its own, torn by a power cut
/// after the close -- cut short, or its bytes zeros -- is cut and not said
/// as a cut: it was no write, and everything before it was durable. The
/// cut is marked as any is, the mark whole again.
#[cfg(feature = "std-fs")]
#[test]
fn a_torn_close_mark_is_cut_unsaid() {
    let (dir, path) = tmp_path("torn-mark");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "one"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    let mark = good.len() - 8;
    assert_eq!(good[mark], 0x80 | 14, "the close's mark");
    let mut zeroed = good.clone();
    zeroed[mark + 3..].fill(0);
    for bad in [
        good[..mark + 3].to_vec(),
        zeroed,
        good[..mark].iter().chain(&[0; 8]).copied().collect(),
    ] {
        std::fs::write(&path, &bad).unwrap();
        let mut db = fennec_core::fs::open(&path).expect("open");
        assert_eq!(ids(&mut db, "t"), vec![1]);
        assert!(db.cut_on_open().is_none(), "{:?}", db.cut_on_open());
        drop(db);
        // Cut, and marked after the cut (`fs::FileSink::cut`): the same
        // eight bytes where the torn ones were, and none more at the
        // close, nothing written since -- but the history the open forked,
        // the file not stopped clean, and the close's mark after it.
        assert_eq!(crate::unforked(std::fs::read(&path).unwrap(), &good), good);
    }
    cleanup(dir, path);
}

/// After a record carrying a checksum, every record does: one with none
/// is a checked record's kind bit flipped -- read so, its claim and sum
/// would be read as its body -- and refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_record_without_a_checksum_after_one_with_refuses_the_open() {
    let (dir, path) = tmp_path("bit-flipped");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "one"}"#);
        run(&mut db, r#"put t {a: "two"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    let all = heads(&good);
    let at = all[2].0;
    let mut bad = good.clone();
    bad[at] &= 0x7f;
    refused_every_way(
        &path,
        &bad,
        &format!("the record at {at} carries no checksum, after records that do"),
    );
    cleanup(dir, path);
}

/// After a record whose checksum holds, zeros from the next head to the end
/// are a torn tail whatever that record's last byte: the record ends where
/// it says. Without a checksum, a zero last byte left the zeros refused
/// (`a_zero_head_after_a_zero_byte_without_a_checksum_is_cut_only_at_the_image_end`).
#[cfg(feature = "std-fs")]
#[test]
fn zeros_after_a_checked_record_are_cut_whatever_its_last_byte() {
    use std::io::Write;
    let (dir, path) = tmp_path("zero-sum");
    let mut db = fennec_core::fs::open(&path).expect("open");
    run(&mut db, "create collection t (n int)");
    // A record whose checksum's last byte is 0: one in 256.
    let mut n = 0;
    loop {
        run(&mut db, &format!("put t {{n: {n}}}"));
        // Into the file, with no fsync: the bytes are what is looked at.
        db.write_out().expect("write out");
        if std::fs::read(&path).unwrap().last() == Some(&0) {
            break;
        }
        n += 1;
        assert!(n < 5000, "no record ended in a zero byte");
    }
    drop(db);
    let whole = std::fs::read(&path).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    f.write_all(&[0; 4096]).unwrap();
    drop(f);
    let mut db = fennec_core::fs::open(&path).expect("zeros after a checked record");
    assert_eq!(ids(&mut db, "t").len(), n + 1);
    let left = std::fs::read(&path).unwrap();
    assert_eq!(
        crate::unforked(left, &cut_to(&whole)),
        cut_to(&whole),
        "cut, marked"
    );
    drop(db);
    cleanup(dir, path);
}

/// A file written before records carried checksums opens as it did, its
/// image and its tail, mapped and in memory, and takes writes, which carry
/// one: a file of both kinds opens.
#[cfg(feature = "std-fs")]
#[test]
fn a_file_without_checksums_opens_and_takes_checked_records() {
    let (dir, path) = tmp_path("before-sums");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text, n int @sorted)");
        run(&mut db, "create collection u (b text @hash)");
        run(&mut db, r#"put t [{a: "one", n: 1}, {a: "two", n: 2}]"#);
        db.checkpoint().expect("checkpoint");
        run(&mut db, r#"put t {a: "three", n: 3}"#);
        run(&mut db, "del t where n = 1");
        run(&mut db, r#"put u {b: "x"}"#);
        db.sync().expect("sync");
    }
    let checked = std::fs::read(&path).unwrap();
    let plain = without_sums(&checked);
    assert!(plain.len() < checked.len());
    for way in ["mapped", "in-memory"] {
        std::fs::write(&path, &plain).unwrap();
        let open = |p: &std::path::Path| match way {
            "mapped" => fennec_core::fs::open(p),
            _ => fennec_core::fs::open_in_memory(p),
        };
        {
            let mut db = open(&path).unwrap_or_else(|e| panic!("{way}: {e}"));
            assert_eq!(ids(&mut db, "t"), vec![2, 3], "{way}");
            assert_eq!(ids(&mut db, "u"), vec![1], "{way}");
            let file = std::fs::read(&path).unwrap();
            assert_eq!(crate::unforked(file, &plain), plain, "{way}: not cut");
            run(&mut db, r#"put t {a: "four", n: 4}"#);
            db.sync().expect("sync");
        }
        let both = std::fs::read(&path).unwrap();
        assert_eq!(&both[..plain.len()], &plain[..]);
        assert_eq!(
            both[plain.len()] & 0x80,
            0x80,
            "{way}: the new record is checked"
        );
        let mut db = open(&path).expect("a file of both kinds");
        assert_eq!(ids(&mut db, "t"), vec![2, 3, 4], "{way}");
        run(&mut db, "compact");
        drop(db);
        fennec_core::engine::check_records(&std::fs::read(&path).unwrap())
            .expect("the compacted file is checked whole");
        let mut db = open(&path).expect("compacted");
        assert_eq!(ids(&mut db, "t"), vec![2, 3, 4], "{way}");
    }
    cleanup(dir, path);
}

/// `file` as a version before checksums wrote it: each record's claim and
/// checksum and its kind's bits taken off, its length its body's, a close's
/// mark left out, and the image's length put right -- an old file, made of
/// what this build wrote.
#[cfg(feature = "std-fs")]
fn without_sums(file: &[u8]) -> Vec<u8> {
    let mut out = file[..8].to_vec();
    let mut pos = 8;
    // Where the image's length is in `out`, and where the image ends in
    // `file`.
    let mut image: Option<(usize, usize)> = None;
    while pos < file.len() {
        if file[pos] == 6 {
            let len = u64::from_le_bytes(file[pos + 9..pos + 17].try_into().unwrap());
            out.extend_from_slice(&file[pos..pos + 17]);
            image = Some((out.len() - 8, pos + 17 + len as usize));
            pos += 17;
        } else {
            let kind = file[pos];
            let mut p = pos + 1;
            let cid = varint(file, &mut p);
            let len = varint(file, &mut p) as usize;
            let (kind, trailer) = match kind & 0x80 {
                0 => (kind, 0),
                _ => (kind & 0x1f, ((kind >> 5) & 3) as usize + 1 + 4),
            };
            let body = &file[p..p + len - trailer];
            if kind != 14 {
                out.push(kind);
                fennec_core::codec::put_uvarint(&mut out, cid);
                fennec_core::codec::put_uvarint(&mut out, body.len() as u64);
                out.extend_from_slice(body);
            }
            pos = p + len;
        }
        if let Some((at, end)) = image {
            if pos == end {
                let n = (out.len() - (at + 8)) as u64;
                out[at..at + 8].copy_from_slice(&n.to_le_bytes());
            }
        }
    }
    out
}

/// In a file written before checksums, a record may end in a zero byte of
/// its own -- here an int 0 -- and a zero head after one cannot be told
/// from the disk's zeros starting inside it: cut only at the image's end,
/// which a whole image is renamed into place to be whatever its last byte;
/// in the tail, refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_zero_head_after_a_zero_byte_without_a_checksum_is_cut_only_at_the_image_end() {
    use std::io::Write;
    for way in ["mapped", "in-memory"] {
        let (dir, path) = tmp_path(&format!("zero-byte-{way}"));
        let open = |p: &std::path::Path| match way {
            "mapped" => fennec_core::fs::open(p),
            _ => fennec_core::fs::open_in_memory(p),
        };
        let zeros = |p: &std::path::Path| {
            let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
            f.write_all(&[0; 4096]).unwrap();
        };
        let unsum = |p: &std::path::Path| {
            let plain = without_sums(&std::fs::read(p).unwrap());
            std::fs::write(p, plain).unwrap();
        };
        {
            let mut db = open(&path).expect("open");
            run(&mut db, "create collection t (n int)");
            run(&mut db, "put t {n: 0}");
            db.checkpoint().expect("checkpoint");
            db.sync().expect("sync");
        }
        unsum(&path);
        let image = std::fs::read(&path).unwrap();
        assert_eq!(image.last(), Some(&0), "{way}: the image's last byte");
        zeros(&path);
        {
            let mut db = open(&path).expect("zeros at the image's end");
            assert_eq!(ids(&mut db, "t"), vec![1], "{way}");
            assert_eq!(std::fs::read(&path).unwrap(), image, "{way}: not cut");
            run(&mut db, "put t {n: 0}");
            db.sync().expect("sync");
        }
        unsum(&path);
        let tail = std::fs::read(&path).unwrap();
        assert_eq!(tail.last(), Some(&0), "{way}: the tail's last byte");
        zeros(&path);
        let bad = std::fs::read(&path).unwrap();
        let err = open(&path).err().expect("a zero head after a zero byte");
        let says = format!("unknown record kind 0 at {}", tail.len());
        assert!(err.to_string().contains(&says), "{way}: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), bad, "{way}: the open wrote");
        cleanup(dir, path);
    }
}

/// A record cut short inside the checkpoint image is not a crash's torn
/// tail -- an image is written beside the file and renamed over it whole --
/// but a damaged or truncated file. The open refuses it and leaves every
/// byte where it was: cut there as a torn tail is, one flipped bit in an
/// image's length deleted every record after it, intact ones included.
#[cfg(feature = "std-fs")]
#[test]
fn a_record_cut_short_inside_the_image_refuses_the_open_and_cuts_nothing() {
    let (dir, path) = tmp_path("torn-image");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "one"}"#);
        run(&mut db, r#"put t {a: "two"}"#);
        db.checkpoint().expect("checkpoint");
        run(&mut db, r#"put t {a: "three"}"#);
        db.sync().expect("sync");
    }
    let good = std::fs::read(&path).unwrap();
    // The counter header, then the image's records: find its data record
    // and have its length promise more than the file holds.
    let mut pos = 8 + 17;
    let data = loop {
        let kind = good[pos];
        let mut p = pos + 1;
        let _cid = varint(&good, &mut p);
        let len_at = p;
        let len = varint(&good, &mut p);
        if kind & 0x1f == 3 {
            break len_at;
        }
        pos = p + len as usize;
    };
    assert_eq!(good[data] & 0x80, 0, "a one-byte length");
    let mut bad = good.clone();
    bad[data] = 0x7f;
    std::fs::write(&path, &bad).unwrap();
    let err = fennec_core::fs::open(&path)
        .err()
        .expect("the damaged image opened");
    assert!(err.to_string().contains("checkpoint image"), "{err}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bad,
        "the open wrote to the file"
    );

    // A file cut between two of the image's records: every record there is
    // whole, and only the image's stated length can tell.
    std::fs::write(&path, &good[..data - 2]).unwrap();
    let err = fennec_core::fs::open(&path)
        .err()
        .expect("the truncated image opened");
    assert!(err.to_string().contains("checkpoint image"), "{err}");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), (data - 2) as u64);

    // Mended, every row is there, the one after the image included.
    std::fs::write(&path, &good).unwrap();
    let mut db = fennec_core::fs::open(&path).expect("the mended file");
    assert_eq!(ids(&mut db, "t"), vec![1, 2, 3]);
    cleanup(dir, path);
}

/// The counter's head at the front of a file, cut short, refuses the open
/// by name every way a file is read: a rewrite writes it whole or not at
/// all, so its bytes running out are no crash's torn tail. The walk reads
/// it as `record_at` reads a record handed whole, where it reads every
/// other head once, judging it and making its record of the one read
/// (`whole_record`); a load's walk stops at what refuses it, and the load
/// refuses the open with what the walk would have said, nothing before it
/// carrying a sum.
#[cfg(feature = "std-fs")]
#[test]
fn a_counter_head_cut_short_refuses_the_open_by_name() {
    let (dir, path) = tmp_path("torn-counter");
    let says = "truncated counter header";
    // The magic and the counter's kind, then none, 9 or 15 of the 16 bytes
    // after it.
    for kept in [0, 9, 15] {
        let mut bad = fennec_core::engine::MAGIC.to_vec();
        bad.push(6);
        bad.extend_from_slice(&vec![0; kept]);
        match Database::new().load(&bad) {
            Err(e) => assert!(e.to_string().contains(says), "load: {e}"),
            Ok(_) => panic!("load: read, where it is {says}"),
        }
        refused_every_way(&path, &bad, says);
    }
    cleanup(dir, path);
}

#[cfg(feature = "std-fs")]
fn varint(b: &[u8], p: &mut usize) -> u64 {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let byte = b[*p];
        *p += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return v;
        }
        shift += 7;
    }
}

/// A tool that only looks at a file -- `fennec types` -- opens it read-only:
/// a server may be in the middle of appending to it, and from outside that
/// looks like a torn last record. Nothing is cut, created or written, and a
/// write is refused.
#[cfg(feature = "std-fs")]
#[test]
fn a_read_only_open_leaves_the_file_as_it_is() {
    use std::io::Write;
    let (dir, path) = tmp_path("read-only");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection t (a text)");
        run(&mut db, r#"put t {a: "before"}"#);
        db.sync().expect("sync");
    }
    // A record the writer has only half appended.
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    f.write_all(&[3, 1, 100, 0, 1, 2]).unwrap();
    drop(f);
    let before = std::fs::read(&path).unwrap();
    let mut db = fennec_core::fs::open_read_only(&path).expect("read-only open");
    assert_eq!(ids(&mut db, "t"), vec![1]);
    let err = db
        .execute(&fennec_ql::parse_one(r#"put t {a: "no"}"#).unwrap())
        .expect_err("a write went through");
    assert!(
        matches!(err, fennec_core::error::Error::ReadOnly(_)),
        "{err}"
    );
    drop(db);
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let missing = dir.join("missing.fennec");
    assert!(fennec_core::fs::open_read_only(&missing).is_err());
    assert!(!missing.exists(), "the read-only open created the file");
    cleanup(dir, path);
}

/// Dropping a collection must not make the file unopenable.
///
/// The `drop` record carries a length field like every other one (even
/// though its body is empty). If the read side does not skip it, the
/// leftover `0` byte is read as a record kind and the *whole* database fails
/// to open with "unknown record kind 0". Since the snapshot path never
/// writes a `drop` record, it fixes itself after a `compact` or a
/// `checkpoint`; the bug only shows up in the raw tail.
#[cfg(feature = "std-fs")]
#[test]
fn dropping_a_collection_keeps_the_file_readable() {
    let (dir, path) = tmp_path("drop");
    {
        let mut db = fennec_core::fs::open(&path).expect("open");
        run(&mut db, "create collection a (x text)");
        run(&mut db, r#"put a {x: "one"}"#);
        run(&mut db, "drop collection a");
        run(&mut db, "create collection b (y text)");
        run(&mut db, r#"put b {y: "two"}"#);
        db.sync().expect("sync");
    }

    let mut db = fennec_core::fs::open(&path).expect("reopen");
    assert_eq!(names(&mut db), vec!["b".to_string()]);
    assert_eq!(ids(&mut db, "b"), vec![1]);
    cleanup(dir, path);
}

/// A database opened through a symbolic link -- one made before its file,
/// relative, as `ln -s` makes one -- is the file the link leads to
/// (`fs::resolved`): a compact and a checkpoint rename their image over
/// that file and leave the link a link. Renamed over the link, the image
/// was a file of its own, and a second opener through the link wrote
/// beside the first. On Windows a file's link needs
/// `SeCreateSymbolicLinkPrivilege`, which CI's account holds and a
/// developer's without Developer Mode may not: there the test says so.
#[cfg(all(any(unix, windows), feature = "std-fs"))]
#[test]
fn a_rewrite_through_a_link_renames_over_the_file_it_leads_to() {
    let (dir, real) = tmp_path("link");
    let link = dir.join("link.fennec");
    let _ = std::fs::remove_file(&link);
    #[cfg(unix)]
    std::os::unix::fs::symlink("data.fennec", &link).expect("link");
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file("data.fennec", &link) {
        // ERROR_PRIVILEGE_NOT_HELD
        assert_eq!(e.raw_os_error(), Some(1314), "{e}");
        println!("no symbolic link made here, the privilege not held: {e}");
        return;
    }
    assert_eq!(fennec_core::fs::resolved(&link), real);
    let is_link = || {
        std::fs::symlink_metadata(&link)
            .expect("link")
            .file_type()
            .is_symlink()
    };
    let mut db = fennec_core::fs::open(&link).expect("open");
    run(
        &mut db,
        "create collection n (i int); put n {i: 1}; put n {i: 2}; del n where i = 1; compact",
    );
    assert!(is_link(), "the compact renamed over the link");
    run(&mut db, "put n {i: 3}");
    db.checkpoint().expect("checkpoint");
    assert!(is_link(), "the checkpoint renamed over the link");
    run(&mut db, "put n {i: 4}");
    drop(db);
    let mut db = fennec_core::fs::open(&real).expect("open");
    assert_eq!(ids(&mut db, "n").len(), 3);
    drop(db);
    let _ = std::fs::remove_file(link);
    cleanup(dir, real);
}
