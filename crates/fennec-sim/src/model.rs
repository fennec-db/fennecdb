//! The model's draw, `crates/fennec-core/tests/model/draw.rs`, taken whole
//! by `#[path]`: every write form the engine has -- `put`, `insert`, `if
//! absent`, upserts, `set` and `del` picking their rows with `order` and
//! `limit`, `require`, `returning`, blocks, `begin` and `commit` or
//! `rollback`, `alter` and index changes -- drawn for the primary's writes
//! (`follow.rs`, `compare.rs`), and its filters for the app's (`sync.rs`).
//! A form the model gains reaches the simulator with no second list to keep
//! (crates/fennec-core/CLAUDE.md, *A write form or an index kind the engine
//! gains is drawn in `tests/model.rs`*).
//!
//! What a statement is drawn against is a [`Seen`]: the model's collections
//! as the primary holds them at the draw -- their schemas, their rows, its
//! clock -- read, not predicted. The model's `Model`, which predicts every
//! answer, is not taken: the oracle compares two real databases, or a
//! replica with its server.

// The model's reads, its world's steps and its checks are its own: the
// simulator draws writes.
#[allow(dead_code)]
#[path = "../../fennec-core/tests/model/draw.rs"]
pub(crate) mod draw;

use draw::{Coll, Composite, Ix, Known, Rng, Row, St, Step, Ty, C, F, OPS};
use fennec_core::prelude::{DataType, Database, IndexKind, Response, Schema, Statement, Value};
use std::rc::Rc;

/// The collections a statement is drawn over (`draw::COLLECTIONS`): `z` is
/// a graph run's alone, which the simulator does not draw.
const DRAWN: [C; 3] = [C::A, C::B, C::T];

/// fennec-sim takes fennec-core with `full`, its text index and points
/// among it: what [`Known::text`] and [`Known::geo`] answer.
const FULL: bool = true;

/// The statements that make the model's collections, beside a subject's
/// own.
pub(crate) fn setup() -> Vec<String> {
    let cs = draw::collections(FULL);
    DRAWN
        .iter()
        .map(|c| draw::create(&cs[*c as usize]))
        .collect()
}

/// What a database holds of the model's collections at a draw: what the
/// generator draws against (`draw::Known`).
#[derive(Clone)]
pub(crate) struct Seen {
    cs: [Coll; 4],
    /// The rows a read sees, ascending: `rows` also holds those past their
    /// time.
    alive: [Vec<u64>; 4],
    now: i64,
}

impl Seen {
    /// `db`'s collections as they stand, read on its node's clock.
    pub(crate) fn of(db: &Database) -> Seen {
        let mut cs = draw::collections(FULL);
        let mut alive: [Vec<u64>; 4] = Default::default();
        for c in DRAWN {
            let coll = &mut cs[c as usize];
            let Ok(held) = db.collection(c.name()) else {
                continue;
            };
            fit(coll, &held.schema);
            let living = rows(db, &format!("get {}", c.name()));
            alive[c as usize] = living.iter().map(|(id, _)| *id).collect();
            // Every row the store holds: those a read leaves out past
            // their time too, which a `put` meets as a unique value's
            // holder it lets go of.
            let past = match coll.ttl {
                Some(_) => rows(db, &format!("get {} where expired()", c.name())),
                None => Vec::new(),
            };
            for (id, row) in living.into_iter().chain(past) {
                coll.next_id = coll.next_id.max(id + 1);
                coll.rows.insert(id, Rc::new(row));
            }
            alive[c as usize].sort_unstable();
        }
        Seen {
            cs,
            alive,
            now: fennec_core::time::now_ms().unwrap_or(0),
        }
    }

    /// Now less `c`'s ttl: a row whose `at` is at or before it is past its
    /// time.
    fn cut(&self, c: C) -> Option<i64> {
        self.cs[c as usize].ttl.map(|ttl| self.now - ttl)
    }
}

/// `coll`, as the model makes it, made what `s` says it is now: a field the
/// model made keeps its type, and its index but `@ttl`'s and those an
/// `alter` may change (`draw::schema`); one an `alter` added takes its own;
/// one dropped or renamed is gone; the indexes over several fields and the
/// expiry are the schema's.
fn fit(coll: &mut Coll, s: &Schema) {
    let made = std::mem::take(&mut coll.fields);
    coll.ttl = None;
    for f in &s.fields {
        let ix = match &f.index {
            IndexKind::Hash { unique: false } => Ix::Hash,
            IndexKind::Hash { unique: true } => Ix::Unique,
            IndexKind::Sorted { ttl: None } => Ix::Sorted,
            IndexKind::Sorted { ttl: Some(ms) } => {
                coll.ttl = i64::try_from(*ms).ok();
                Ix::Ttl
            }
            _ => Ix::None,
        };
        match made.iter().find(|m| m.name == f.name) {
            Some(m) => {
                let mut m = m.clone();
                if matches!(
                    m.ix,
                    Ix::None | Ix::Hash | Ix::Sorted | Ix::Unique | Ix::Ttl
                ) {
                    m.ix = ix;
                }
                coll.fields.push(m);
            }
            None => {
                let ty = match f.ty {
                    DataType::Int => Ty::Int,
                    DataType::Text => Ty::Text,
                    DataType::Timestamp => Ty::Time,
                    _ => continue,
                };
                coll.fields.push(draw::field(&f.name, ty, ix));
            }
        }
    }
    coll.composites = s
        .composites
        .iter()
        .map(|k| Composite {
            keys: k.keys.iter().map(|(name, _)| name.clone()).collect(),
            unique: k.unique,
        })
        .collect();
}

/// The rows `q` answers, each its id and the fields it holds: a `null` is a
/// field it does not hold, as `draw::Row` reads one.
fn rows(db: &Database, q: &str) -> Vec<(u64, Row)> {
    let Ok(stmt) = fennec_ql::parse_one(q) else {
        return Vec::new();
    };
    let Ok(Response::Rows(rs)) = db.query(&stmt, &[]) else {
        return Vec::new();
    };
    rs.rows
        .iter()
        .map(|r| {
            let row = rs
                .columns
                .iter()
                .zip(&r.values)
                .filter(|(name, v)| name.as_str() != "id" && !matches!(v, Value::Null))
                .map(|(name, v)| (name.clone(), v.clone()))
                .collect();
            (r.id, row)
        })
        .collect()
}

impl Known for Seen {
    fn coll(&self, c: C) -> &Coll {
        &self.cs[c as usize]
    }

    fn clock(&self) -> i64 {
        self.now
    }

    fn visible(&self, c: C) -> Vec<u64> {
        self.alive[c as usize].clone()
    }

    /// The rows `filter` reaches, read as the model reads a filter: those
    /// past their time only where it asks `expired()`.
    fn found(&self, c: C, filter: Option<&F>) -> usize {
        let coll = &self.cs[c as usize];
        let cut = self.cut(c);
        let all = filter.is_some_and(F::asks_expired);
        coll.rows
            .iter()
            .filter(|(id, _)| all || self.alive[c as usize].binary_search(id).is_ok())
            .filter(|(id, row)| filter.is_none_or(|f| f.eval(**id, row, cut)))
            .count()
    }

    /// What `st` would count, from the rows as they stand: a write moves
    /// no row on, so a block's later statements are drawn against the rows
    /// before it, and a `require` counted wrong -- two documents of one id,
    /// a unique value taken -- is a refusal, which the primary meets as any
    /// other. A change of a collection moves its schema on, so that a
    /// block's statements after it name the fields it left.
    fn land(&mut self, st: &St) -> Option<usize> {
        let page = |n: usize, limit: &Option<u64>| {
            limit.map_or(n, |l| n.min(usize::try_from(l).unwrap_or(usize::MAX)))
        };
        match st {
            St::Put { docs, .. } => Some(docs.len()),
            St::Set {
                c, filter, limit, ..
            }
            | St::Del {
                c, filter, limit, ..
            } => Some(page(self.found(*c, filter.as_ref()), limit)),
            St::Get {
                c,
                filter,
                limit,
                offset,
                ..
            } => {
                let n = self.found(*c, filter.as_ref());
                let n = n.saturating_sub(usize::try_from(*offset).unwrap_or(usize::MAX));
                Some(page(n, limit))
            }
            St::Add { c, name, ty, ix } => {
                let coll = &mut self.cs[*c as usize];
                if !coll.has(name) {
                    coll.fields.push(draw::field(name, *ty, *ix));
                }
                None
            }
            St::Drop { c, name } => {
                let coll = &mut self.cs[*c as usize];
                coll.fields.retain(|f| f.name != *name);
                coll.composites.retain(|k| !k.keys.contains(name));
                for row in coll.rows.values_mut() {
                    Rc::make_mut(row).remove(name);
                }
                None
            }
            St::Rename { c, from, to } => {
                let coll = &mut self.cs[*c as usize];
                for f in coll.fields.iter_mut().filter(|f| f.name == *from) {
                    f.name = to.clone();
                }
                for k in coll.composites.iter_mut().flat_map(|k| k.keys.iter_mut()) {
                    if k == from {
                        *k = to.clone();
                    }
                }
                for row in coll.rows.values_mut() {
                    if let Some(v) = Rc::make_mut(row).remove(from) {
                        Rc::make_mut(row).insert(to.clone(), v);
                    }
                }
                None
            }
            St::Index { c, name, ix } => {
                let coll = &mut self.cs[*c as usize];
                for f in coll.fields.iter_mut().filter(|f| f.name == *name) {
                    if f.ix == Ix::None {
                        f.ix = *ix;
                    }
                }
                None
            }
            St::Expiry { ttl } => {
                let t = &mut self.cs[C::T as usize];
                t.ttl = *ttl;
                for f in t.fields.iter_mut().filter(|f| f.name == "at") {
                    f.ix = if ttl.is_some() { Ix::Ttl } else { Ix::Sorted };
                }
                None
            }
            St::Compose { c, keys, unique } => {
                let coll = &mut self.cs[*c as usize];
                if !coll.composites.iter().any(|k| k.keys == *keys) {
                    coll.composites.push(Composite {
                        keys: keys.clone(),
                        unique: *unique,
                    });
                }
                None
            }
            St::Decompose { c, keys } => {
                self.cs[*c as usize].composites.retain(|k| k.keys != *keys);
                None
            }
        }
    }

    fn text(&self) -> bool {
        FULL
    }

    fn geo(&self) -> bool {
        FULL
    }
}

/// A write the primary runs: one statement, a block (`execute_block`), or
/// `begin`, the statements, then `commit` -- `rollback` when false, or at
/// the first refused -- or the sweeper's deletion of `t`'s rows past their
/// time.
#[derive(Clone, Debug)]
pub(crate) enum Drawn {
    One(String),
    Block(Vec<String>),
    Begin(Vec<String>, bool),
    Sweep,
}

/// A primary's write drawn from `seed` against `m`: the model's own steps
/// (`draw::step`), its statements, blocks and sweeps taken as they come.
/// The rest are the world's -- a compact, a crash, a clock, a check -- which
/// the plan draws as faults of its own.
pub(crate) fn primary(seed: u64, m: &Seen) -> Drawn {
    let r = &mut Rng::seeded(seed);
    let texts = |sts: Vec<St>| sts.iter().map(St::text).collect();
    loop {
        // No graph run: `u64::MAX` makes one a draw in 2^57.
        match draw::step(r, m, u64::MAX) {
            Step::Run(st) => return Drawn::One(st.text()),
            Step::Block(sts) => return Drawn::Block(texts(sts)),
            Step::Begin(sts, commit) => return Drawn::Begin(texts(sts), commit),
            Step::Sweep => return Drawn::Sweep,
            Step::Compact
            | Step::Checkpoint
            | Step::Clock(_)
            | Step::Reopen
            | Step::Crash(..)
            | Step::Check(_)
            | Step::Graph(..) => {}
        }
    }
}

impl Drawn {
    pub(crate) fn text(&self) -> String {
        match self {
            Drawn::One(t) => t.clone(),
            Drawn::Block(ts) => format!("[block] {}", ts.join("; ")),
            Drawn::Begin(ts, true) => format!("[begin] {} [commit]", ts.join("; ")),
            Drawn::Begin(ts, false) => format!("[begin] {} [rollback]", ts.join("; ")),
            Drawn::Sweep => "[sweep] t".into(),
        }
    }

    /// Runs on `db`: `Ok(None)` where it landed, or what stopped it --
    /// a refusal, a rollback; `Err` with the text that does not parse.
    pub(crate) fn run(&self, db: &mut Database) -> Result<Option<String>, String> {
        // Read against the schema, as the model's world reads them: a
        // point's list is kept as written, not as a vector's `f32`s.
        let parse = |db: &Database, ts: &[String]| {
            ts.iter()
                .map(|t| fennec_ql::parse_one_for(db, t).map_err(|e| format!("`{t}`: {e}")))
                .collect::<Result<Vec<Statement>, String>>()
        };
        let refused = |r: fennec_core::error::Result<()>| r.err().map(|e| e.to_string());
        Ok(match self {
            Drawn::One(t) => {
                let stmts = parse(db, std::slice::from_ref(t))?;
                refused(db.execute(&stmts[0]).map(|_| ()))
            }
            Drawn::Block(ts) => {
                let stmts = parse(db, ts)?;
                let refs: Vec<(&Statement, &[Value])> =
                    stmts.iter().map(|s| (s, &[][..])).collect();
                match db.execute_block(&refs) {
                    Ok(_) => None,
                    Err((i, e)) => Some(format!("statement {i}: {e}")),
                }
            }
            Drawn::Begin(ts, commit) => {
                let stmts = parse(db, ts)?;
                if let Err(e) = db.begin() {
                    return Ok(Some(e.to_string()));
                }
                let mut stopped = None;
                for (i, s) in stmts.iter().enumerate() {
                    if let Err(e) = db.execute(s) {
                        stopped = Some(format!("statement {i}: {e}"));
                        break;
                    }
                }
                match (stopped, commit) {
                    (None, true) => refused(db.commit()),
                    (stopped, _) => {
                        db.rollback();
                        Some(stopped.unwrap_or_else(|| "rolled back".into()))
                    }
                }
            }
            Drawn::Sweep => {
                let now = fennec_core::time::now_ms().unwrap_or(0);
                match db.expired("t", now, 100_000) {
                    Ok(ids) if ids.is_empty() => Some("none past their time".into()),
                    Ok(ids) => refused(db.sweep("t", now, &ids).map(|_| ())),
                    Err(e) => Some(e.to_string()),
                }
            }
        })
    }
}

/// A filter over the int field `name` in the shapes the model's own draw
/// makes (`draw::filter`, `draw::test_of`) -- `and`, `or`, `not`, a
/// comparison, `in`, `between`, `is [not] null` -- its values those `held`
/// holds, or one apart: `draw::filter` picks its values by the model's own
/// fields, which the scenario file's collection does not have. Read as the
/// model reads it (`F::eval`), and held to the engine by the model's runs.
pub(crate) fn filter_over(r: &mut Rng, name: &str, held: &[i64], depth: u32) -> F {
    if depth < 2 && r.one_in(4) {
        let a = Box::new(filter_over(r, name, held, depth + 1));
        return match r.below(3) {
            0 => F::And(a, Box::new(filter_over(r, name, held, depth + 1))),
            1 => F::Or(a, Box::new(filter_over(r, name, held, depth + 1))),
            _ => F::Not(a),
        };
    }
    let value = |r: &mut Rng| Value::Int(*r.pick(held) + r.range(-1, 1));
    let name = name.to_string();
    match r.below(10) {
        0..=4 => F::Cmp(name, *r.pick(&OPS), value(r)),
        5 | 6 => F::In(name, (0..1 + r.upto(3)).map(|_| value(r)).collect()),
        7 => {
            let (a, b) = (value(r), value(r));
            match draw::compare(&a, &b) {
                Some(std::cmp::Ordering::Greater) => F::Between(name, b, a),
                _ => F::Between(name, a, b),
            }
        }
        _ => F::Null(name, r.one_in(2)),
    }
}

/// Whether `f` reaches a row holding `value` in `name` alone.
pub(crate) fn reaches(f: &F, name: &str, value: i64) -> bool {
    let row: Row = [(name.to_string(), Value::Int(value))]
        .into_iter()
        .collect();
    f.eval(0, &row, None)
}

/// A document's text, as the model writes one (`draw::Doc::text`).
pub(crate) fn doc(values: Vec<(&str, Value)>) -> String {
    draw::Doc {
        id: None,
        values: values
            .into_iter()
            .map(|(f, v)| (f.to_string(), v))
            .collect(),
    }
    .text()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made() -> Database {
        let mut db = Database::new();
        for q in setup() {
            db.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
        }
        db
    }

    fn run(db: &mut Database, q: &str) {
        let stmt = fennec_ql::parse_one_for(db, q).unwrap();
        db.execute(&stmt).unwrap_or_else(|e| panic!("{q}: {e}"));
    }

    /// What a statement is drawn against is the schema the database holds:
    /// a field an `alter` added, with its index; one it dropped gone; an
    /// index over several fields made; `t`'s expiry taken off.
    #[test]
    fn what_is_seen_is_the_schema_an_alter_left() {
        let mut db = made();
        let fresh = Seen::of(&db);
        assert!(!fresh.coll(C::A).has("x0"));
        assert_eq!(fresh.coll(C::T).ttl, Some(draw::TTL));
        run(&mut db, "alter collection a add field x0 int @hash");
        run(&mut db, "alter collection a add field x1 text");
        run(&mut db, "alter collection a drop field x1");
        run(&mut db, "create index on a (x0, n) @unique");
        run(&mut db, "alter collection t alter field at @sorted");
        let m = Seen::of(&db);
        let a = m.coll(C::A);
        assert_eq!(
            a.field("x0").map(|f| (f.ty, f.ix)),
            Some((Ty::Int, Ix::Hash))
        );
        assert!(!a.has("x1"));
        assert!(a
            .composites
            .iter()
            .any(|k| k.keys == ["x0", "n"] && k.unique));
        assert_eq!(m.coll(C::T).ttl, None);
        assert_eq!(m.coll(C::T).field("at").map(|f| f.ix), Some(Ix::Sorted));
        // The model's own fields keep what the model made them.
        assert_eq!(a.field("u").map(|f| f.ix), Some(Ix::Unique));
        assert_eq!(m.coll(C::B).field("vb").map(|f| f.ix), Some(Ix::Bit));
    }

    /// A row past its time is seen, though no read finds it; its id is
    /// past the next the generator would name.
    #[test]
    fn a_row_past_its_time_is_held_and_not_visible() {
        let mut db = made();
        run(&mut db, "put t {id: 4, at: 1000, k: 1}");
        run(&mut db, "put t {id: 7, at: 32503680000000, k: 2}");
        let m = Seen::of(&db);
        assert_eq!(m.visible(C::T), vec![7]);
        assert_eq!(
            m.coll(C::T).rows.keys().copied().collect::<Vec<_>>(),
            [4, 7]
        );
        assert_eq!(m.coll(C::T).next_id, 8);
        assert_eq!(m.found(C::T, Some(&F::Expired)), 1);
    }

    /// The model's steps drawn against what the database holds are refused
    /// only where the model draws a refusal (`draw::failing`, a unique value
    /// taken, a field taken, a `require` one more, an overflow, a
    /// rollback): never for a field the collection lacks -- a block naming
    /// one an alter before it dropped among them -- nor a text read without
    /// its schema, a point's list taken for a vector's `f32`s.
    #[test]
    fn the_primarys_draws_are_refused_only_as_drawn() {
        const DRAWN_TO_FAIL: [&str; 7] = [
            "duplicate:",
            // A field taken, or one indexed already (`draw::schema`).
            "already exists:",
            "unmet:",
            "the int overflows 64 bits",
            "type error: field `n`: expected int, found text",
            "rolled back",
            "none past their time",
        ];
        let mut db = made();
        let mut landed = 0;
        for seed in 0..400 {
            let w = primary(seed, &Seen::of(&db));
            match w.run(&mut db) {
                Ok(None) => landed += 1,
                Ok(Some(why)) => assert!(
                    DRAWN_TO_FAIL.iter().any(|k| why.contains(k)),
                    "{}: {why}",
                    w.text()
                ),
                Err(e) => panic!("{e}"),
            }
        }
        assert!(landed > 200, "{landed} of 400 landed");
    }

    /// Which rows an app's filter reaches, as `reaches` reads it, is what
    /// the engine finds.
    #[test]
    fn a_filter_reaches_the_rows_the_engine_finds() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection tasks (title text, priority int)",
        );
        let held: Vec<i64> = (100..120).collect();
        for n in &held {
            run(
                &mut db,
                &format!("put tasks {{title: \"t\", priority: {n}}}"),
            );
        }
        run(&mut db, "put tasks {title: \"none\"}");
        let r = &mut Rng::seeded(7);
        for _ in 0..300 {
            let f = filter_over(r, "priority", &held, 0);
            let q = fennec_ql::parse_one(&format!("get tasks where {} select priority", f.text()))
                .unwrap();
            let found: Vec<i64> = match db.query(&q, &[]).unwrap() {
                Response::Rows(rs) => rs
                    .rows
                    .iter()
                    .filter_map(|r| match r.values[0] {
                        Value::Int(n) => Some(n),
                        _ => None,
                    })
                    .collect(),
                other => panic!("{other:?}"),
            };
            let want: Vec<i64> = held
                .iter()
                .copied()
                .filter(|n| reaches(&f, "priority", *n))
                .collect();
            let mut found = found;
            found.sort_unstable();
            assert_eq!(found, want, "{}", f.text());
        }
    }
}
