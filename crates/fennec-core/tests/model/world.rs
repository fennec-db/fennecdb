//! The engine beside its model: a database over a file in memory, each
//! step run on both and every answer, row, record and graph held to the
//! model's -- and every index's answer to the scan's over a twin field.

use super::draw::*;
use super::model::*;
use fennec_core::prelude::{Database, Response, Sink, Statement, Value};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering as Atomic};
use std::sync::{Arc, Mutex};

// ----------------------------------------------------------- the engine

/// A file in memory: appends go to its end, a rewrite replaces it.
#[derive(Clone)]
pub(crate) struct Tap {
    pub(crate) file: Arc<Mutex<Vec<u8>>>,
    pub(crate) rewrites: Arc<AtomicUsize>,
}

impl Sink for Tap {
    fn append(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.file.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        *self.file.lock().unwrap() = bytes.to_vec();
        self.rewrites.fetch_add(1, Atomic::Relaxed);
        Ok(())
    }
}

/// How a step diverged from the model: `what` names the check, which a
/// shrunk run must fail the same way.
#[derive(Debug)]
pub(crate) struct Divergence {
    pub(crate) what: &'static str,
    pub(crate) detail: String,
}

pub(crate) enum Halt {
    Diverged(Divergence),
    /// The model cannot answer for a step -- a shrunk run's, which then
    /// does not count as diverging.
    Unknown(String),
}

pub(crate) fn diverged<T>(what: &'static str, detail: impl Into<String>) -> Result<T, Halt> {
    Err(Halt::Diverged(Divergence {
        what,
        detail: detail.into(),
    }))
}

pub(crate) fn uvarint(b: &[u8], p: &mut usize) -> Option<u64> {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let byte = *b.get(*p)?;
        *p += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Where each whole record from `from` on ends: `[kind][collection][length]
/// [body]`, the length always read (docs/design/storage.md#file-format).
pub(crate) fn record_ends(b: &[u8], from: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < b.len() {
        let mut p = pos + 1;
        let (Some(_), Some(len)) = (uvarint(b, &mut p), uvarint(b, &mut p)) else {
            break;
        };
        p += len as usize;
        if p > b.len() {
            break;
        }
        out.push(p);
        pos = p;
    }
    out
}

/// How many of the steps since the image `World::history` keeps: what a
/// cut back to one of their ends must leave.
pub(crate) const KEPT: usize = 8;

/// What a step's state check reads `t`'s rows past their time with.
pub(crate) const EXPIRED: &str = "get t where expired()";

/// A database over a file in memory, and its model.
pub(crate) struct World {
    pub(crate) db: Database,
    pub(crate) tap: Tap,
    pub(crate) m: Model,
    /// The file's length at the image's end and at each step's end since,
    /// and what the model held then.
    pub(crate) history: Vec<(usize, Model)>,
    pub(crate) rewrites: usize,
    /// The reads of a step's state check, parsed once: `get` of each
    /// collection, in `ALL`'s order, then [`EXPIRED`]. Their texts hold no
    /// vector, so `parse_one_for` reads them as the text alone says,
    /// whatever the schema; parsed at every check, `get` alone was 54 000
    /// parses of four texts in 40 seeds.
    pub(crate) reads: Vec<Statement>,
}

impl World {
    pub(crate) fn new() -> World {
        let tap = Tap {
            file: Arc::new(Mutex::new(fennec_core::engine::MAGIC.to_vec())),
            rewrites: Arc::default(),
        };
        let mut db = Database::with_sink(Box::new(tap.clone()));
        let mut m = Model::new();
        db.set_clock(Some(m.clock));
        for coll in &m.cs {
            let text = create(coll);
            let stmt = fennec_ql::parse_one(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            db.execute(&stmt).unwrap_or_else(|e| panic!("{text}: {e}"));
        }
        m.writes = db.change_seq();
        // The collections are in the image, so that no crash goes back past
        // them.
        db.checkpoint().expect("checkpoint");
        let len = tap.file.lock().unwrap().len();
        let reads = ALL
            .iter()
            .map(|c| format!("get {}", c.name()))
            .chain([EXPIRED.to_string()])
            .map(|text| {
                fennec_ql::parse_one_for(&db, &text).unwrap_or_else(|e| panic!("{text}: {e}"))
            })
            .collect();
        World {
            db,
            rewrites: tap.rewrites.load(Atomic::Relaxed),
            tap,
            history: vec![(len, m.clone())],
            m,
            reads,
        }
    }

    pub(crate) fn file(&self) -> Vec<u8> {
        self.tap.file.lock().unwrap().clone()
    }

    pub(crate) fn len(&self) -> usize {
        self.tap.file.lock().unwrap().len()
    }

    fn read_text(&self, text: &str) -> Result<Statement, Halt> {
        fennec_ql::parse_one_for(&self.db, text)
            .or_else(|e| diverged("parse", format!("{text}: {e}")))
    }

    pub(crate) fn parse(&self, text: &str) -> Result<Statement, Halt> {
        let stmt = self.read_text(text)?;
        // Each literal is of the kind its field holds, so nothing of it is
        // refused as compared with another's, and each field is there.
        match self.db.kinds_held(&stmt, &[]) {
            Ok(()) => Ok(stmt),
            Err(e) => diverged("kinds", format!("{text}: {e}")),
        }
    }

    pub(crate) fn exec(
        &mut self,
        text: &str,
    ) -> Result<fennec_core::error::Result<Response>, Halt> {
        let stmt = self.parse(text)?;
        Ok(self.db.execute_with(&stmt, &[]))
    }

    pub(crate) fn query(&self, text: &str) -> Result<fennec_core::error::Result<Response>, Halt> {
        let stmt = self.parse(text)?;
        Ok(self.db.query(&stmt, &[]))
    }

    /// The ids, and the scores, a read answered.
    pub(crate) fn hits(&self, text: &str) -> Result<Vec<(u64, Option<f32>)>, Halt> {
        match self.query(text)? {
            Ok(Response::Rows(rs)) => Ok(rs.rows.iter().map(|r| (r.id, r.score)).collect()),
            other => diverged("read", format!("{text}: {other:?}")),
        }
    }

    pub(crate) fn step(&mut self, step: &Step) -> Result<(), Halt> {
        let before = self.len();
        match step {
            Step::Run(st) => {
                let want = self.m.run(st).map_err(Halt::Unknown)?;
                let text = st.text();
                let got = self.exec(&text)?;
                held(&text, &want, &got)?;
            }
            Step::Block(sts) => self.block(sts)?,
            Step::Begin(sts, commit) => self.begin(sts, *commit)?,
            Step::Compact => {
                let got = self.exec("compact")?;
                held("compact", &Want::Done, &got)?;
            }
            Step::Checkpoint => {
                if let Err(e) = self.db.checkpoint() {
                    return diverged("checkpoint", e.to_string());
                }
            }
            Step::Clock(t) => {
                self.db.set_clock(Some(*t));
                self.m.clock = *t;
            }
            Step::Sweep => self.sweep()?,
            Step::Reopen => {
                let bytes = self.file();
                self.reopen(&bytes, bytes.len())?;
            }
            Step::Crash(back, cut) => self.crash(*back, *cut)?,
            Step::Check(reads) => {
                for r in reads {
                    self.read(r)?;
                }
                return Ok(());
            }
            Step::Graph(seed, rows) => self.graph(*seed, *rows)?,
        }
        if !matches!(step, Step::Reopen | Step::Crash(..) | Step::Clock(_)) {
            self.landed(before)?;
        }
        // The counter a replica and `/_changes` go by: moved by each write
        // that landed, as many as it wrote, and taken back by a crash and
        // an open to the writes the file holds -- never a change number
        // reused.
        if self.db.change_seq() != self.m.writes {
            return diverged(
                "counter",
                format!(
                    "the engine's change counter stands at {}, the model's at {}",
                    self.db.change_seq(),
                    self.m.writes
                ),
            );
        }
        self.state(step)
    }

    /// The history kept up after a step: a rewrite starts it again, and a
    /// step that wrote appended one record, whole.
    pub(crate) fn landed(&mut self, before: usize) -> Result<(), Halt> {
        let rewrites = self.tap.rewrites.load(Atomic::Relaxed);
        let len = self.len();
        if rewrites != self.rewrites {
            self.rewrites = rewrites;
            self.history = vec![(len, self.m.clone())];
        } else if len != before {
            // Read in place: copied, the whole file was copied again after
            // every write.
            let ends = record_ends(&self.tap.file.lock().unwrap(), before);
            if ends != [len] {
                return diverged(
                    "one write, one record",
                    format!("the step appended {before}..{len}, records ending at {ends:?}"),
                );
            }
            self.history.push((len, self.m.clone()));
            if self.history.len() > KEPT {
                self.history.remove(1);
            }
        }
        Ok(())
    }

    pub(crate) fn block(&mut self, sts: &[St]) -> Result<(), Halt> {
        let texts: Vec<String> = sts.iter().map(St::text).collect();
        // A server asks a batch's line its kinds once those before it ran: here
        // what follows a change of fields is read alone, and asked in `begin`,
        // which runs its statements one by one.
        let mut altered = false;
        let parsed = (sts.iter().zip(&texts))
            .map(|(st, text)| {
                let of = match altered {
                    true => self.read_text(text),
                    false => self.parse(text),
                };
                altered |= matches!(st, St::Add { .. } | St::Drop { .. } | St::Rename { .. });
                of
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut next = self.m.clone();
        let mut wants = Vec::new();
        let mut stopped = None;
        for (i, st) in sts.iter().enumerate() {
            match next.run(st).map_err(Halt::Unknown)? {
                Want::Fail(k) => {
                    stopped = Some((i, k));
                    break;
                }
                w => wants.push(w),
            }
        }
        let refs: Vec<(&Statement, &[Value])> = parsed.iter().map(|s| (s, &[][..])).collect();
        let got = self.db.execute_block(&refs);
        match (stopped, got) {
            (None, Ok(answers)) => {
                for ((text, want), got) in texts.iter().zip(&wants).zip(answers) {
                    held(text, want, &Ok(got))?;
                }
                self.m = next;
                Ok(())
            }
            (Some((i, k)), Err((j, e))) if i == j && k.takes(&e) => Ok(()),
            (stopped, got) => diverged(
                "block",
                format!(
                    "[block] {}\n  model: stops at {stopped:?}\n  engine: {got:?}",
                    texts.join("; ")
                ),
            ),
        }
    }

    pub(crate) fn begin(&mut self, sts: &[St], commit: bool) -> Result<(), Halt> {
        if let Err(e) = self.db.begin() {
            return diverged("begin", e.to_string());
        }
        let mut next = self.m.clone();
        let mut whole = true;
        for st in sts {
            let text = st.text();
            let outcome = next
                .run(st)
                .map_err(Halt::Unknown)
                .and_then(|want| Ok((self.exec(&text)?, want)))
                .and_then(|(got, want)| held(&text, &want, &got).map(|_| want));
            match outcome {
                Ok(Want::Fail(_)) => {
                    whole = false;
                    break;
                }
                Ok(_) => {}
                Err(h) => {
                    self.db.rollback();
                    return Err(h);
                }
            }
        }
        if commit && whole {
            if let Err(e) = self.db.commit() {
                return diverged("commit", e.to_string());
            }
            self.m = next;
        } else {
            self.db.rollback();
        }
        Ok(())
    }

    /// A graph run: `z` filled with `n` vectors drawn from `seed` in one
    /// `put` -- 2 200 in the weekly run, so that past the first 1 024 its
    /// batch links in parallel and past 2 048 the bit index codes its
    /// vectors -- a second `put` writing some rows again, one twice, and
    /// some new, linking in parallel into the graph the first made; rows
    /// deleted; each graph searched to a limit, over a filter's rows --
    /// few, or most -- and over every row, through the graph and exactly;
    /// and `z` emptied. One block, one record: the model's `z` is as empty
    /// after it as before, its counter moved by every row written and
    /// deleted.
    pub(crate) fn graph(&mut self, seed: u64, n: u64) -> Result<(), Halt> {
        // What a statement of the run answers: a count, or a search's rows
        // -- the field, the query, the rows it may answer and the limit --
        // held to the best scores where it is exact.
        enum Ask {
            Count(usize),
            Near(&'static str, Vec<f32>, Vec<(u64, Vec<f32>)>, u64, bool),
        }
        let mut r = Rng::seeded(seed);
        // Eight components, each a quarter from -1 to 1, which a half holds
        // exactly: some 43 million vectors, so few rows share one.
        let vector = |r: &mut Rng| loop {
            let v: Vec<f32> = (0..8).map(|_| r.range(-4, 4) as f32 / 4.0).collect();
            if v.iter().any(|x| *x != 0.0) {
                break v;
            }
        };
        let doc = |id: u64, v: &[f32]| {
            let v = lit(&Value::Vector(v.to_vec()));
            format!("{{id: {id}, n: {}, e: {v}, eb: {v}, eh: {v}}}", id % 7)
        };
        let mut sts: Vec<(String, Ask)> = Vec::new();
        let mut rows: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
        let mut docs = Vec::with_capacity(n as usize);
        for id in 1..=n {
            let v = vector(&mut r);
            docs.push(doc(id, &v));
            rows.insert(id, v);
        }
        sts.push((
            format!("put z [{}]", docs.join(", ")),
            Ask::Count(docs.len()),
        ));
        // Rows written again and new ones, one id twice: the batch written
        // into the graph the first `put` made.
        docs.clear();
        let twice = 1 + r.below(n);
        for i in 0..4 + r.upto(6) {
            let id = match (i, r.one_in(3)) {
                (0 | 1, _) => twice,
                (_, true) => n + 1 + r.below(4),
                (_, false) => 1 + r.below(n),
            };
            let v = vector(&mut r);
            docs.push(doc(id, &v));
            rows.insert(id, v);
        }
        sts.push((
            format!("put z [{}]", docs.join(", ")),
            Ask::Count(docs.len()),
        ));
        let gone: Vec<u64> = (0..1 + n / 8).map(|_| 1 + r.below(n + 4)).collect();
        let taken = gone.iter().filter(|id| rows.remove(id).is_some()).count();
        let list: Vec<String> = gone.iter().map(u64::to_string).collect();
        sts.push((
            format!("del z where id in [{}]", list.join(", ")),
            Ask::Count(taken),
        ));
        for field in Z {
            for _ in 0..2 {
                // A row's own vector now and then, which it scores 1 to.
                let q = match r.one_in(3) && !rows.is_empty() {
                    true => rows.values().nth(r.upto(rows.len())).cloned().unwrap(),
                    false => vector(&mut r),
                };
                let (filter, keep): (Option<F>, fn(u64) -> bool) = match r.below(3) {
                    0 => (None, |_| true),
                    1 => (Some(F::Cmp("n".into(), Op::Ne, Value::Int(3))), |id| {
                        id % 7 != 3
                    }),
                    _ => (Some(F::Cmp("n".into(), Op::Eq, Value::Int(3))), |id| {
                        id % 7 == 3
                    }),
                };
                let kept: Vec<(u64, Vec<f32>)> = rows
                    .iter()
                    .filter(|(id, _)| keep(**id))
                    .map(|(id, v)| (*id, v.clone()))
                    .collect();
                let limit = 1 + r.below(10);
                let ql = lit(&Value::Vector(q.clone()));
                for exact in [false, true] {
                    let text = near_text(C::Z, field, &ql, &filter, exact, Some(limit));
                    let ask = Ask::Near(field, q.clone(), kept.clone(), limit, exact);
                    sts.push((text, ask));
                }
            }
        }
        sts.push(("del z where id > 0".to_string(), Ask::Count(rows.len())));
        let writes = sts.iter().fold(0, |w, (_, a)| match a {
            Ask::Count(k) => w + *k as u64,
            Ask::Near(..) => w,
        });
        // A statement as a divergence names it: the first `put`'s text is
        // thousands of rows.
        let named = |text: &str| match text.len() > 300 {
            true => format!("{} ... ({} bytes)", &text[..300], text.len()),
            false => text.to_string(),
        };
        let parsed = sts
            .iter()
            .map(|(text, _)| self.parse(text))
            .collect::<Result<Vec<_>, _>>()?;
        let refs: Vec<(&Statement, &[Value])> = parsed.iter().map(|s| (s, &[][..])).collect();
        let answers = match self.db.execute_block(&refs) {
            Ok(a) => a,
            Err((i, e)) => return diverged("graph", format!("{}: {e}", named(&sts[i].0))),
        };
        for ((text, ask), got) in sts.iter().zip(answers) {
            match (ask, got) {
                (Ask::Count(k), Response::Affected(m)) if *k == m => {}
                (Ask::Near(field, q, kept, limit, exact), Response::Rows(rs)) => {
                    let hits: Vec<(u64, Option<f32>)> =
                        rs.rows.iter().map(|r| (r.id, r.score)).collect();
                    let slack = self
                        .m
                        .coll(C::Z)
                        .field(field)
                        .map_or(1e-5, |f| f.ty.slack());
                    near_held(text, &hits, q, kept, Some(*limit), slack, *exact)?;
                }
                (_, got) => return diverged("graph", format!("{}: {got:?}", named(text))),
            }
        }
        self.m.writes += writes;
        Ok(())
    }

    pub(crate) fn sweep(&mut self) -> Result<(), Halt> {
        let want = self.m.past_their_time(C::T);
        let now = self.m.clock;
        let ids = match self.db.expired("t", now, 100_000) {
            Ok(ids) => ids,
            Err(e) => return diverged("sweep", e.to_string()),
        };
        if ids != want {
            return diverged(
                "sweep",
                format!("past their time: model {want:?}, engine {ids:?}"),
            );
        }
        match self.db.sweep("t", now, &ids) {
            Ok(n) if n == want.len() => {}
            other => return diverged("sweep", format!("swept {other:?} of {want:?}")),
        }
        self.m.writes += want.len() as u64;
        let coll = self.m.coll_mut(C::T);
        for id in want {
            coll.let_go(id);
        }
        Ok(())
    }

    /// The database opened again from `bytes`, which must be whole up to
    /// `whole`, and the file cut there, as `fs::open` cuts it.
    pub(crate) fn reopen(&mut self, bytes: &[u8], whole: usize) -> Result<(), Halt> {
        // The old one goes first, as a process that ended.
        self.db = Database::new();
        let mut db = Database::with_sink(Box::new(self.tap.clone()));
        let took = match db.load(bytes) {
            Ok(n) => n,
            Err(e) => return diverged("open", format!("{e}, the file {} bytes", bytes.len())),
        };
        if took != whole {
            return diverged(
                "open",
                format!(
                    "took {took} bytes of {}, where {whole} are whole",
                    bytes.len()
                ),
            );
        }
        {
            let mut file = self.tap.file.lock().unwrap();
            *file = bytes.to_vec();
            file.truncate(took);
        }
        db.set_clock(Some(self.m.clock));
        self.db = db;
        Ok(())
    }

    pub(crate) fn crash(&mut self, back: usize, cut: Cut) -> Result<(), Halt> {
        let mut bytes = self.file();
        let image = self.history[0].0;
        let ends = record_ends(&bytes, image);
        let last = ends.last().copied().unwrap_or(image);
        if last != bytes.len() || self.history.last().map(|h| h.0) != Some(bytes.len()) {
            return diverged(
                "records",
                format!(
                    "the file is {} bytes, its records end at {ends:?}, the steps at {:?}",
                    bytes.len(),
                    self.history.iter().map(|h| h.0).collect::<Vec<_>>()
                ),
            );
        }
        // The boundary a step ended at, `back` steps back, the image's at
        // most.
        let k = back.min(self.history.len() - 1);
        let (at, m) = {
            let (at, m) = &self.history[self.history.len() - 1 - k];
            (*at, m.clone())
        };
        let next = ends.iter().copied().find(|e| *e > at);
        match (cut, next) {
            (Cut::Clean, _) => bytes.truncate(at),
            (Cut::Zeros(z), _) => {
                bytes.truncate(at);
                bytes.resize(at + z, 0);
            }
            (Cut::Torn(keep), Some(end)) => bytes.truncate(at + 1 + keep % (end - at - 1)),
            (Cut::Zeroed(from), Some(end)) => {
                // From a byte of the record that is not zero already:
                // zeros over zeros to its end leave it whole, and an open
                // rightly keeps it (seed 1044 of 20 000 steps, its last
                // bytes 0).
                let last = (at..end).rev().find(|&i| bytes[i] != 0).unwrap_or(at);
                bytes[(at + from % (end - at)).min(last)..].fill(0);
            }
            // Nothing after the boundary to tear: zeros after it.
            (Cut::Torn(z) | Cut::Zeroed(z), None) => bytes.resize(at + 1 + z % 64, 0),
        }
        self.reopen(&bytes, at)?;
        self.history.retain(|(len, _)| *len <= at);
        // The rows go back with the file; the clock is the world's.
        let clock = self.m.clock;
        self.m = m;
        self.m.clock = clock;
        Ok(())
    }

    /// Every row each collection a step may have changed holds -- the
    /// living through a read, those past their time through `expired()` --
    /// as the model holds them.
    pub(crate) fn state(&self, step: &Step) -> Result<(), Halt> {
        let touched: Vec<C> = match step {
            Step::Run(st) => vec![st.coll()],
            Step::Block(sts) | Step::Begin(sts, _) => sts.iter().map(St::coll).collect(),
            Step::Sweep => vec![C::T],
            Step::Graph(..) => vec![C::Z],
            _ => ALL.to_vec(),
        };
        // What each graph holds, asked once a step.
        let stats = match cfg!(feature = "vector") {
            true => self.db.stats(),
            false => Vec::new(),
        };
        for c in ALL.into_iter().filter(|c| touched.contains(c)) {
            let coll = self.m.coll(c);
            let cut = self.m.cut(c);
            // Held where the model keeps its rows; only a divergence builds
            // them, to be told as `held_as` tells it.
            let told = |text: &str, ids: Vec<u64>, got| {
                let columns = coll.columns();
                let rows = ids
                    .into_iter()
                    .map(|id| (id, coll.values(id, &coll.rows[&id], &columns)))
                    .collect();
                held_as("state", text, &Want::Rows(columns, rows), got)
            };
            let got = self.db.query(&self.reads[c as usize], &[]);
            let living = coll.rows.iter().filter(|(_, row)| coll.alive(row, cut));
            if !rows_are(coll, living, &got) {
                told(&format!("get {}", c.name()), self.m.visible(c), &got)?;
            }
            // Each graph holds a document for every row holding its field's
            // vector, those past their time among them, and none other: a
            // vector a `put` left waiting for a row it took out again, or
            // wrote over with none, was linked as the statement ended, for
            // a row that held none -- which `near` answered only once the
            // id held a row again, if ever.
            if cfg!(feature = "vector") {
                let held = stats.iter().find(|s| s.name == c.name());
                for f in coll.fields.iter().filter(|f| f.ix.graph()) {
                    let want = coll
                        .rows
                        .values()
                        .filter(|r| r.contains_key(&f.name))
                        .count();
                    let got = held
                        .and_then(|s| s.vector_indexes.iter().find(|v| v.field == f.name))
                        .map(|v| v.count);
                    if got != Some(want) {
                        return diverged(
                            "graph",
                            format!(
                                "`{}.{}`'s graph holds {got:?} documents, where {want} rows \
                                 hold its vector",
                                c.name(),
                                f.name
                            ),
                        );
                    }
                }
            }
            if c == C::T {
                let got = self.db.query(&self.reads[ALL.len()], &[]);
                if coll.ttl.is_none() && !coll.rows.is_empty() {
                    held_as("state", EXPIRED, &Want::Fail(Kind::Query), &got)?;
                } else {
                    let past = coll
                        .rows
                        .iter()
                        .filter(|(id, _)| cut.is_some_and(|cut| coll.expired(**id, cut)));
                    if !rows_are(coll, past, &got) {
                        told(EXPIRED, self.m.past_their_time(c), &got)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn read(&self, r: &Read) -> Result<(), Halt> {
        let model = |ids: Result<Vec<u64>, Out>| match ids {
            Ok(ids) => Ok(ids),
            Err(Out::Unknown(why)) => Err(Halt::Unknown(why)),
            Err(Out::Fail(k)) => Err(Halt::Unknown(format!("a read refused: {k:?}"))),
        };
        match r {
            Read::Twins {
                c,
                filter,
                order,
                limit,
                offset,
                with,
            } => {
                let want = model(self.m.pick(*c, filter.as_ref(), order, *limit, *offset))?;
                let mut forms = vec![(filter.clone(), order.clone())];
                for renames in with {
                    let mut f = filter.clone();
                    let mut o = order.clone();
                    for (from, to) in renames {
                        f = f.map(|f| f.renamed(from, to));
                        for (k, _) in &mut o {
                            if k == from {
                                *k = to.to_string();
                            }
                        }
                    }
                    forms.push((f, o));
                }
                for (f, o) in forms {
                    let text = format!(
                        "get {} select id{}",
                        c.name(),
                        tail(&f, &o, *limit, *offset, None)
                    );
                    let got: Vec<u64> = self.hits(&text)?.into_iter().map(|h| h.0).collect();
                    if got != want {
                        return diverged(
                            "read",
                            format!("{text}\n  model: {want:?}\n  engine: {got:?}"),
                        );
                    }
                }
            }
            Read::Count { c, filter } => {
                let want = model(self.m.pick(*c, filter.as_ref(), &[], None, 0))?.len() as i64;
                let text = format!("get {}{} count", c.name(), tail(filter, &[], None, 0, None));
                match self.query(&text)? {
                    Ok(Response::Rows(rs))
                        if rs.rows.len() == 1 && rs.rows[0].values == [Value::Int(want)] => {}
                    got => {
                        return diverged(
                            "count",
                            format!("{text}\n  model: {want}\n  engine: {got:?}"),
                        )
                    }
                }
            }
            Read::Match(word) => {
                let b = self.m.coll(C::B);
                let want: Vec<u64> = self
                    .m
                    .visible(C::B)
                    .into_iter()
                    .filter(|id| match b.rows[id].get("body") {
                        Some(Value::Text(t)) => t.split(' ').any(|w| w == *word),
                        _ => false,
                    })
                    .collect();
                let text = format!("get b select id match body \"{word}\" order id");
                let got: Vec<u64> = self.hits(&text)?.into_iter().map(|h| h.0).collect();
                if got != want {
                    return diverged(
                        "match",
                        format!("{text}\n  model: {want:?}\n  engine: {got:?}"),
                    );
                }
            }
            Read::Near {
                c,
                field,
                q,
                filter,
                limit,
            } => {
                let coll = self.m.coll(*c);
                let slack = coll.field(field).map_or(1e-5, |f| f.ty.slack());
                let rows: Vec<(u64, Vec<f32>)> =
                    model(self.m.pick(*c, filter.as_ref(), &[], None, 0))?
                        .into_iter()
                        .filter_map(|id| match coll.rows[&id].get(*field) {
                            Some(Value::Vector(v)) => Some((id, v.clone())),
                            _ => None,
                        })
                        .collect();
                let ql = lit(&Value::Vector(q.to_vec()));
                let texts =
                    [false, true].map(|exact| near_text(*c, field, &ql, filter, exact, *limit));
                let graph = self.hits(&texts[0])?;
                let exact = self.hits(&texts[1])?;
                near_held(&texts[0], &graph, q, &rows, *limit, slack, true)?;
                near_held(&texts[1], &exact, q, &rows, *limit, slack, true)?;
                // The graph finds what `exact` measures, to the bit: every
                // row and its score where nothing limits them, the scores
                // where a limit leaves ties to either.
                let same = match limit {
                    None => {
                        let by_id = |h: &[(u64, Option<f32>)]| {
                            let mut h = bits(h);
                            h.sort_unstable();
                            h
                        };
                        by_id(&graph) == by_id(&exact)
                    }
                    Some(_) => {
                        let scores = |h: &[(u64, Option<f32>)]| {
                            let mut s: Vec<Option<u32>> =
                                h.iter().map(|h| h.1.map(f32::to_bits)).collect();
                            s.sort_unstable();
                            s
                        };
                        scores(&graph) == scores(&exact)
                    }
                };
                if !same {
                    return diverged(
                        "near",
                        format!("{}\n  graph: {graph:?}\n  exact: {exact:?}", texts[0]),
                    );
                }
            }
            Read::Sparse(q, limit) => {
                let page = limit.map(|l| format!(" limit {l}")).unwrap_or_default();
                let text = format!("get b select id near sp {}{page}", lit(q));
                let index = self.hits(&text)?;
                let exact =
                    self.hits(&format!("get b select id near sp {} exact{page}", lit(q)))?;
                if bits(&index) != bits(&exact) {
                    return diverged(
                        "sparse",
                        format!("{text}\n  index: {index:?}\n  exact: {exact:?}"),
                    );
                }
                if limit.is_none() {
                    let b = self.m.coll(C::B);
                    let want: Vec<u64> = self
                        .m
                        .visible(C::B)
                        .into_iter()
                        .filter(|id| b.rows[id].get("sp").is_some_and(|s| overlaps(s, q)))
                        .collect();
                    let mut ids: Vec<u64> = index.iter().map(|h| h.0).collect();
                    ids.sort_unstable();
                    if ids != want {
                        return diverged(
                            "sparse",
                            format!("{text}\n  model: {want:?}\n  engine: {ids:?}"),
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

/// The cosine of two vectors, in `f64`: what `near` over a cosine graph
/// scores, within `f32`'s error.
pub(crate) fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm = |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b))
}

pub(crate) fn bits(hits: &[(u64, Option<f32>)]) -> Vec<(u64, Option<u32>)> {
    hits.iter()
        .map(|(id, s)| (*id, s.map(f32::to_bits)))
        .collect()
}

/// A `near` answer held to `rows`, the rows it may answer with their
/// vectors: as many as `limit` leaves of them, none twice, nearest first,
/// each scored by its own vector's cosine to `q` within `slack` -- a vector
/// the graph still held for a row written since, or for one gone, scores
/// a row by a vector it does not hold. `best`: the scores are the best the
/// rows have, in order, as an exact search's are and a graph's over a few
/// rows; over thousands the graph may miss one, and is held to the rest.
pub(crate) fn near_held(
    text: &str,
    hits: &[(u64, Option<f32>)],
    q: &[f32],
    rows: &[(u64, Vec<f32>)],
    limit: Option<u64>,
    slack: f64,
    best: bool,
) -> Result<(), Halt> {
    let mut top: Vec<f64> = rows.iter().map(|(_, v)| cosine(q, v)).collect();
    top.sort_by(|a, b| b.total_cmp(a));
    top.truncate(limit.map_or(usize::MAX, |l| l as usize));
    let wrong = |why: String| {
        let some = &hits[..hits.len().min(12)];
        diverged(
            "near",
            format!(
                "{text}\n  {why}\n  engine: {some:?}, of {} rows",
                rows.len()
            ),
        )
    };
    if hits.len() != top.len() {
        return wrong(format!(
            "{} rows answered, where {} are",
            hits.len(),
            top.len()
        ));
    }
    let mut seen = Vec::with_capacity(hits.len());
    let mut last = f64::INFINITY;
    for (i, (id, score)) in hits.iter().enumerate() {
        let Some((_, v)) = rows.iter().find(|(r, _)| r == id) else {
            return wrong(format!("row {id}: no row it may answer holds a vector"));
        };
        if seen.contains(id) {
            return wrong(format!("row {id} twice"));
        }
        seen.push(*id);
        let cos = cosine(q, v);
        let Some(s) = score.map(f64::from) else {
            return wrong(format!("row {id} unscored"));
        };
        let held =
            (s - cos).abs() <= slack && s <= last + slack && (!best || (s - top[i]).abs() <= slack);
        if !held {
            return wrong(format!(
                "row {id}, answered {i}th, scored {s}: its vector {v:?} scores {cos}, \
                 the {i}th best {}",
                top[i]
            ));
        }
        last = s;
    }
    Ok(())
}

/// Whether `got` answers `rows` as a `get` of the whole collection does:
/// `coll`'s columns, the id first, and each row's id and values -- what
/// `held_as` holds `Want::Rows` of `Coll::values` to, without building
/// them. Built at every check, each value cloned out of its row, they
/// were 9% of a run; a check reads 13 rows a collection on average.
pub(crate) fn rows_are<'a>(
    coll: &Coll,
    rows: impl Iterator<Item = (&'a u64, &'a Rc<Row>)>,
    got: &fennec_core::error::Result<Response>,
) -> bool {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let Ok(Response::Rows(rs)) = got else {
        return false;
    };
    let width = 1 + coll.fields.len();
    if rs.columns.len() != width || rs.columns[0] != "id" {
        return false;
    }
    // Each field and its column in the order a row's map keeps its names,
    // so that a row is read in one pass beside them: a search of the map
    // for each field cost as much as building the values had.
    let mut by_name: Vec<(&str, usize)> = Vec::with_capacity(coll.fields.len());
    for (i, f) in coll.fields.iter().enumerate() {
        if rs.columns[i + 1] != f.name {
            return false;
        }
        by_name.push((&f.name, i + 1));
    }
    by_name.sort_unstable();
    let mut answered = rs.rows.iter();
    for (id, row) in rows {
        let Some(r) = answered.next() else {
            return false;
        };
        // The model's value on the left, as `Vec`'s `==` compares them.
        let id_value = Value::Int(*id as i64);
        if r.id != *id || r.values.len() != width || id_value != r.values[0] {
            return false;
        }
        let mut held = row.iter().peekable();
        for &(name, column) in &by_name {
            let mut want = &Value::Null;
            while let Some(&(k, v)) = held.peek() {
                match k.as_str().cmp(name) {
                    Less => {
                        held.next();
                    }
                    Equal => {
                        want = v;
                        break;
                    }
                    Greater => break,
                }
            }
            if name == "id" {
                want = &id_value;
            }
            if *want != r.values[column] {
                return false;
            }
        }
    }
    answered.next().is_none()
}

pub(crate) fn held(
    text: &str,
    want: &Want,
    got: &fennec_core::error::Result<Response>,
) -> Result<(), Halt> {
    held_as("answer", text, want, got)
}

pub(crate) fn held_as(
    what: &'static str,
    text: &str,
    want: &Want,
    got: &fennec_core::error::Result<Response>,
) -> Result<(), Halt> {
    let same = match (want, got) {
        (Want::Count(n), Ok(Response::Affected(m))) => n == m,
        (Want::Rows(columns, rows), Ok(Response::Rows(rs))) => {
            *columns == rs.columns
                && rows.len() == rs.rows.len()
                && rows
                    .iter()
                    .zip(&rs.rows)
                    .all(|((id, values), r)| *id == r.id && *values == r.values)
        }
        (Want::Done, Ok(Response::Ok(_))) => true,
        (Want::Fail(k), Err(e)) => k.takes(e),
        _ => false,
    };
    if same {
        return Ok(());
    }
    let got = match got {
        Ok(Response::Rows(rs)) => format!(
            "{:?} {:?}",
            rs.columns,
            rs.rows
                .iter()
                .map(|r| (r.id, &r.values))
                .collect::<Vec<_>>()
        ),
        other => format!("{other:?}"),
    };
    diverged(what, format!("{text}\n  model: {want:?}\n  engine: {got}"))
}
