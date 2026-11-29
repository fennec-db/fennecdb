//! The text index's lengths and the graph's nodes (`DocMap`, `store.rs`)
//! in a collection whose ids climb while its oldest rows go -- a queue, an
//! outbox, `sessions` under `@ttl` -- through the engine: their bytes held
//! to the live rows, not to every id the collection ever gave, and their
//! floors cut where the id index's is, never inside a block or a record.

use super::*;
use crate::schema::{Field, TextIndexSpec, VectorIndexSpec};
use crate::store::DocMap;
use crate::value::VecPrec;

/// `q`: a `@text` field and a graph over four dimensions.
fn made(db: &mut Database) {
    let schema = Schema::new(
        "q",
        vec![
            Field::new("body", DataType::Text).indexed(IndexKind::Text(TextIndexSpec::default())),
            Field::new("v", DataType::Vector(4, VecPrec::F32))
                .indexed(IndexKind::Vector(VectorIndexSpec::default().resolved())),
        ],
    )
    .expect("schema");
    db.execute(&Statement::CreateCollection {
        schema,
        if_not_exists: false,
    })
    .expect("create");
}

/// A new row, its id the next one given: `k`'s words and a vector of its own.
fn inserted(db: &mut Database, k: u64) {
    let v = vec![k as f32, (k % 7) as f32 + 1.0, (k % 13) as f32, 0.5];
    db.execute(&Statement::Put {
        collection: "q".into(),
        docs: vec![vec![
            (
                "body".into(),
                Expr::Lit(Value::Text(format!("w{} common", k % 50))),
            ),
            ("v".into(), Expr::Lit(Value::Vector(v))),
        ]],
        docs_param: None,
        insert: true,
        if_absent: false,
        else_set: None,
        require: None,
        pick: None,
    })
    .expect("insert");
}

fn deleted(db: &mut Database, id: DocId) {
    db.execute(&Statement::Delete {
        collection: "q".into(),
        filter: Some(Expr::Cmp(
            CmpOp::Eq,
            Box::new(Expr::Field("id".into())),
            Box::new(Expr::Lit(Value::Int(id as i64))),
        )),
        require: None,
        pick: None,
    })
    .expect("del");
}

/// `q`'s lengths and its graph's nodes.
fn doc_maps(db: &Database) -> (&DocMap, &DocMap) {
    let c = db.collection("q").expect("q");
    let text = c.texts.get("body").and_then(Derived::built).expect("text");
    let graph = c.vectors.get("v").expect("graph");
    (text.lengths(), graph.doc_nodes())
}

/// Each map's floor and the ids below it, and how many ids it holds.
fn floors(db: &Database) -> [(DocId, usize, usize); 2] {
    let (t, g) = doc_maps(db);
    [
        (t.floor().0, t.floor().1, t.len()),
        (g.floor().0, g.floor().1, g.len()),
    ]
}

fn filled(db: &mut Database, n: u64) {
    made(db);
    for k in 1..=n {
        inserted(db, k);
    }
}

/// 500 live rows while 20 000 ids are given (`FENNEC_DOC_FLOOR_GIVEN`
/// more), a row in and the oldest out: each map's bytes, printed as the
/// ids climb, stay within four times the live rows' slots -- a cut leaves
/// the live rows and at most their run again past main's room, which the
/// next row doubles -- where main's grew a slot for every id given,
/// 131 072 bytes each at 20 000.
#[test]
fn a_climbing_collections_doc_maps_hold_its_live_rows() {
    const LIVE: u64 = 500;
    let given: u64 = std::env::var("FENNEC_DOC_FLOOR_GIVEN")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20_000);
    let mut db = Database::new();
    filled(&mut db, LIVE);
    let mut most = (0, 0);
    let mut printed = Vec::new();
    for k in LIVE + 1..=given {
        inserted(&mut db, k);
        deleted(&mut db, k - LIVE);
        let (text, graph) = doc_maps(&db);
        let (text, graph) = (text.bytes(), graph.bytes());
        if k % (given / 10) == 0 {
            printed.push(format!(
                "{k:>7} ids given: lengths {text:>7} bytes, nodes {graph:>7}"
            ));
        }
        if k > 8 * LIVE {
            most = (most.0.max(text), most.1.max(graph));
        }
    }
    assert_eq!(db.collection("q").unwrap().store.len(), LIVE as usize);
    println!("{}", printed.join("\n"));
    println!(
        "most past {} ids: lengths {} bytes, nodes {}",
        8 * LIVE,
        most.0,
        most.1
    );
    let bound = 4 * LIVE as usize * std::mem::size_of::<u32>();
    assert!(most.0 <= bound && most.1 <= bound, "{most:?} past {bound}");
    assert_eq!(floors(&db)[0], floors(&db)[1]);
    assert!(floors(&db)[0].0 > given - 4 * LIVE, "{:?}", floors(&db));
}

/// Deletes in a block move neither map's floor while it is open, nor once
/// it has landed: the block after it does, as it first writes.
#[test]
fn no_cut_is_made_inside_a_block() {
    let mut db = Database::new();
    filled(&mut db, 1_000);
    db.begin().unwrap();
    for id in 1..=700 {
        deleted(&mut db, id);
    }
    inserted(&mut db, 1_001);
    assert_eq!(
        floors(&db),
        [(1, 0, 301); 2],
        "a block open, its own write after"
    );
    db.commit().unwrap();
    assert_eq!(floors(&db), [(1, 0, 301); 2], "landed");
    inserted(&mut db, 1_002);
    assert_eq!(floors(&db), [(701, 0, 302); 2], "the next block's");
}

/// A block put back after deletes that leave the first half empty, and a
/// write after them where a cut asked at every write would be due, moves
/// no floor while it is open and puts their numbers back into the arrays,
/// none below a floor; the next block finds no cut due. Fifty deletes,
/// fewer than a drop takes back: below a floor of 501 they would cost less
/// than its slots and wait there, so that a cut made inside the block,
/// were one made, would still stand once it is put back.
#[test]
fn a_block_put_back_after_deletes_that_would_have_cut_writes_nothing_below_a_floor() {
    let mut db = Database::new();
    filled(&mut db, 1_000);
    // The first half's oldest 450 gone, a block each: the next 50 hold it.
    for id in 1..=450 {
        deleted(&mut db, id);
    }
    assert_eq!(floors(&db), [(1, 0, 550); 2]);
    db.begin().unwrap();
    // Oldest last, as a refused `del q where id <= 500 order id desc`:
    // the first half is empty once its last delete is written, and the
    // insert after it is the block's first write to find it so.
    for id in (451..=500).rev() {
        deleted(&mut db, id);
    }
    inserted(&mut db, 1_001);
    assert_eq!(floors(&db), [(1, 0, 501); 2], "a block open");
    db.rollback();
    assert_eq!(floors(&db), [(1, 0, 550); 2], "put back");
    inserted(&mut db, 1_001);
    assert_eq!(floors(&db), [(1, 0, 551); 2], "the next block's");
    let (t, g) = doc_maps(&db);
    assert!((1..=450).all(|id| t.get(id) == 0 && g.get(id) == 0));
    assert!((451..=1_000).all(|id| t.get(id) == 2 && g.get(id) == id as u32));
    assert!(t.get(1_001) == 2 && g.get(1_001) > 0);
}

/// A cut stops at the next new id. A block of inserts put back leaves each
/// array longer than the ids given, its ids handed out again; once every
/// row before them is gone, the cut drops the empty run up to the next new
/// id and no further, so that the ids handed out again land in the arrays:
/// cut to the array's end, each would be written below the floor, and the
/// map below it would outweigh the floor's slots and drop it, a copy of
/// the array for nothing.
#[test]
fn a_cut_stops_at_the_next_new_id() {
    let mut db = Database::new();
    filled(&mut db, 1_000);
    db.begin().unwrap();
    for k in 1_001..=2_000 {
        inserted(&mut db, k);
    }
    db.rollback();
    db.begin().unwrap();
    for id in 1..=1_000 {
        deleted(&mut db, id);
    }
    db.commit().unwrap();
    assert_eq!(floors(&db), [(1, 0, 0); 2]);
    inserted(&mut db, 1_001);
    assert_eq!(floors(&db), [(1_001, 0, 1); 2], "cut to the next new id");
    for k in 1_002..=2_000 {
        inserted(&mut db, k);
    }
    assert_eq!(floors(&db), [(1_001, 0, 1_000); 2], "no id below it");
    let (t, g) = doc_maps(&db);
    assert!((1_001..=2_000).all(|id| t.get(id) == 2 && g.get(id) > 0));
}

/// Every record a primary appends, in order.
#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<Vec<u8>>>>);

impl Sink for Records {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// A replica cuts both maps at a record's first frame for a collection,
/// never at a later one: a record whose frames empty the first half and
/// that is then refused puts its deletes back into the arrays, the floors
/// where they were; the record after the next to land cuts them.
#[test]
fn a_replica_cuts_at_no_frame_inside_a_record() {
    let sink = Records::default();
    let mut primary = Database::with_sink(Box::new(sink.clone()));
    filled(&mut primary, 1_000);
    let mut replica = Database::new();
    replica.apply(&sink.0.lock().unwrap().concat()).unwrap();
    let cid = replica.collection("q").unwrap().id;
    let frames = |ops: &[(u8, DocId)]| {
        let body: Vec<u8> = ops
            .iter()
            .flat_map(|&(op, id)| crate::store::Store::frame(op, id, &[]))
            .collect();
        record(REC_DATA, cid, &body)
    };
    // Lands: ids 1 to 499 deleted, id 500 the first half's last.
    let oldest: Vec<(u8, DocId)> = (1..=499).map(|id| (OP_DEL, id)).collect();
    replica.apply(&frames(&oldest)).unwrap();
    assert_eq!(floors(&replica), [(1, 0, 501); 2]);
    // Id 500 deleted, a frame after it, then one no write makes: the
    // record is put back whole.
    let refused = frames(&[(OP_DEL, 500), (OP_DEL, 900), (9, 901)]);
    assert!(replica.apply(&refused).is_err());
    assert_eq!(floors(&replica), [(1, 0, 501); 2], "put back below a floor");
    let (t, g) = doc_maps(&replica);
    assert!((500..=1_000).all(|id| t.get(id) == 2 && g.get(id) == id as u32));
    // Id 500 deleted and landed; the next record's first frame cuts.
    replica.apply(&frames(&[(OP_DEL, 500)])).unwrap();
    assert_eq!(floors(&replica), [(1, 0, 500); 2]);
    replica.apply(&frames(&[(OP_DEL, 501)])).unwrap();
    assert_eq!(floors(&replica), [(501, 0, 499); 2]);
}

/// A row written by its id below a floor -- a dead letter put back --
/// reads back from the map below it, and a delete of it takes it out. The
/// deletes one a block cut at the first whose block found the first half
/// empty: id 501's.
#[test]
fn a_row_written_below_the_floor_reads_back() {
    let mut db = Database::new();
    filled(&mut db, 1_000);
    for id in 1..=700 {
        deleted(&mut db, id);
    }
    inserted(&mut db, 1_001);
    assert_eq!(floors(&db), [(501, 0, 301); 2]);
    let v = vec![9.0, 9.0, 9.0, 9.0];
    db.execute(&Statement::Put {
        collection: "q".into(),
        docs: vec![vec![
            ("id".into(), Expr::Lit(Value::Int(5))),
            (
                "body".into(),
                Expr::Lit(Value::Text("one two three".into())),
            ),
            ("v".into(), Expr::Lit(Value::Vector(v))),
        ]],
        docs_param: None,
        insert: false,
        if_absent: false,
        else_set: None,
        require: None,
        pick: None,
    })
    .unwrap();
    assert_eq!(floors(&db), [(501, 1, 302); 2]);
    let (t, g) = doc_maps(&db);
    assert_eq!((t.get(5), t.get(4), t.get(701), t.get(600)), (3, 0, 2, 0));
    assert!(g.get(5) > 1_001, "a node of its own");
    deleted(&mut db, 5);
    assert_eq!(floors(&db), [(501, 0, 301); 2]);
}
