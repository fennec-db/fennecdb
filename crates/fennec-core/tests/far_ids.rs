//! A row's id is any number from 1 to 2^63 - 1 its writer gives it, so a set
//! of rows may lie as far apart as those do: what holds one takes room for
//! its rows, never for the ids between them, on a primary, a replica and a
//! file opened again.

use fennec_core::prelude::*;
use fennec_core::query::FacetValues;
use std::sync::{Arc, Mutex};

/// The records a primary appended, as its feed ships them.
#[derive(Clone, Default)]
struct Feed(Arc<Mutex<Vec<u8>>>);

impl Sink for Feed {
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

fn run(db: &mut Database, sql: &str, params: &[Value]) -> fennec_core::error::Result<Response> {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), params)
}

fn exec(db: &mut Database, sql: &str, params: &[Value]) {
    run(db, sql, params).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn answer(db: &Database, sql: &str) -> ResultSet {
    let r = db.query(&fennec_ql::parse_one(sql).expect("parse"), &[]);
    let r = r.unwrap_or_else(|e| panic!("{sql}: {e}"));
    r.rows().unwrap().clone()
}

/// `docs`, each an id and its fields, as `put <c> $1` takes them.
fn put(db: &mut Database, c: &str, docs: impl Iterator<Item = (u64, Vec<(&'static str, Value)>)>) {
    let docs = docs.map(|(id, fields)| {
        let id = ("id".to_string(), Value::Int(id as i64));
        let fields = fields.into_iter().map(|(k, v)| (k.to_string(), v));
        Value::object([id].into_iter().chain(fields).collect()).expect("a document")
    });
    exec(db, &format!("put {c} $1"), &[Value::List(docs.collect())]);
}

/// Every facet over a filtered set, through its index and reading the rows,
/// counts what a `group` and a filter each range count alone, wherever the
/// ids lie: a row of 2^52 among 2 000 -- an app's snowflake ids, a page's
/// row not yet sent -- asked main's set for a bit each up to it, 562 TB, and
/// the process aborted.
#[test]
fn a_facet_counts_rows_whose_ids_lie_far_apart() {
    let near = || 1..2_000u64;
    let sets: [Vec<u64>; 5] = [
        near().chain([1 << 52]).collect(),
        near()
            .chain([9_000_000_000_000_000, i64::MAX as u64 - 1])
            .collect(),
        near().map(|i| i * 1_000_003).collect(),
        // A millisecond's clock and a hash's bits as ids.
        near().map(|i| 1_766_000_000_000 + i * 977).collect(),
        near()
            .map(|i| i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 1)
            .collect(),
    ];
    for ids in sets {
        let mut db = Database::new();
        for (c, own) in [
            ("t", ["@hash", "@sorted", "@hash"]),
            ("plain", ["", "", ""]),
        ] {
            let [g, n, w] = own;
            let made = format!("create collection {c} (g text {g}, n int {n}, w text nocase {w})");
            exec(&mut db, &made, &[]);
            put(
                &mut db,
                c,
                ids.iter().enumerate().map(|(i, &id)| {
                    let w = ["Red", "red", "blue"][i % 3];
                    (
                        id,
                        vec![
                            ("g", Value::Text(format!("g{}", i % 7))),
                            ("n", Value::Int(i as i64 % 100)),
                            ("w", Value::Text(w.into())),
                        ],
                    )
                }),
            );
        }
        let sql = "where n >= 10 facet g, w, n ranges [0, 20, 50, 100]";
        let facets = |c: &str| answer(&db, &format!("get {c} {sql}")).facets;
        let by_index: Vec<FacetValues> = facets("t");
        assert_eq!(by_index, facets("plain"), "{:?}", ids.last());
        let of = |field: &str| by_index.iter().find(|f| f.field == field).expect("a facet");
        for (value, n) in &of("g").values {
            let Value::Text(g) = value else {
                panic!("{value:?}")
            };
            let rows = answer(&db, &format!("get t where n >= 10 and g = '{g}'")).rows;
            assert_eq!(rows.len() as u64, *n, "{g}");
        }
        let counts: Vec<u64> = of("n").values.iter().map(|v| v.1).collect();
        assert_eq!(counts.iter().sum::<u64>() as usize, {
            answer(&db, "get t where n >= 10").rows.len()
        });
    }
}

/// 20 000 rows 4 096 ids apart, written in one `put`, applied by a replica,
/// opened from an image and compacted, each with a text and a vector index
/// beside them: 2 KB of memory a row and a few MB in all of them, where
/// their id index and documents' maps held a slot for every id between --
/// 80 KB a row, 1.6 GB of a 600 KB request.
#[test]
fn rows_a_gap_apart_take_no_room_for_the_ids_between() {
    let made = [
        "create collection t (s text @text, v vector<2> @hnsw)",
        "create collection plain (n int)",
    ];
    let feed = Feed::default();
    let mut primary = Database::with_sink(Box::new(feed.clone()));
    for sql in made {
        exec(&mut primary, sql, &[]);
    }
    let ids = || (1..=20_000u64).map(|i| i * 4_096);
    put(&mut primary, "plain", ids().map(|id| (id, vec![])));
    let few = || ids().take(4_000);
    put(
        &mut primary,
        "t",
        few().map(|id| {
            let v = Value::Vector(vec![(id >> 12) as f32, 1.0]);
            (id, vec![("s", Value::Text("fox".into())), ("v", v)])
        }),
    );
    let held = |db: &Database, what: &str| {
        let bytes = db.memory_bytes();
        assert!(bytes < 32 << 20, "{what}: {bytes} bytes");
        let of = |sql: &str| -> Vec<u64> { answer(db, sql).rows.iter().map(|r| r.id).collect() };
        assert_eq!(of("get plain"), ids().collect::<Vec<_>>(), "{what}");
        assert_eq!(of("get t"), few().collect::<Vec<_>>(), "{what}");
        assert_eq!(
            of("get t match s 'fox' limit 3"),
            few().take(3).collect::<Vec<_>>()
        );
        assert_eq!(of("get t near v [9000, 1] limit 1").len(), 1, "{what}");
        assert_eq!(of("get plain where id = 40960000"), [40_960_000], "{what}");
    };
    held(&primary, "the primary");
    let mut replica = Database::new();
    replica.apply(&feed.0.lock().unwrap()).expect("apply");
    held(&replica, "a replica");
    let mut opened = Database::new();
    opened.load(&primary.snapshot()).expect("open");
    held(&opened, "opened");
    exec(&mut opened, "del plain where id = 4096", &[]);
    put(&mut opened, "plain", [(4_096, vec![])].into_iter());
    exec(&mut opened, "compact", &[]);
    held(&opened, "compacted");
}

/// The last id there is: a row takes it, and no new row one past it, which
/// read back as a negative number no statement could name -- refused, the
/// block put back, on the database that wrote it and on one opened from its
/// file, while a row given an id of its own still goes in.
#[test]
fn no_new_row_is_given_an_id_past_the_last() {
    let last = i64::MAX as u64;
    let mut db = Database::new();
    exec(&mut db, "create collection t (n int)", &[]);
    put(&mut db, "t", [(last - 1, vec![])].into_iter());
    exec(&mut db, "put t {n: 1}", &[]);
    let ids =
        |db: &Database| -> Vec<u64> { answer(db, "get t").rows.iter().map(|r| r.id).collect() };
    assert_eq!(ids(&db), [last - 1, last]);
    let mut opened = Database::new();
    opened.load(&db.snapshot()).expect("open");
    for db in [&mut db, &mut opened] {
        for sql in [
            "put t {n: 2}",
            "insert into t (n) values (2)",
            "put t [{id: 7}, {n: 2}]",
        ] {
            let said = run(db, sql, &[]).expect_err(sql).to_string();
            assert!(
                said.contains("the last id there is, 9223372036854775807"),
                "{said}"
            );
            assert_eq!(ids(db), [last - 1, last], "{sql}");
        }
        exec(db, "put t {id: 7, n: 2}", &[]);
        exec(db, "del t where id = 9223372036854775807", &[]);
        assert_eq!(ids(db), [7, last - 1]);
    }
}
