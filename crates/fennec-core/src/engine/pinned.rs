//! A long read answered beside the writers: what it reads pinned under the
//! read lock, and read once the lock is let go.
//!
//! A read takes the shared lock and a write the exclusive one, so a long
//! read held every writer for as long as it ran: a ledger's reconciliation
//! (a read-only `/batch` of three aggregates over a million entries,
//! 140-200 ms) held transfers up to 187-512 ms, 36 of them past 50 ms in
//! ten seconds (`make recon-bench`), and an aggregate of 50 000 groups
//! over a million events held every write -- and every read by id behind a
//! waiting write -- for its 0.8 s (`make concurrency-bench`). SQLite's WAL
//! reads a snapshot beside its writer.
//!
//! [`Database::pin`] takes, under the read lock, what a read of documents
//! alone needs -- each collection's schema and store, the store's segments
//! and mapped file shared and its id index copied, 12 bytes a row -- into a
//! database of its own, and the read runs on that with no lock held: the
//! database as it stood at the pin, whatever lands after it. Nothing a
//! write changes in place is shared: a write appending to a segment the pin
//! holds copies it first (`Arc::make_mut`), and a handover or a compact
//! that lets go of segments or of a file lets go of its own hold only.
//!
//! The indexes are not taken. A hash index's map, an ordered index's
//! chunks and a text index's postings are changed in place by every write;
//! a copy of one under the lock costs as much as the read it spares, and
//! one shared, copied by the first write to touch it, made that write wait
//! as long instead. A read an index answers is short besides, and is
//! answered under the lock as before: [`Database::pin`] declines it from
//! its shape, and one let through by mistake meets an index that refuses
//! ([`PINNED_OUT`]), which [`Pinned`] answers as "run it under the lock".
//! So a pinned read answers what the read under the lock at the pin would
//! have, or nothing.
//!
//! An image a server sends is pinned so too ([`PinnedImage`]): what it
//! copies and the id indexes under the read lock, its documents read as it
//! is written out.
//!
//! Native only: the browser module has one thread, and nothing to pin
//! beside.

use super::*;
use std::sync::atomic::AtomicUsize;

/// The rows a read reads at least for a pin to be worth it: the pin copies
/// the id index of what it reads, 12 bytes a row -- 0.26 to 0.87 ms for a
/// million, where a scan of them took 61 -- and a read of fewer than this
/// many holds a writer for under a millisecond.
pub const PIN_AT: usize = 10_000;

/// The bytes the pins of one database hold together at most: a pin past it
/// is declined, and the read runs under the lock. Each holds its copy of
/// the id indexes until it ends, 12 MB for a million rows.
pub const PIN_BUDGET: usize = 256 << 20;

/// What an index of a pinned collection answers: none is taken.
const PINNED_OUT: &str = "an index a pinned read does not hold";

/// What a long read runs on beside the writers ([`Database::pin`]): the
/// collections the statements read, as they stood at the pin. Run on it
/// the statements `pin` was handed, and only those; each answers `None`
/// where it reached for an index the pin left out, and the statements are
/// then run again together under the read lock.
pub struct Pinned {
    db: Database,
    seq: u64,
    held: usize,
    pins: Arc<AtomicUsize>,
}

impl Drop for Pinned {
    fn drop(&mut self) {
        self.pins.fetch_sub(self.held, Relaxed);
    }
}

/// `r`, or `None` where it is a pinned read's refusal to reach past what
/// it holds.
fn held<T>(r: Result<T>) -> Option<Result<T>> {
    match r {
        Err(e) if e.to_string().contains(PINNED_OUT) => None,
        r => Some(r),
    }
}

impl Pinned {
    /// The change the database stood at when it was pinned, which every
    /// answer of it is at: a read-only batch's `Fennec-Seq`.
    pub fn change_seq(&self) -> u64 {
        self.seq
    }

    /// The bytes it holds: the id indexes it copied.
    pub fn held_bytes(&self) -> usize {
        self.held
    }

    /// The database as it stood at the pin: its schemas, for what reads
    /// an answer after it -- a scoped token's mask reads a field's
    /// collation there.
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// [`Database::digest`] as at the pin ([`Database::pin_digest`]), read
    /// with no lock held: what the database held at [`Self::change_seq`].
    pub fn digest(&self) -> Result<Vec<(String, super::Digest)>> {
        self.db.digest()
    }

    /// [`Database::query`] as at the pin; `None` where it would use an
    /// index, for the caller to run it under the lock.
    pub fn query(&self, stmt: &Statement, params: &[Value]) -> Option<Result<Response>> {
        held(self.db.query(stmt, params))
    }

    /// [`Database::answer_subqueries`] as at the pin: a stream's inner
    /// `get`s answered beside the writers, `None` where one would use an
    /// index, for the caller to answer them under the lock.
    pub fn answer_subqueries(&self, filter: &mut Expr) -> Option<Result<()>> {
        held(self.db.answer_subqueries(filter))
    }

    /// [`Database::changes_held`] as at the pin: the ids `written` names,
    /// read under the lock the pin was taken under, judged and read as the
    /// rows stood then. `None` as [`Self::query`].
    pub fn changes_held(
        &self,
        collection: &str,
        written: Written,
        filter: Option<&Expr>,
        project: Option<&[String]>,
        lists: Option<&mut Lists>,
    ) -> Option<Result<Changes>> {
        held(
            self.db
                .changes_held(collection, written, filter, project, lists),
        )
    }

    /// [`Database::query_json`] as at the pin, `None` as [`Self::query`].
    pub fn query_json(
        &self,
        stmt: &Statement,
        params: &[Value],
        out: &mut String,
    ) -> Option<Result<Option<usize>>> {
        self.query_json_within(stmt, params, out, usize::MAX)
    }

    /// [`Database::query_json_within`] as at the pin, `None` as
    /// [`Self::query`].
    pub fn query_json_within(
        &self,
        stmt: &Statement,
        params: &[Value],
        out: &mut String,
        most: usize,
    ) -> Option<Result<Option<usize>>> {
        let at = out.len();
        let r = held(self.db.query_json_within(stmt, params, out, most));
        if r.is_none() {
            out.truncate(at);
        }
        r
    }

    /// [`Database::read_call`] as at the pin ([`Database::pin_call`]),
    /// `None` as [`Self::query`].
    #[cfg(feature = "statements")]
    pub fn read_call(&self, callee: &Callee) -> Option<Result<Response>> {
        held(self.db.read_call(callee))
    }

    /// [`Database::read_call_json`] as at the pin, `None` as
    /// [`Self::query_json`].
    #[cfg(feature = "statements")]
    pub fn read_call_json(&self, callee: &Callee, out: &mut String) -> Option<Result<CallRead>> {
        self.read_call_json_within(callee, out, usize::MAX)
    }

    /// [`Database::read_call_json_within`] as at the pin, `None` as
    /// [`Self::query_json`].
    #[cfg(feature = "statements")]
    pub fn read_call_json_within(
        &self,
        callee: &Callee,
        out: &mut String,
        most: usize,
    ) -> Option<Result<CallRead>> {
        let at = out.len();
        let r = held(self.db.read_call_json_within(callee, out, most));
        if r.is_none() {
            out.truncate(at);
        }
        r
    }
}

impl Database {
    /// What `stmts` -- one read, or a read-only batch read as one -- read,
    /// pinned as it stands, for them to run on once the lock is let go: a
    /// writer waits for this alone rather than for the read. `None` where
    /// they are better run under the lock: a statement that is not a `get`
    /// or a call whose body is `get`s (read as its body is), or that an
    /// index answers (its filter's equalities and ranges, an
    /// ordered walk, a facet a hash index counts, `match`, `near`,
    /// `lookup`) -- short, and an index cannot be pinned for nothing -- or
    /// none of them reading [`PIN_AT`] rows, or the pins past their budget.
    pub fn pin(&self, stmts: &[(&Statement, &[Value])]) -> Option<Pinned> {
        // A call is pinned as its body, judged as it will be on the pin
        // (which holds the table of statements): one refused, or one whose
        // body writes, is the lock's to answer.
        #[cfg(feature = "statements")]
        let (judged, bodies): (Vec<Callee>, Vec<(&Statement, &[Value])>);
        #[cfg(feature = "statements")]
        let stmts = match stmts.iter().any(|(s, _)| matches!(s, Statement::Call(_))) {
            false => stmts,
            true => {
                judged = (stmts.iter())
                    .filter_map(|(s, p)| match s {
                        Statement::Call(c) => Some(self.callee(c, p)),
                        _ => None,
                    })
                    .collect::<Result<_>>()
                    .ok()?;
                if judged.iter().any(|c| c.def.writes()) {
                    return None;
                }
                let mut calls = judged.iter();
                bodies = (stmts.iter())
                    .flat_map(|&(s, p)| match s {
                        Statement::Call(_) => calls.next().map_or(Vec::new(), |c| {
                            (c.def.body.iter()).map(|b| (b, &c.values[..])).collect()
                        }),
                        _ => vec![(s, p)],
                    })
                    .collect();
                &bodies[..]
            }
        };
        let mut long = self.pin_strays;
        let alone = stmts.len() == 1;
        for (stmt, params) in stmts {
            let Statement::Select(sel) = stmt else {
                return None;
            };
            if !self.pin_strays {
                long |= self.pinnable(sel, params, 0, alone)?;
            }
        }
        if !long {
            return None;
        }
        let mut names: Vec<&str> = Vec::new();
        for (stmt, _) in stmts {
            if let Statement::Select(sel) = stmt {
                reads(sel, &mut names);
            }
        }
        self.pinned_within(&names, None)
    }

    /// What a stream's look reads to answer its lists again and judge the
    /// rows written since its cursor by them, pinned: the collections the
    /// inner `get`s of `filter` read, where [`Self::pin`] would take a
    /// query of them alone, and beside them only the rows of `collection`
    /// that `written` names, as they stand -- for [`Pinned::answer_subqueries`]
    /// and [`Pinned::changes_held`]. Judged with the stream's whole shape,
    /// every look whose lists were due copied that collection's id index
    /// for the rows a write made: a million rows' 12 MB under the lock,
    /// 0.8-1.2 ms of CPU a stream at every write to ten notes whose list
    /// did not move. `None` where `pin` would decline the inner `get`s, short or
    /// answered by an index: the look answers them under the lock.
    pub fn pin_lists(&self, filter: &Expr, collection: &str, written: &Written) -> Option<Pinned> {
        let mut inner = Vec::new();
        inner_gets(filter, &mut inner);
        let mut long = self.pin_strays && !inner.is_empty();
        let mut names: Vec<&str> = Vec::new();
        for (_, sel) in inner {
            if !self.pin_strays {
                long |= self.pinnable(sel, &[], 0, false)?;
            }
            reads(sel, &mut names);
        }
        if !long {
            return None;
        }
        self.pinned_within(&names, Some((collection, &written.ids)))
    }

    /// The rows `ids` names of `collection`, pinned as they stand: a seed
    /// the lock answered -- an index's answer, a pin the ring passed --
    /// read beside the writers a page at a time rather than whole under the
    /// lock (`sse::seed`). It holds 12 bytes a row of the id index, as a
    /// pin of the collection does, but of those rows alone; `None` past the
    /// pins' budget.
    pub fn pin_rows(&self, collection: &str, ids: &[DocId]) -> Option<Pinned> {
        self.pinned_within(&[], Some((collection, ids)))
    }

    /// `names` pinned where the budget holds their id indexes, and the rows
    /// `beside` names of another collection, where a `get` reads none of it.
    fn pinned_within(&self, names: &[&str], beside: Option<(&str, &[DocId])>) -> Option<Pinned> {
        let rows = beside
            .filter(|(c, _)| !names.contains(c))
            .and_then(|(c, ids)| Some((c, self.collections.get(c)?.pinned_rows(ids))));
        let held: usize = (names.iter())
            .filter_map(|n| self.collections.get(n))
            .map(|c| c.store.pinned_bytes())
            .chain(rows.as_ref().map(|(_, c)| c.store.pinned_bytes()))
            .sum();
        if self.pins.fetch_add(held, Relaxed) + held > self.pin_budget {
            self.pins.fetch_sub(held, Relaxed);
            return None;
        }
        let mut p = self.pinned_of(names, held);
        if let Some((name, c)) = rows {
            p.db.collections.insert(name.to_string(), c);
            p.db.order.push(name.to_string());
        }
        Some(p)
    }

    /// [`Self::pin`] of a call judged already ([`Self::callee`]): its body,
    /// for [`Pinned::read_call`] to read once the lock is let go. `None`
    /// where the body writes, or where `pin` declines it.
    #[cfg(feature = "statements")]
    pub fn pin_call(&self, callee: &Callee) -> Option<Pinned> {
        if callee.def.writes() {
            return None;
        }
        let values = &callee.values[..];
        match callee.def.body.as_slice() {
            [s] => self.pin(&[(s, values)]),
            all => self.pin(&all.iter().map(|s| (s, values)).collect::<Vec<_>>()),
        }
    }

    /// The rows a read reads at least for [`Self::pin`] to take it: 0 pins
    /// every read it can answer, as a test does to run them all that way.
    pub fn set_pin_at(&mut self, rows: usize) {
        self.pin_at = rows;
    }

    /// The bytes this database's pins may hold together.
    pub fn set_pin_budget(&mut self, bytes: usize) {
        self.pin_budget = bytes;
    }

    /// Every read [`Self::pin`] or [`Self::pin_lists`] is handed pinned,
    /// one an index answers too: for a test to see a pinned read reach for
    /// the index, answer `None` and run again under the lock.
    #[doc(hidden)]
    pub fn set_pin_strays(&mut self, on: bool) {
        self.pin_strays = on;
    }

    /// Every collection pinned for [`Pinned::digest`]: the id indexes
    /// copied under the read lock, 12 bytes a row, and no document read.
    /// Never declined, nor held to [`PIN_BUDGET`], as an image is not
    /// ([`Self::pin_image`]): what it would decline to is every document
    /// read under the lock, every writer waiting the walk out.
    pub fn pin_digest(&self) -> Pinned {
        self.pin_every_collection()
    }

    /// Every collection pinned, whatever would read it: for a test to run
    /// on a pin a read [`Self::pin`] declines, and see it answered `None`.
    #[doc(hidden)]
    pub fn pin_every_collection(&self) -> Pinned {
        let names: Vec<&str> = self.order.iter().map(String::as_str).collect();
        self.pinned_of(&names, 0)
    }

    /// `names` pinned, `held` bytes of the budget taken for them.
    fn pinned_of(&self, names: &[&str], held: usize) -> Pinned {
        let mut db = Database::new();
        db.registry = self.registry.clone();
        db.clock = self.clock;
        db.mapped = self.mapped;
        // The statements as they stood, for a call read on the pin: the
        // table is never changed in place, a definition makes a new one.
        db.statements = Arc::clone(&self.statements);
        #[cfg(feature = "statements")]
        {
            db.call_max_rows = self.call_max_rows;
        }
        for name in &self.order {
            if let (true, Some(c)) = (names.contains(&name.as_str()), self.collections.get(name)) {
                db.collections.insert(name.clone(), c.pinned());
                db.order.push(name.clone());
            }
        }
        Pinned {
            db,
            seq: self.change_seq(),
            held,
            pins: Arc::clone(&self.pins),
        }
    }

    /// Whether `sel` reads [`Self::pin_at`] rows or more -- `None` where a
    /// pin cannot answer it, or where an index would. Asked of every read a
    /// server answers, so a statement `alone` that is short by its shape
    /// and its collection's size -- a page, a read by id -- is let go
    /// before its filter is walked, with nothing allocated; one in a batch
    /// is walked, since the batch may be pinned for another.
    fn pinnable(&self, sel: &Select, params: &[Value], depth: usize, alone: bool) -> Option<bool> {
        if sel.near.is_some()
            || sel.matcher.is_some()
            || sel.fuse.is_some()
            || sel.rerank.is_some()
            || !sel.marks.is_empty()
            || sel.lookup.is_some()
            || depth > MAX_SUBQUERY_DEPTH
        {
            return None;
        }
        let c = self.collections.get(&sel.collection)?;
        let hashed = |f: &str| c.hashes.contains_key(f);
        let ordered = |f: &str| c.sorted.iter().any(|(n, _)| n == f);
        // An index over several fields answers what names its first part:
        // an equality, an `in`, a range, an order -- the walk of one whose
        // first part an equality fixes is named by that equality.
        let composed = |f: &str| c.composites.iter().any(|(k, _)| k.keys[0].0 == f);
        // An ordered walk (`walk_order`), and a facet the hash index's
        // buckets count or the ordered index's ranges.
        if let [s] = sel.order.as_slice() {
            if ordered(&s.field) {
                return None;
            }
            // `order distance(<field>, <point>)`, a walk of the point index
            // (`walk_distance`).
            if let Some((f, _)) =
                (s.expr.as_ref()).and_then(|e| crate::geo::distance_call(e, params))
            {
                if c.geo.iter().any(|(n, _)| n == f) {
                    return None;
                }
            }
        }
        if sel.order.first().is_some_and(|s| composed(&s.field)) {
            return None;
        }
        if (sel.facets.iter())
            .any(|f| hashed(&f.field) || (f.ranges.is_some() && ordered(&f.field)))
        {
            return None;
        }
        // A page by the numbers it will read: `limit $1` is as short as
        // `limit 20` when handed 20. A count refused is refused under the
        // lock, where the read runs as any other.
        let offset = sel.offset.of("offset", params).ok()?;
        let limit = match sel.limit {
            Some(l) => Some(l.of("limit", params).ok()?),
            None => None,
        };
        let page = |l: usize| l.saturating_add(offset) >= self.pin_at;
        let mut rows = !sel.aggregate.is_empty()
            || !sel.group.is_empty()
            || !sel.facets.is_empty()
            || !sel.order.is_empty()
            || match &sel.filter {
                // Counted without one, the ids are listed and nothing read.
                None => !sel.count && limit.is_none_or(page),
                Some(_) => sel.count || limit.is_none_or(page),
            };
        let big = c.store.len() >= self.pin_at;
        if alone && !(rows && big) && !sel.has_subquery() {
            return Some(false);
        }
        let mut long = false;
        let filters =
            std::iter::once(&sel.filter).chain((sel.facets.iter()).filter_map(|f| f.rest.as_ref()));
        for f in filters.flatten() {
            // A comparison with `now()` is a range once the time is worked
            // out, as the read will work it out (`answer_filter`): judged
            // as written, `at >= now() - 3600000` was pinned, met the index
            // the read then took, and ran again under the lock.
            let folded;
            let f = match f.calls_now().then(|| self.now_value(params)).flatten() {
                Some(now) => {
                    let mut g = f.clone();
                    g.fold_now(&now, params);
                    folded = g;
                    &folded
                }
                None => f,
            };
            // A row by id, or a few: what the id index names, and short --
            // a server's read by id is asked no more than this.
            if let Some(("id", _)) = f.equality_key(params) {
                rows = false;
                continue;
            }
            if f.asks_expired() {
                return None;
            }
            let mut eqs = Vec::new();
            f.conjunct_equalities(params, &mut eqs);
            let mut ins = Vec::new();
            f.conjunct_in_sets(params, &mut ins);
            let named = eqs.iter().map(|e| e.0).chain(ins.iter().map(|i| i.0));
            for field in named {
                match field {
                    "id" => rows = false,
                    f if hashed(f) || composed(f) => return None,
                    _ => {}
                }
            }
            let mut ranges = Vec::new();
            f.conjunct_ranges(params, &mut ranges);
            if ranges.iter().any(|r| ordered(r.0) || composed(r.0)) {
                return None;
            }
            // A radius or a box the point index narrows.
            let mut shapes = Vec::new();
            crate::geo::conjunct_shapes(f, params, &mut shapes);
            if shapes.iter().any(|s| c.geo.iter().any(|(n, _)| n == s.0)) {
                return None;
            }
            // Each inner `get` is answered first, as an `in` list the hash
            // index on its left side would answer, and reads its own
            // collection.
            let mut inner = Vec::new();
            inner_gets(f, &mut inner);
            for (lhs, s) in inner {
                if lhs.is_some_and(hashed) {
                    return None;
                }
                long |= self.pinnable(s, params, depth + 1, false)?;
            }
        }
        Some(long || (rows && big))
    }
}

impl Collection {
    /// The collection as it stands, its documents alone: the schema, and
    /// the store as [`Store::pinned`] takes it. Every index it declares is
    /// there by name, refusing ([`PINNED_OUT`]), so a read that would use
    /// one fails rather than plans without it; the graphs are left out,
    /// which only `near` reads, and `pin` declines.
    fn pinned(&self) -> Collection {
        self.pinned_with(self.store.pinned())
    }

    /// [`Self::pinned`] holding the documents `ids` alone ([`Store::pinned_rows`]).
    fn pinned_rows(&self, ids: &[DocId]) -> Collection {
        self.pinned_with(self.store.pinned_rows(ids))
    }

    /// The collection as [`Self::pinned`] takes it, its documents `store`.
    fn pinned_with(&self, store: Store) -> Collection {
        fn refused<T>() -> Derived<T> {
            Derived::refused(Error::Query(PINNED_OUT.into()))
        }
        fn out<T>(names: impl Iterator<Item = String>) -> Vec<(String, Derived<T>)> {
            names.map(|n| (n, refused())).collect()
        }
        Collection {
            id: self.id,
            schema: self.schema.clone(),
            store,
            vectors: Fields::default(),
            hashes: Fields(out(self.hashes.keys().cloned())),
            texts: Fields(out(self.texts.keys().cloned())),
            sorted: out(self.sorted.iter().map(|(n, _)| n.clone())),
            sparse: out(self.sparse.iter().map(|(n, _)| n.clone())),
            geo: out(self.geo.iter().map(|(n, _)| n.clone())),
            composites: (self.composites.iter())
                .map(|(c, _)| (c.clone(), refused()))
                .collect(),
            bound: self.bound,
            numbers: self.numbers,
        }
    }
}

/// The collections `sel` reads, its inner `get`s' among them, into `names`.
fn reads<'s>(sel: &'s Select, names: &mut Vec<&'s str>) {
    if !names.contains(&sel.collection.as_str()) {
        names.push(&sel.collection);
    }
    let mut inner = Vec::new();
    let rests = sel.facets.iter().filter_map(|f| f.rest.as_ref());
    for f in std::iter::once(&sel.filter).chain(rests).flatten() {
        inner_gets(f, &mut inner);
    }
    for (_, s) in inner {
        reads(s, names);
    }
}

/// The inner `get`s of `e`, outermost, each with the field on its left
/// when it is one.
fn inner_gets<'e>(e: &'e Expr, out: &mut Vec<(Option<&'e str>, &'e Select)>) {
    if let Expr::InSelect(lhs, inner) = e {
        let field = match &**lhs {
            Expr::Field(f) => Some(f.as_str()),
            _ => None,
        };
        out.push((field, inner));
    }
    e.each_child(&mut |c| inner_gets(c, out));
}

// --------------------------------------------------------------- an image

/// An image of the database ([`Database::snapshot`]) taken as a pin:
/// under the read lock, and written out with no lock held
/// ([`Database::pin_image`]) -- the bytes the snapshot taken then is, to the
/// last one.
///
/// What a replica, an archiver, a backup and a moved tenant's node are
/// sent. Built whole, such an image was a second copy of every document in
/// the server's memory: a database larger than that memory killed its
/// primary at the first follow (250 000 rows, 259 MB, in a container of
/// 256 MiB: out of memory 0.7 s after the replica began). Here a
/// collection's documents are its store as [`Store::pinned`] takes it --
/// the mapped file and the segments shared, the id index copied, 12 bytes a
/// row, as every pinned read holds it -- read as the image is written out;
/// what else an image holds is copied as it is taken: the schemas, each
/// collection's index of its frames (a few bytes a row), the graphs, the
/// statements. A record's sum is made as it is written out: made as it was
/// taken, it read every document under the lock.
pub struct PinnedImage {
    /// The bytes copied, laid end to end: the pieces [`Piece::Copied`].
    copied: Vec<u8>,
    pieces: Vec<Piece>,
    len: u64,
    seq: u64,
    framing: Framing,
}

/// A stretch of a [`PinnedImage`], in its order.
enum Piece {
    /// Bytes copied: `copied` up to here, from where the copied piece
    /// before it ended.
    Copied(usize),
    /// A collection's live records, this many bytes, read from its store
    /// as the image is written out. Boxed: a store is a few hundred bytes,
    /// every other piece a word or two.
    Live(Box<Store>, usize),
    /// A record begins: its sum is of the bytes from here.
    Record,
    /// The record's sum.
    Sum,
}

impl Database {
    /// The image [`Self::snapshot`] would be, taken as a pin
    /// ([`PinnedImage`]): what it copies and the id indexes under the read
    /// lock, no document; [`PinnedImage::write_to`] writes it out once the
    /// lock is let go. `plain`, it is the image [`plain_image`] makes of
    /// the snapshot, for a follower that reads no sums. Never declined, nor
    /// held to [`PIN_BUDGET`]: what it would decline to is the image taken
    /// under the lock, every document copied.
    pub fn pin_image(&self, plain: bool) -> Result<PinnedImage> {
        let mut image = PinnedImage {
            copied: Vec::new(),
            pieces: Vec::new(),
            len: 0,
            seq: self.change_seq(),
            framing: match plain {
                true => Framing::Plain,
                false => Framing::Later,
            },
        };
        self.snapshot_into(&mut image)?;
        Ok(image)
    }
}

impl PinnedImage {
    /// The bytes [`Self::write_to`] writes.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The change the database stood at when the image was taken.
    pub fn change_seq(&self) -> u64 {
        self.seq
    }

    /// The image written into `w` as it is read: the bytes copied as they
    /// are, each collection's documents from its pinned store, a record's
    /// sum once its last byte has gone. `w`'s error comes back as it came;
    /// a store's records that do not read, or not the length taken, are
    /// `InvalidData`. What went into `w` before an error is no image.
    pub fn write_to(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        let mut out = Out {
            w,
            sum: None,
            wrote: 0,
            failed: None,
        };
        let mut from = 0;
        for piece in &self.pieces {
            let r = match piece {
                Piece::Copied(to) => {
                    let r = out.write(&self.copied[from..*to]);
                    from = *to;
                    r
                }
                Piece::Live(store, len) => {
                    let began = out.wrote;
                    store.write_live(&mut out).and_then(|_| {
                        match out.wrote - began == *len as u64 {
                            true => Ok(()),
                            false => Err(Error::Corrupt(format!(
                                "a collection's records wrote {} bytes of an image, not the {len} \
                                 taken",
                                out.wrote - began
                            ))),
                        }
                    })
                }
                Piece::Record => {
                    out.sum = Some(0);
                    Ok(())
                }
                Piece::Sum => {
                    let sum = out.sum.take().unwrap_or(0);
                    out.write(&sum.to_le_bytes())
                }
            };
            if let Err(e) = r {
                return Err(out.failed.take().unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
                }));
            }
        }
        Ok(())
    }

    /// The image whole, as [`Database::snapshot`] gives it: what a test
    /// compares, never what is sent.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.len as usize);
        // A `Vec` takes every write; a store that does not read leaves the
        // image short, as `snapshot` leaves it.
        let _ = self.write_to(&mut bytes);
        bytes
    }
}

impl ImageOut for PinnedImage {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.copied.extend_from_slice(bytes);
        match self.pieces.last_mut() {
            Some(Piece::Copied(to)) => *to = self.copied.len(),
            _ => self.pieces.push(Piece::Copied(self.copied.len())),
        }
        self.len += bytes.len() as u64;
        Ok(())
    }

    fn at(&self) -> u64 {
        self.len
    }

    /// The counter's length, the one patch an image takes, is among the
    /// bytes it copied first.
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        let (mut pos, mut from) = (0u64, 0usize);
        for piece in &self.pieces {
            match *piece {
                Piece::Copied(to) => {
                    let n = (to - from) as u64;
                    if at >= pos && at + bytes.len() as u64 <= pos + n {
                        let i = from + (at - pos) as usize;
                        self.copied[i..i + bytes.len()].copy_from_slice(bytes);
                        return Ok(());
                    }
                    pos += n;
                    from = to;
                }
                Piece::Live(_, len) => pos += len as u64,
                Piece::Record => {}
                Piece::Sum => pos += SUM as u64,
            }
        }
        Err(Error::Io(
            "an image patched past the bytes it copied".into(),
        ))
    }

    fn framing(&self) -> Framing {
        self.framing
    }

    fn later(&mut self, what: Later<'_>) -> Result<()> {
        match what {
            Later::Record => self.pieces.push(Piece::Record),
            Later::Sum => {
                self.pieces.push(Piece::Sum);
                self.len += SUM as u64;
            }
            Later::Live(store, len) => {
                self.pieces.push(Piece::Live(Box::new(store.pinned()), len));
                self.len += len as u64;
            }
        }
        Ok(())
    }
}

/// Where a [`PinnedImage`] is written out: into `w`, the sum of the record
/// being written carried over its bytes.
struct Out<'a> {
    w: &'a mut dyn std::io::Write,
    sum: Option<u32>,
    wrote: u64,
    /// `w`'s error, handed back as it came.
    failed: Option<std::io::Error>,
}

impl ImageOut for Out<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(sum) = &mut self.sum {
            *sum = crc32c(*sum, bytes);
        }
        match self.w.write_all(bytes) {
            Ok(()) => {
                self.wrote += bytes.len() as u64;
                Ok(())
            }
            Err(e) => {
                let said = Error::Io(e.to_string());
                self.failed = Some(e);
                Err(said)
            }
        }
    }

    fn at(&self) -> u64 {
        self.wrote
    }

    fn patch(&mut self, _: u64, _: &[u8]) -> Result<()> {
        Err(Error::Io("an image written out takes no patch".into()))
    }
}
