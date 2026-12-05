//! A compact beside the database held to a model of the writes
//! acknowledged before, during and after it -- kept here, row by row,
//! never read from the database; the change counter the database said
//! after each of the writer's turns -- on a primary and on a replica
//! applying its primary's records (docs/design/storage.md, "A collection
//! made meanwhile").
//!
//! A run draws a database, then compacts it three times: twice beside
//! steps a writer makes wherever the compact holds no lock -- every seam
//! of the graph phase ([`GRAPH_SEAMS`]), and one in three of the rest
//! [`seamed`] reaches, `rewriting` to `written`, the rounds' `catch up`
//! and `caught up`, `handed over` and, every other seed, `swapped` -- and
//! once alone. A step writes into a collection, deletes,
//! makes a collection (past two of a round's 4 096-row chunks at times),
//! drops one and makes it again under its name, alters one, writes past
//! `CATCH_UP_DONE` so another round runs, rolls a block back, writes a
//! block past 16 MB, and on a replica's primary drops the collection of
//! the highest id, compacts it away and opens its file again, so the id
//! is handed out once more; the replica applies each record as its
//! primary acknowledged it, or at times takes its primary's image in
//! place of a turn's records. A compact either swaps or is refused in the
//! words a schema change gets ("run `compact` again"), and whichever it
//! does, the database and its file -- copied and opened as the compact
//! left it, then opened again, written on and opened once more -- hold
//! every acknowledged row, field by field, every graph each row's vector
//! and no other document, every collection's next id past the ids it
//! gave, and the change counter; no side file is left beside the file,
//! and nothing runs on beside the database. A run of many seeds holds
//! itself to having drawn something ([`all`]).
//!
//! `FENNEC_COMPACT_MODEL_SEEDS` seeds a side ([`SEEDS`] by default) from
//! `FENNEC_COMPACT_MODEL_FIRST` (0), or the one `FENNEC_COMPACT_MODEL_SEED`
//! names, each named as it starts under `FENNEC_COMPACT_MODEL_PROGRESS=1`;
//! a failing seed prints the line that runs it again.

// Said again of the file itself, which `maintenance.rs` declares under
// `cfg(test)`: tools/file_create_check.py reads it alone, and leaves out
// what a `cfg(test)` is on -- a test's copy of its file among them.
#![cfg(test)]

use super::*;
use crate::engine::Sink;
use crate::schema::Field;
use crate::value::VecPrec;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Mutex;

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
}

type Numbered = Vec<(u64, Vec<u8>)>;

/// A file in memory that keeps the writes it was handed, numbered:
/// a primary's feed (tests/replica.rs's).
#[derive(Clone)]
struct Tap {
    file: Arc<Mutex<Vec<u8>>>,
    writes: Arc<Mutex<Numbered>>,
}

impl Default for Tap {
    fn default() -> Tap {
        Tap {
            file: Arc::new(Mutex::new(crate::engine::MAGIC.to_vec())),
            writes: Arc::default(),
        }
    }
}

impl Sink for Tap {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.file.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn record(&mut self, seq: u64, bytes: &[u8]) -> Result<()> {
        self.file.lock().unwrap().extend_from_slice(bytes);
        self.writes.lock().unwrap().push((seq, bytes.to_vec()));
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> Result<()> {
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
    fn since(&self, from: u64) -> Numbered {
        let w = self.writes.lock().unwrap();
        w.iter().filter(|(s, _)| *s > from).cloned().collect()
    }
}

/// One collection as the acknowledged writes left it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Coll {
    fields: Vec<String>,
    /// id -> the row its last acknowledged write gave it.
    rows: BTreeMap<u64, Row>,
    /// The highest id ever written, deleted or not.
    top: u64,
}

/// A row as it was written: `n`, the fields the collection had
/// then, and whether its text was a mebibyte.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    val: i64,
    fields: Vec<String>,
    big: bool,
}

/// What a field of a row written with `val` holds.
fn held(field: &str, val: i64, big: bool) -> Value {
    match field {
        "n" => Value::Int(val),
        "t" if big => Value::Text("x".repeat(1 << 20)),
        "t" => Value::Text(format!("t{val}")),
        "v" => Value::Vector(vec![1.0, val as f32]),
        _ => Value::Int(val + 1),
    }
}

#[derive(Clone, Default)]
struct Model {
    order: Vec<String>,
    colls: BTreeMap<String, Coll>,
}

struct State {
    rng: Rng,
    m: Model,
    /// The change counter after the last acknowledged write.
    seq: u64,
    gen: i64,
    added: u32,
    log: Vec<String>,
    /// Seams acted at, and bulk writes made: bounds on a run.
    acted: u32,
    /// Seams acted at over the whole run.
    seams: u32,
    /// Each point acted at over the whole run, and how often.
    points: BTreeMap<String, u32>,
    /// Whether the compact under way met a write it must carry: one landed
    /// after its parts were taken and before its finish.
    meanwhile: bool,
    bulks: u32,
    spilled: bool,
    /// Whether writes go on once the compact swapped.
    after_swap: bool,
    /// What may be done beside the compact.
    alters: bool,
    drops_first: bool,
    spills: bool,
    /// A replica's primary: the writes are made there and applied.
    primary: Option<Database>,
    tap: Option<Tap>,
    /// Every round's `caught up` meets a bulk write: the rounds run
    /// to their limit.
    rounds_on: bool,
    adopted: u32,
    /// A collection made meanwhile holds more than a chunk's rows.
    huge: bool,
}

const MADE: [&str; 3] = ["m0", "m1", "m2"];
const FIRST: [&str; 2] = ["a", "b"];

fn schema_of(name: &str, kind: u64) -> (Schema, Vec<String>) {
    let n = Field::new("n", DataType::Int);
    let n = match kind {
        1 => n.indexed(IndexKind::Hash { unique: true }),
        2 => n.indexed(IndexKind::Sorted { ttl: None }),
        _ => n,
    };
    let mut fields = vec![n, Field::new("t", DataType::Text)];
    if kind == 3 {
        // A narrow graph: the model holds where the compact carries a
        // graph, not what the graph finds. The default's width links
        // each node some ten times as long, seconds a seed of a debug
        // build at every open and every graph phase.
        let spec = VectorIndexSpec {
            m: 4,
            ef_construction: 16,
            ..VectorIndexSpec::default()
        }
        .resolved();
        fields.push(
            Field::new("v", DataType::Vector(2, VecPrec::F32)).indexed(IndexKind::Vector(spec)),
        );
    }
    let names = fields.iter().map(|f| f.name.clone()).collect();
    (Schema::new(name, fields).expect("schema"), names)
}

fn doc(c: &Coll, id: u64, val: i64, big: bool) -> Vec<(String, Expr)> {
    let mut d = vec![("id".to_string(), Expr::Lit(Value::Int(id as i64)))];
    for f in &c.fields {
        d.push((f.clone(), Expr::Lit(held(f, val, big))));
    }
    d
}

fn put_stmt(name: &str, docs: Vec<Vec<(String, Expr)>>) -> Statement {
    Statement::Put {
        collection: name.into(),
        docs,
        docs_param: None,
        insert: false,
        if_absent: false,
        else_set: None,
        require: None,
        pick: None,
    }
}

fn del_stmt(name: &str, id: u64) -> Statement {
    Statement::Delete {
        collection: name.into(),
        filter: Some(Expr::Cmp(
            CmpOp::Eq,
            Box::new(Expr::Field("id".into())),
            Box::new(Expr::Lit(Value::Int(id as i64))),
        )),
        require: None,
        pick: None,
    }
}

fn any(s: &mut State) -> Option<String> {
    if s.m.order.is_empty() {
        return None;
    }
    let i = s.rng.below(s.m.order.len() as u64) as usize;
    Some(s.m.order[i].clone())
}

fn any_made(s: &mut State, there: bool) -> Option<String> {
    let from = s.rng.below(MADE.len() as u64) as usize;
    (0..MADE.len())
        .map(|i| MADE[(from + i) % MADE.len()])
        .find(|n| s.m.colls.contains_key(*n) == there)
        .map(str::to_string)
}

/// The documents of a put of `ids` into `name`, and what the model
/// holds once it is acknowledged.
fn put_of(
    s: &mut State,
    m: &Model,
    name: &str,
    ids: &[u64],
    big: bool,
) -> (Statement, Vec<(u64, Row)>) {
    let c = &m.colls[name];
    let mut docs = Vec::new();
    let mut vals = Vec::new();
    for &id in ids {
        s.gen += 1;
        docs.push(doc(c, id, s.gen, big));
        let row = Row {
            val: s.gen,
            fields: c.fields.clone(),
            big,
        };
        vals.push((id, row));
    }
    (put_stmt(name, docs), vals)
}

fn wrote(m: &mut Model, name: &str, vals: &[(u64, Row)]) {
    let c = m.colls.get_mut(name).unwrap();
    for (id, row) in vals {
        c.rows.insert(*id, row.clone());
        c.top = c.top.max(*id);
    }
}

fn puts(db: &mut Database, s: &mut State, name: &str, ids: &[u64]) {
    let m = s.m.clone();
    let (stmt, vals) = put_of(s, &m, name, ids, false);
    db.execute(&stmt)
        .unwrap_or_else(|e| panic!("put {name} {ids:?}: {e}"));
    wrote(&mut s.m, name, &vals);
    match ids.len() > 6 {
        true => s
            .log
            .push(format!("put {name} {}..={}", ids[0], ids[ids.len() - 1])),
        false => s.log.push(format!("put {name} {ids:?}")),
    }
}

fn create(db: &mut Database, s: &mut State, name: &str, kind: u64) {
    let (schema, fields) = schema_of(name, kind);
    db.execute(&Statement::CreateCollection {
        schema,
        if_not_exists: false,
    })
    .unwrap_or_else(|e| panic!("create {name}: {e}"));
    s.m.order.push(name.into());
    s.m.colls.insert(
        name.into(),
        Coll {
            fields,
            ..Coll::default()
        },
    );
    s.log.push(format!("create {name} kind {kind}"));
}

fn drop_it(db: &mut Database, s: &mut State, name: &str) {
    db.execute(&Statement::DropCollection {
        name: name.into(),
        if_exists: false,
    })
    .unwrap_or_else(|e| panic!("drop {name}: {e}"));
    s.m.order.retain(|n| n != name);
    s.m.colls.remove(name);
    s.log.push(format!("drop {name}"));
}

fn alter(db: &mut Database, s: &mut State, name: &str) {
    let fields = s.m.colls[name].fields.clone();
    match s.rng.below(3) {
        0 if fields.len() > 1 => {
            let last = fields[fields.len() - 1].clone();
            db.execute(&Statement::AlterCollection {
                collection: name.into(),
                change: crate::query::Alter::DropField(last.clone()),
            })
            .unwrap_or_else(|e| panic!("alter {name} drop {last}: {e}"));
            s.m.colls.get_mut(name).unwrap().fields.pop();
            s.log.push(format!("alter {name} drop {last}"));
        }
        1 if fields.iter().any(|f| f == "t") => {
            db.execute(&Statement::CreateIndex {
                collection: name.into(),
                field: "t".into(),
                kind: IndexKind::Hash { unique: false },
                if_not_exists: true,
            })
            .unwrap_or_else(|e| panic!("index {name}: {e}"));
            s.log.push(format!("create index {name}.t"));
        }
        _ => {
            s.added += 1;
            let f = format!("x{}", s.added);
            db.execute(&Statement::AlterCollection {
                collection: name.into(),
                change: crate::query::Alter::AddField(Field::new(&f, DataType::Int)),
            })
            .unwrap_or_else(|e| panic!("alter {name} add {f}: {e}"));
            s.m.colls.get_mut(name).unwrap().fields.push(f.clone());
            s.log.push(format!("alter {name} add {f}"));
        }
    }
}

/// A block across collections, a collection made in it at times and
/// one dropped; rolled back one time in five, nothing acknowledged.
fn block(db: &mut Database, s: &mut State, big: bool) {
    let mut m = s.m.clone();
    let mut stmts = Vec::new();
    let mut log = Vec::new();
    if s.rng.below(3) == 0 {
        if let Some(name) = any_made(s, false) {
            let (schema, fields) = schema_of(&name, 0);
            stmts.push(Statement::CreateCollection {
                schema,
                if_not_exists: false,
            });
            m.order.push(name.clone());
            m.colls.insert(
                name.clone(),
                Coll {
                    fields,
                    ..Coll::default()
                },
            );
            log.push(format!("create {name}"));
        }
    }
    for _ in 0..2 + big as u32 {
        if m.order.is_empty() {
            break;
        }
        let name = m.order[s.rng.below(m.order.len() as u64) as usize].clone();
        let at = 1 + s.rng.below(40);
        let ids: Vec<u64> = match big {
            true => (at..at + 6).collect(),
            false => vec![at, at + 1],
        };
        let big = big && m.colls[&name].fields.iter().any(|f| f == "t");
        let (stmt, vals) = put_of(s, &m, &name, &ids, big);
        stmts.push(stmt);
        wrote(&mut m, &name, &vals);
        log.push(format!(
            "put {name} {ids:?}{}",
            if big { " big" } else { "" }
        ));
        let id = at + 1;
        if s.rng.below(3) == 0 {
            stmts.push(del_stmt(&name, id));
            m.colls.get_mut(&name).unwrap().rows.remove(&id);
            log.push(format!("del {name} {id}"));
        }
    }
    if s.rng.below(4) == 0 {
        let there: Vec<_> = MADE.iter().filter(|n| m.colls.contains_key(**n)).collect();
        if let Some(name) = there.first() {
            stmts.push(Statement::DropCollection {
                name: name.to_string(),
                if_exists: false,
            });
            m.order.retain(|n| n != **name);
            m.colls.remove(**name);
            log.push(format!("drop {name}"));
        }
    }
    if stmts.is_empty() {
        return;
    }
    if s.rng.below(5) == 0 {
        db.begin().expect("begin");
        for stmt in &stmts {
            db.execute(stmt)
                .unwrap_or_else(|e| panic!("in a block {log:?}: {e}"));
        }
        db.rollback();
        s.log.push(format!("rolled back {log:?}"));
        return;
    }
    let refs: Vec<(&Statement, &[Value])> = stmts.iter().map(|x| (x, &[][..])).collect();
    db.execute_block(&refs)
        .unwrap_or_else(|(i, e)| panic!("block {log:?} at {i}: {e}"));
    s.m = m;
    s.log.push(format!("block {log:?}"));
}

/// One acknowledged step, the model following it.
fn step(db: &mut Database, s: &mut State) {
    match s.rng.below(20) {
        0..=4 => {
            if let Some(name) = any(s) {
                let at = 1 + s.rng.below(60);
                let n = 1 + s.rng.below(3);
                let ids: Vec<u64> = (at..at + n).collect();
                puts(db, s, &name, &ids);
            }
        }
        5 | 6 => {
            if let Some(name) = any(s) {
                let ids: Vec<u64> = s.m.colls[&name].rows.keys().copied().collect();
                if !ids.is_empty() {
                    let id = ids[s.rng.below(ids.len() as u64) as usize];
                    db.execute(&del_stmt(&name, id))
                        .unwrap_or_else(|e| panic!("del {name} {id}: {e}"));
                    s.m.colls.get_mut(&name).unwrap().rows.remove(&id);
                    s.log.push(format!("del {name} {id}"));
                }
            }
        }
        7..=9 => {
            if let Some(name) = any_made(s, false) {
                let kind = s.rng.below(4);
                create(db, s, &name, kind);
                // Past two of a round's chunks at times: its copy
                // is met in the middle.
                let n = match s.huge && s.bulks < 3 && kind != 3 {
                    true => {
                        s.bulks += 1;
                        2 * 4_096 + 500
                    }
                    false => s.rng.below(30),
                };
                if n > 0 {
                    let ids: Vec<u64> = (1..=n).collect();
                    puts(db, s, &name, &ids);
                }
            }
        }
        10 | 11 => {
            if let Some(name) = any_made(s, true) {
                drop_it(db, s, &name);
                // Made again under its name at once, half the time.
                if s.rng.below(2) == 0 {
                    let kind = s.rng.below(4);
                    create(db, s, &name, kind);
                    puts(db, s, &name, &[3, 4, 5]);
                }
            }
        }
        12 => {
            if s.alters {
                // One made meanwhile mostly; one it began with at
                // times, which refuses the compact.
                let name = match s.rng.below(6) {
                    0 => Some(FIRST[s.rng.below(2) as usize].to_string()),
                    _ => any_made(s, true),
                };
                if let Some(name) = name.filter(|n| s.m.colls.contains_key(n)) {
                    alter(db, s, &name);
                }
            }
        }
        13 | 14 => {
            // Past `CATCH_UP_DONE`: another round runs.
            if s.bulks < 3 || (s.rounds_on && s.bulks < 40) {
                if let Some(name) = any(s) {
                    s.bulks += 1;
                    let ids: Vec<u64> = (100..100 + CATCH_UP_DONE as u64 + 150).collect();
                    puts(db, s, &name, &ids);
                }
            }
        }
        15 | 16 => block(db, s, false),
        17 => {
            if s.spills && !s.spilled {
                s.spilled = true;
                block(db, s, true);
            }
        }
        18 => {
            if s.drops_first && s.rng.below(4) == 0 {
                let name = FIRST[s.rng.below(2) as usize];
                if s.m.colls.contains_key(name) {
                    drop_it(db, s, name);
                }
            }
        }
        _ => {
            // A replica's primary drops the collection it gave its
            // highest id, compacts it away and opens its file
            // again: the id is given again, below the replica's
            // next, to the collection made after.
            if let Some(tap) = s.tap.clone() {
                let last = s.m.order.last().cloned();
                if let Some(name) = last.filter(|n| MADE.contains(&n.as_str())) {
                    drop_it(db, s, &name);
                }
                db.execute(&Statement::Compact(None))
                    .expect("primary compact");
                *db = tap.database();
                s.log.push("primary compacted and opened again".into());
                if let Some(name) = any_made(s, false) {
                    let kind = s.rng.below(4);
                    create(db, s, &name, kind);
                    puts(db, s, &name, &[1, 2, 3]);
                }
            }
        }
    }
}

/// What `db` holds against the acknowledged writes.
fn agrees(db: &Database, s: &State, what: &str) -> std::result::Result<(), String> {
    let names = db.collection_names();
    if names != s.m.order {
        return Err(format!(
            "{what}: collections {names:?}, acknowledged {:?}",
            s.m.order
        ));
    }
    for (name, c) in &s.m.colls {
        let live = db
            .collection(name)
            .map_err(|e| format!("{what}: {name}: {e}"))?;
        let fields: Vec<String> = live.schema.fields.iter().map(|f| f.name.clone()).collect();
        if fields != c.fields {
            return Err(format!(
                "{what}: {name}'s fields {fields:?}, acknowledged {:?}",
                c.fields
            ));
        }
        let mut ids = live.store.ids();
        ids.sort_unstable();
        let want: Vec<u64> = c.rows.keys().copied().collect();
        if ids != want {
            let missing: Vec<_> = want.iter().filter(|i| !ids.contains(i)).take(8).collect();
            let extra: Vec<_> = ids.iter().filter(|i| !want.contains(i)).take(8).collect();
            return Err(format!(
                "{what}: {name} holds {} rows, acknowledged {}: missing {missing:?}, \
                 not acknowledged {extra:?}",
                ids.len(),
                want.len()
            ));
        }
        for (&id, row) in &c.rows {
            for (i, f) in c.fields.iter().enumerate() {
                // A field added since the row was written reads
                // `null`: no document is rewritten for it.
                let want = match row.fields.contains(f) {
                    true => held(f, row.val, row.big),
                    false => Value::Null,
                };
                match live.store.read_field(id, i) {
                    Ok(Some(v)) if v == want => {}
                    other => {
                        let short = |v: &dyn std::fmt::Debug| {
                            let mut d = format!("{v:?}");
                            d.truncate(80);
                            d
                        };
                        return Err(format!(
                            "{what}: {name}'s row {id} reads {f} = {}, acknowledged {}",
                            short(&other),
                            short(&want)
                        ));
                    }
                }
            }
        }
        // The graph holds each row's vector and no other document: what
        // its phase built and the rewrite carried, the writes made beside
        // both linked. Read by `holds`, not by a search, which a narrow
        // graph may answer short.
        #[cfg(feature = "vector")]
        if let Some(ix) = live.vectors.get("v") {
            if ix.len() != c.rows.len() {
                return Err(format!(
                    "{what}: {name}'s graph holds {} documents, acknowledged {}",
                    ix.len(),
                    c.rows.len()
                ));
            }
            if let Some((id, row)) = c
                .rows
                .iter()
                .find(|(&id, row)| !ix.holds(id, &[1.0, row.val as f32]))
            {
                return Err(format!(
                    "{what}: {name}'s graph does not hold row {id}'s vector [1, {}]",
                    row.val
                ));
            }
        }
        if live.store.next_id() <= c.top {
            return Err(format!(
                "{what}: {name}'s next id {} is one it gave, {}",
                live.store.next_id(),
                c.top
            ));
        }
    }
    if db.change_seq() != s.seq {
        return Err(format!(
            "{what}: the change counter is {}, acknowledged {}",
            db.change_seq(),
            s.seq
        ));
    }
    Ok(())
}

fn state(seed: u64) -> State {
    State {
        rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
        m: Model::default(),
        seq: 0,
        gen: 0,
        added: 0,
        log: Vec::new(),
        acted: 0,
        seams: 0,
        points: BTreeMap::new(),
        meanwhile: false,
        bulks: 0,
        spilled: false,
        after_swap: seed % 2 == 1,
        alters: seed % 3 == 1,
        drops_first: seed % 11 == 5,
        spills: seed % 8 == 3,
        primary: None,
        tap: None,
        rounds_on: seed % 13 == 7,
        adopted: 0,
        huge: seed % 10 == 1,
    }
}

/// The database a run begins with, made through `db`: `a` and `b`
/// of 300 rows, some written over and some deleted, `b` altered,
/// and on a replica's primary a collection dropped whose id is the
/// highest it gave.
fn begun(db: &mut Database, s: &mut State, seed: u64) {
    // Nothing at all at times: every part of the compact is one
    // made meanwhile.
    if seed % 17 == 9 {
        return;
    }
    create(db, s, "a", seed % 4);
    create(db, s, "b", (seed / 4) % 4);
    for name in FIRST {
        // `b` with no row at times: a part of no data record.
        if name == "b" && seed % 6 == 2 {
            continue;
        }
        let ids: Vec<u64> = (1..=300).collect();
        puts(db, s, name, &ids);
        let over: Vec<u64> = (1..=300).step_by(7).collect();
        puts(db, s, name, &over);
        for id in (5..=300).step_by(11) {
            db.execute(&del_stmt(name, id)).expect("del");
            s.m.colls.get_mut(name).unwrap().rows.remove(&id);
        }
    }
    alter(db, s, "b");
    puts(db, s, "b", &[301, 302]);
    if seed.is_multiple_of(2) {
        create(db, s, "m2", 0);
        puts(db, s, "m2", &[1, 2]);
        drop_it(db, s, "m2");
    }
    s.log.clear();
}

/// The graph phase's seams (`graphs_online`), met where a graph is due:
/// its rebuild's `begin`, its copy's `read` and each round's `round`. A
/// writer acts at every one, a graph's rows among what it writes, so that
/// a round has links to make. Their writes land before the rewrite takes
/// its parts, in the file it copies.
const GRAPH_SEAMS: [&str; 3] = ["begin", "read", "round"];

/// Steps made where a compact holds no lock: at one seam in three, and at
/// every seam of the graph phase.
fn beside(st: &Rc<RefCell<State>>) -> impl FnMut(&str, usize, &RwLock<Database>) + 'static {
    let st = Rc::clone(st);
    move |point, _met, l| {
        let mut s = st.borrow_mut();
        if (point == "swapped" && !s.after_swap) || s.acted >= 60 {
            return;
        }
        let on = s.rounds_on && point == "caught up";
        let graph = GRAPH_SEAMS.contains(&point);
        if !on && !graph && s.rng.below(3) != 0 {
            return;
        }
        let Ok(mut w) = l.try_write() else {
            return;
        };
        s.acted += 1;
        s.seams += 1;
        *s.points.entry(point.to_string()).or_default() += 1;
        s.log.push(format!("-- at `{point}`"));
        let from = w.change_seq();
        acted(&mut w, &mut s, on, graph);
        // A write the compact must carry: one landed once `begin_beside`
        // took its parts -- past `rewriting` and the graph phase, whose
        // writes are in the file it copies -- and before its swap.
        if w.change_seq() != from && !graph && !matches!(point, "rewriting" | "swapped") {
            s.meanwhile = true;
        }
    }
}

/// A turn of the writer's in which a replica adopts its primary's image in
/// place of the turn's records: one in this many.
const ADOPT_ONE_IN: u64 = 50;

/// A few steps against `w`, or against its primary and applied; first,
/// where `graph`, rows written into a collection holding a graph.
fn acted(w: &mut Database, s: &mut State, bulk: bool, graph: bool) {
    let steps = 1 + s.rng.below(4);
    let mut primary = s.primary.take();
    let from = primary.as_ref().map(Database::change_seq);
    {
        let at = match &mut primary {
            Some(p) => p,
            None => &mut *w,
        };
        if bulk && s.m.colls.contains_key("a") {
            let ids: Vec<u64> = (400..400 + CATCH_UP_DONE as u64 + 50).collect();
            puts(at, s, "a", &ids);
        }
        if graph {
            let graphs: Vec<String> = s
                .m
                .order
                .iter()
                .filter(|n| s.m.colls[*n].fields.iter().any(|f| f == "v"))
                .cloned()
                .collect();
            if !graphs.is_empty() {
                let name = graphs[s.rng.below(graphs.len() as u64) as usize].clone();
                let at_id = 1 + s.rng.below(60);
                let ids: Vec<u64> = (at_id..at_id + 1 + s.rng.below(3)).collect();
                puts(at, s, &name, &ids);
            }
        }
        for _ in 0..steps {
            step(at, s);
        }
    }
    if let (Some(p), Some(from)) = (primary, from) {
        // Its primary's image at times in place of the turn's records, as
        // a replica too far behind takes one: rows and collections no tail
        // was told of, which a compact must not put back what it copied
        // over -- taken into the file beside the replica's and renamed in,
        // as a server with a file takes one (`Database::adopt_side`), or
        // in memory (`Database::adopt`).
        match s.rng.below(ADOPT_ONE_IN) {
            0 => {
                let image = p.snapshot();
                let side = s.rng.below(2) == 0;
                match side {
                    true => {
                        let at = w.image_side().expect("a file");
                        let mut side = crate::fs::SideFile::create(&at).expect("side");
                        crate::engine::ImageOut::write(&mut side, &image).expect("written");
                        side.sync().expect("synced");
                        let fresh = Database::from_side(&mut side, w.is_mapped()).expect("loaded");
                        w.adopt_side(fresh, side).expect("adopted");
                    }
                    false => {
                        let mut fresh = Database::new();
                        fresh.load(&image).expect("load");
                        w.adopt(fresh, &image).expect("adopt");
                    }
                }
                w.follow(vec![(7, 0)]).expect("follow");
                s.adopted += 1;
                s.log.push(format!(
                    "the replica adopted its primary's image{}, not the records",
                    if side { " by its side file" } else { "" }
                ));
            }
            _ => {
                let tap = s.tap.clone().unwrap();
                for (_, rec) in tap.since(from) {
                    w.apply(&rec)
                        .unwrap_or_else(|e| panic!("apply: {e}: {:?}", s.log));
                }
            }
        }
        assert_eq!(w.change_seq(), p.change_seq());
        s.primary = Some(p);
    }
    s.seq = w.change_seq();
}

fn refusal(e: &Error) -> bool {
    matches!(e, Error::Query(m) if m.ends_with("run `compact` again"))
}

fn tail(seed: u64, replica: bool, mapped: bool, s: &State, e: String) -> String {
    let from = s.log.len().saturating_sub(150);
    format!(
        "seed {seed}, replica {replica}, mapped {mapped}: {e}\n{}",
        s.log[from..].join("\n")
    )
}

/// What a run did: compacts that swapped, those of them that carried a
/// write made meanwhile, compacts refused, seams a writer acted at, and
/// how often at each point.
#[derive(Default)]
struct Ran {
    done: u32,
    carried: u32,
    refused: u32,
    seams: u32,
    points: BTreeMap<String, u32>,
    adopted: u32,
}

/// One run: a compact beside the steps, then the database and the
/// file as it stands opened again; a second beside more steps, over
/// whatever the first left; a third alone; the file opened again,
/// written on and opened once more -- each against the model.
fn run(seed: u64, replica: bool) -> std::result::Result<Ran, String> {
    let scratch = crate::engine::unwinding::Scratch::new(&format!(
        "fennecdb-compact-model-{}",
        if replica { "r" } else { "p" }
    ));
    let path = scratch.0.join(format!("f{seed}.fennec"));
    let copy = scratch.0.join(format!("c{seed}.fennec"));
    let mut s = state(seed);
    let mapped = seed % 5 != 4;
    {
        let mut db = crate::fs::open(&path).expect("open");
        match replica {
            false => begun(&mut db, &mut s, seed),
            true => {
                let tap = Tap::default();
                let mut p = tap.database();
                begun(&mut p, &mut s, seed);
                db.follow(vec![(7, 0)]).expect("follow");
                for (_, rec) in tap.since(0) {
                    db.apply(&rec).expect("apply");
                }
                assert_eq!(db.change_seq(), p.change_seq());
                s.primary = Some(p);
                s.tap = Some(tap);
            }
        }
        db.sync().expect("sync");
        s.seq = db.change_seq();
        agrees(&db, &s, "before")?;
    }
    let open = |path: &std::path::Path| match mapped {
        true => crate::fs::open(path),
        false => crate::fs::open_in_memory(path),
    };
    let db = open(&path).expect("open again");
    agrees(&db, &s, "opened")?;
    let lock = Arc::new(RwLock::new(db));
    let st = Rc::new(RefCell::new(s));
    let (mut done, mut carried, mut refused) = (0, 0, 0);
    for nth in 0..3 {
        let which = match (nth, seed % 7) {
            (0, 6) if st.borrow().m.colls.contains_key("a") => Some("a".to_string()),
            _ => None,
        };
        let stmt = Statement::Compact(which);
        let before = lock.read().expect("lock").compactions();
        let adopted = st.borrow().adopted;
        st.borrow_mut().acted = if nth == 0 { 0 } else { 45 };
        st.borrow_mut().meanwhile = false;
        let r = match nth {
            // The third alone.
            2 => Database::maintain(&lock, &stmt).expect("a compact"),
            _ => seamed(&lock, beside(&st), || {
                Database::maintain(&lock, &stmt).expect("a compact")
            }),
        };
        let s = st.borrow();
        let fail = |e: String| tail(seed, replica, mapped, &s, e);
        let named = matches!(&stmt, Statement::Compact(Some(_)));
        let ok = match &r {
            Ok(_) => true,
            Err(e) if refusal(e) && nth < 2 => false,
            // `compact a`, and `a` dropped before its rewrite began.
            Err(Error::NotFound(_)) if named && !s.m.colls.contains_key("a") => false,
            Err(e) => return Err(fail(format!("compact {nth} ended in: {e}"))),
        };
        match ok {
            true => done += 1,
            false => refused += 1,
        }
        carried += (ok && s.meanwhile) as u32;
        {
            let db = lock.read().expect("lock");
            // Swapped or refused, nothing of it runs on: a tail left on
            // the list, or the flag a rewrite beside the database sets,
            // keeps every compact after it from being due.
            if db.maintaining() {
                return Err(fail(format!(
                    "compact {nth}, done {ok}: the database still says a maintenance runs \
                     beside it"
                )));
            }
            if s.adopted == adopted && db.compactions() != before + ok as u64 {
                return Err(fail(format!(
                    "compact {nth}: {} compactions after {before}, done {ok}",
                    db.compactions()
                )));
            }
            agrees(
                &db,
                &s,
                &format!("in memory after compact {nth}, done {ok}"),
            )
            .map_err(fail)?;
        }
        // One that swapped renamed its side file into the file's place,
        // one refused removed it: neither leaves a file beside it.
        let left = crate::fs::LEFT_BESIDE
            .iter()
            .map(|suffix| crate::fs::beside(&path, suffix))
            .find(|p| p.exists());
        if let Some(left) = left {
            return Err(fail(format!(
                "compact {nth}, done {ok}, left {} beside the file",
                left.display()
            )));
        }
        // The file as the compact left it: what was acknowledged
        // before the swap is in it, with nothing more written. A
        // refused one's writes, those made past the swap and an
        // image adopted since may wait in the sink.
        if !ok || s.after_swap || s.adopted != adopted {
            lock.write().expect("lock").sync().expect("sync");
        }
        std::fs::copy(&path, &copy).expect("copy");
        let back = crate::fs::open(&copy).map_err(|e| {
            fail(format!(
                "the file after compact {nth}, done {ok}, opened: {e}"
            ))
        })?;
        agrees(
            &back,
            &s,
            &format!("the file opened after compact {nth}, done {ok}"),
        )
        .map_err(fail)?;
        drop(back);
        let _ = std::fs::remove_file(&copy);
    }
    drop(lock);
    // Opened again, written on -- a replica applying on -- and
    // opened once more.
    let mut back = open(&path).map_err(|e| format!("seed {seed}: opened: {e}"))?;
    {
        let s = st.borrow();
        agrees(&back, &s, "compacted, opened again")
            .map_err(|e| tail(seed, replica, mapped, &s, e))?;
    }
    {
        let mut s = st.borrow_mut();
        s.log.push("-- opened again".into());
        s.bulks = 3;
        s.rounds_on = false;
        for _ in 0..4 {
            acted(&mut back, &mut s, false, false);
        }
        agrees(&back, &s, "opened again and written on")
            .map_err(|e| tail(seed, replica, mapped, &s, e))?;
    }
    back.sync().expect("sync");
    drop(back);
    let back = open(&path).map_err(|e| format!("seed {seed}: opened once more: {e}"))?;
    let s = st.borrow();
    agrees(&back, &s, "written on, opened once more")
        .map_err(|e| tail(seed, replica, mapped, &s, e))?;
    drop(back);
    let _ = std::fs::remove_file(&path);
    Ok(Ran {
        done,
        carried,
        refused,
        seams: s.seams,
        points: s.points.clone(),
        adopted: s.adopted,
    })
}

/// A number the environment gives, or `or`.
fn knob(name: &str, or: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(or)
}

/// The seeds a run takes: `FENNEC_COMPACT_MODEL_SEED` alone, or
/// `FENNEC_COMPACT_MODEL_SEEDS` of them from `FENNEC_COMPACT_MODEL_FIRST`.
fn seeds() -> std::ops::Range<u64> {
    if let Ok(one) = std::env::var("FENNEC_COMPACT_MODEL_SEED") {
        let one: u64 = one
            .trim()
            .parse()
            .expect("FENNEC_COMPACT_MODEL_SEED is a number");
        return one..one + 1;
    }
    let first = knob("FENNEC_COMPACT_MODEL_FIRST", 0);
    first..first + knob("FENNEC_COMPACT_MODEL_SEEDS", SEEDS)
}

/// The seeds a side by default: a third of a second each of a debug
/// build on one core, a primary's or a replica's (docs/design/storage.md,
/// "A collection made meanwhile").
const SEEDS: u64 = 40;

/// The command that runs `seed` of `test` again, in the build this is.
fn again(seed: u64, test: &str) -> String {
    let features = match (cfg!(feature = "indexes"), cfg!(feature = "language")) {
        (true, true) => "",
        (false, true) => " --no-default-features --features std-fs,language",
        (false, false) => " --no-default-features --features std-fs",
        (true, false) => " --no-default-features --features std-fs,indexes",
    };
    format!(
        "FENNEC_COMPACT_MODEL_SEED={seed} cargo test -p fennec-core{features} --lib \
         compact_model_tests::{test} -- --nocapture"
    )
}

/// Every seed on a primary or on a replica, each failure told with its
/// seed, what differed, the steps before it and the line that runs it
/// again; three failures end the run.
fn all(replica: bool, test: &str) {
    let seeds = seeds();
    // Each seed named as it starts: a run that hangs, or runs out of
    // time, names the one it never finished.
    let progress = knob("FENNEC_COMPACT_MODEL_PROGRESS", 0) == 1;
    let mut ran = Ran::default();
    let mut failed = Vec::new();
    for seed in seeds.clone() {
        if progress {
            eprintln!("compact model: seed {seed} of {seeds:?} starts, replica {replica}");
        }
        // A panic is a failure of its seed too: an engine call the model
        // expects to pass, an assertion of the engine's own.
        let r = std::panic::catch_unwind(|| run(seed, replica)).unwrap_or_else(|p| {
            let why = p
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Err(format!("seed {seed}, replica {replica}: panicked: {why}"))
        });
        match r {
            Ok(r) => {
                ran.done += r.done;
                ran.carried += r.carried;
                ran.refused += r.refused;
                ran.seams += r.seams;
                for (point, n) in r.points {
                    *ran.points.entry(point).or_default() += n;
                }
                ran.adopted += r.adopted;
            }
            Err(e) => {
                eprintln!(
                    "{e}\n\nseed {seed} failed; runs again with:\n{}\n",
                    again(seed, test)
                );
                failed.push(seed);
                if failed.len() >= 3 {
                    break;
                }
            }
        }
    }
    let Ran {
        done,
        carried,
        refused,
        seams,
        points,
        adopted,
    } = ran;
    eprintln!(
        "compact model, replica {replica}, seeds {seeds:?}: {done} compacts swapped \
         ({carried} carrying a write made meanwhile), {refused} refused, a writer at \
         {seams} seams {points:?}, {adopted} images adopted, failed seeds {failed:?}"
    );
    assert!(
        failed.is_empty(),
        "seeds {failed:?} failed: {}",
        again(failed[0], test)
    );
    // A model that never met a seam, whose compacts all swapped or all
    // were refused, that swapped only where nothing was written meanwhile,
    // or never wrote in a graph's phase, holds nothing: a seam renamed
    // away, a step that no longer reaches its point, a compact refusing
    // whatever it has to carry -- which passed every other check, its
    // writer's turns all refused. A compact alone swaps once a seed, and
    // the 80 beside the writer at the default seeds swap 42 times carrying
    // a write on a primary and 30 on a replica: a quarter a seed at least.
    let n = seeds.end - seeds.start;
    if n >= 20 {
        let graphs = GRAPH_SEAMS.map(|p| points.get(p).copied().unwrap_or(0));
        assert!(
            done > 0
                && refused > 0
                && u64::from(seams) > n
                && u64::from(carried) * 4 >= n
                && (!cfg!(feature = "vector") || graphs.iter().all(|&g| g > 0)),
            "the model drew nothing: {done} swapped, {carried} of them carrying a write \
             made meanwhile, {refused} refused, {seams} seams, at the graph phase's \
             {GRAPH_SEAMS:?} {graphs:?}"
        );
    }
}

/// A collection made while a replica's compact runs, taken by a
/// round, then dropped and made again under its name by a primary
/// that compacted it away and opened its file again in between:
/// the same name and the same id. `BesidePart::held_by` finds the part
/// held and its tail, which the drop marked, reads as an alter does: the
/// compact is refused, the replica and its file holding what was
/// applied, and a compact alone then takes the collection as one it
/// began with.
#[test]
fn a_replicas_compact_meets_a_collection_made_again_under_its_name_and_its_id() {
    let scratch = crate::engine::unwinding::Scratch::new("fennecdb-compact-model-sameid");
    let path = scratch.0.join("r.fennec");
    let mut s = state(0);
    let tap = Tap::default();
    let mut p = tap.database();
    create(&mut p, &mut s, "a", 0);
    let ids: Vec<u64> = (1..=300).collect();
    puts(&mut p, &mut s, "a", &ids);
    let over: Vec<u64> = (1..=300).step_by(7).collect();
    puts(&mut p, &mut s, "a", &over);
    {
        let mut db = crate::fs::open(&path).expect("open");
        db.follow(vec![(7, 0)]).expect("follow");
        for (_, rec) in tap.since(0) {
            db.apply(&rec).expect("apply");
        }
        db.sync().expect("sync");
    }
    let db = crate::fs::open(&path).expect("open again");
    s.seq = db.change_seq();
    s.primary = Some(p);
    s.tap = Some(tap);
    let lock = Arc::new(RwLock::new(db));
    let st = Rc::new(RefCell::new(s));
    let st2 = Rc::clone(&st);
    let given = Rc::new(RefCell::new(Vec::new()));
    let given2 = Rc::clone(&given);
    let r = seamed(
        &lock,
        move |point, met, l| {
            if !matches!((point, met), ("written", 0) | ("caught up", 0)) {
                return;
            }
            let mut s = st2.borrow_mut();
            let s = &mut *s;
            let mut p = s.primary.take().unwrap();
            let tap = s.tap.clone().unwrap();
            let from = p.change_seq();
            if point == "caught up" {
                drop_it(&mut p, s, "m0");
                p.execute(&Statement::Compact(None))
                    .expect("primary compact");
                p = tap.database();
            }
            create(&mut p, s, "m0", 0);
            puts(&mut p, s, "m0", &[1, 2, 3]);
            given2.borrow_mut().push(p.collection("m0").expect("m0").id);
            let mut w = l.try_write().expect("no lock held");
            for (_, rec) in tap.since(from) {
                w.apply(&rec).expect("apply");
            }
            s.seq = w.change_seq();
            s.primary = Some(p);
        },
        || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
    );
    let given = given.borrow();
    assert_eq!(given.len(), 2, "made twice");
    assert_eq!(given[0], given[1], "the id handed out again");
    match &r {
        Err(e) if refusal(e) => {}
        Err(e) => panic!("the compact ended in: {e}"),
        Ok(_) => panic!("the compact swapped over a collection dropped and made again"),
    }
    let s = st.borrow();
    agrees(&lock.read().expect("lock"), &s, "in memory").unwrap();
    lock.write().expect("lock").sync().expect("sync");
    // Run again, alone: it is carried as a collection it began with.
    Database::maintain(&lock, &Statement::Compact(None))
        .expect("a compact")
        .expect("compacted, alone");
    agrees(&lock.read().expect("lock"), &s, "compacted alone").unwrap();
    drop(lock);
    let back = crate::fs::open(&path).expect("opened again");
    agrees(&back, &s, "opened again").unwrap();
}

/// A primary's compacts beside its writers, against the writes they
/// acknowledged ([the module's](self)).
#[test]
fn a_compact_beside_a_primary_holds_every_acknowledged_write() {
    all(
        false,
        "a_compact_beside_a_primary_holds_every_acknowledged_write",
    )
}

/// A replica's compacts beside the records it applies, against what its
/// primary acknowledged: ids handed out again, an image adopted.
#[test]
fn a_compact_beside_a_replica_holds_every_applied_write() {
    all(true, "a_compact_beside_a_replica_holds_every_applied_write")
}
