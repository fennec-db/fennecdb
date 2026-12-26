//! Sparse vectors, and the inverted index `near` searches them through.
//!
//! A `sparse<N>` value keeps only its non-zero entries, `(index, weight)`
//! ascending by index. That is the shape a learned sparse model gives a
//! text: SPLADE weighs every entry of a 30 522-word vocabulary and all but a
//! few dozen come out zero -- 65 a document on SciFact, 56 a query. Held as a
//! `vector<30522>` the same text would be 119 KB, nearly all of it zeros.
//!
//! The text form is pgvector's `sparsevec`, indices counted from 1 --
//! `{1:0.5,3:0.25}/30522` -- so a value a pgvector client writes, or one
//! `fennec import` copies out of PostgreSQL, reads as the same vector. Held
//! in memory and on disk the indices count from 0, as pgvector's do.
//!
//! The index is the text index's shape with weights where the term counts
//! were: dimension -> the documents with a weight there, ascending by id.
//! `near` scores by dot product, summing the query's lists a list at a
//! time, or walking them with MaxScore, the pruning `match` uses, where
//! they hold few documents in a wide span of ids ([`SparseIndex::search`]).
//! Either way what it returns is the exact top k, not an estimate of it;
//! `pruning_never_changes_the_answer` holds both to an exhaustive walk. A
//! document sharing no dimension with the query is on none of the lists
//! and is not ranked -- as `match` ranks only documents holding a word of
//! its query.

// Without the `sparse` feature the index's code is here but unused (`off.rs`);
// the values it indexes stay.
#![cfg_attr(not(feature = "sparse"), allow(dead_code, unused_imports))]
use crate::error::{Error, Result};
#[cfg(all(feature = "sparse", feature = "statements"))]
use crate::text::charge::{Meter, Read, Wide, HEADS, LOOKUP, WIDE};
#[cfg(feature = "sparse")]
use crate::text::charge::{Place, Tally};
use crate::text::ByScore;
use crate::value::DocId;
use std::collections::{BinaryHeap, HashMap};

/// The largest dimension a `sparse<N>` may declare, pgvector's.
pub const MAX_DIM: usize = 1_000_000_000;

/// Whether a panic may stop a write part way -- a document in some of its
/// lists and not yet counted -- and the write be put back whole
/// ([`crate::engine::Collection`]'s `put_back_torn`), taking the document
/// out of every list, holding it or not: the count of documents then
/// moves by what the lists held, up as the first list takes it in, down
/// where a removal finds it. Every other removal takes out what an insert
/// put in whole, so a build that aborts on a panic -- the browser
/// module's, which holds no put-back -- counts once a write, as it did:
/// 52 bytes of the module.
const TORN: bool = cfg!(panic = "unwind");

/// Reads pgvector's text form, `{1:0.5,3:0.25}/30522`: the dimension, and
/// the entries with their indices from 0, ascending. A zero weight is
/// dropped -- it would put a document on a list it adds nothing to -- and
/// an index given twice is refused rather than one of the two picked.
///
/// One pass over the bytes, space allowed around every part: written with
/// `split` and `trim` it was 1.5 KB of the browser module.
///
/// `at` is never past the text's length and 3: a step past a byte that
/// may be missing (`{`, `:`, `}`, `/`) is taken at most three times before
/// a token brings it back to the length.
#[deny(clippy::arithmetic_side_effects)]
pub fn parse(s: &str) -> Result<(u32, Vec<(u32, f32)>)> {
    let b = s.as_bytes();
    let mut at = 0;
    let space = |at: &mut usize| {
        while *at < b.len() && b[*at].is_ascii_whitespace() {
            // Past a byte the text holds: at most its length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *at += 1;
            }
        }
    };
    // A whole number, or a decimal one when `num` is set, and where it ends.
    let token = |at: &mut usize, num: bool| {
        // Past the end once a separator was missing: an empty token, which
        // no number reads.
        *at = (*at).min(b.len());
        space(at);
        let from = *at;
        while *at < b.len()
            && (b[*at].is_ascii_digit()
                || num && matches!(b[*at], b'.' | b'-' | b'+' | b'e' | b'E'))
        {
            // Past a byte the text holds.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *at += 1;
            }
        }
        // ASCII was scanned, so both ends are boundaries; `get` rather than
        // an index keeps a panic's formatting out of the browser module.
        let t = s.get(from..*at).unwrap_or("");
        space(at);
        t
    };
    let mut entries = Vec::new();
    let mut ok = {
        space(&mut at);
        b.get(at) == Some(&b'{')
    };
    // A weight past a float's range, refused in its own words.
    let mut past = None;
    // Past the `{`, or one past the length at most (above).
    #[allow(clippy::arithmetic_side_effects)]
    {
        at += 1;
    }
    space(&mut at);
    if ok && b.get(at) != Some(&b'}') {
        loop {
            let i = uint(token(&mut at, false));
            ok &= b.get(at) == Some(&b':');
            // At most the length, as the token left it, and one.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
            let v = crate::num::read_f64(token(&mut at, true));
            match (i, v) {
                // 1 at least, by the guard.
                #[allow(clippy::arithmetic_side_effects)]
                (Some(i), Ok(v)) if ok && i >= 1 && i <= u32::MAX as u64 => {
                    entries.push((i as u32 - 1, v as f32));
                }
                (_, Err(why)) => {
                    past = why.range();
                    ok = false;
                }
                _ => ok = false,
            }
            if !ok || b.get(at) != Some(&b',') {
                break;
            }
            // Past the `,` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
        }
    }
    ok &= b.get(at) == Some(&b'}');
    // The second and third steps past what may be missing (above).
    #[allow(clippy::arithmetic_side_effects)]
    {
        at += 1;
    }
    space(&mut at);
    ok &= b.get(at) == Some(&b'/');
    #[allow(clippy::arithmetic_side_effects)]
    {
        at += 1;
    }
    let dim = uint(token(&mut at, false)).filter(|d| ok && at == b.len() && *d >= 1);
    let bad = |why: &str| Error::Type(format!("sparse vector `{s}`: {why}"));
    if let Some(range) = past {
        return Err(bad(&format!("a weight {range}")));
    }
    let Some(dim) = dim else {
        return Err(bad("expected {index:value,...}/dimension, indices from 1"));
    };
    if dim > MAX_DIM as u64 {
        return Err(bad("the dimension is past 1000000000"));
    }
    normalise(dim as u32, entries).map_err(|e| bad(&e))
}

/// Puts entries in index order, refuses one out of range or given twice,
/// and drops the zeros: every way a sparse vector enters goes through here,
/// so the index only ever sees what it can rely on.
pub fn normalise(
    dim: u32,
    mut entries: Vec<(u32, f32)>,
) -> std::result::Result<(u32, Vec<(u32, f32)>), String> {
    // Most arrive in order -- a model writes them so, and so does
    // `format_into` -- and the check costs a pass where a sort would move
    // nothing.
    if entries.windows(2).any(|w| w[0].0 >= w[1].0) {
        entries = by_index(&entries);
        if entries.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("an index is given twice".into());
        }
    }
    if entries.last().is_some_and(|e| e.0 >= dim) {
        return Err("an index is outside the dimension".into());
    }
    // A weight past an `f32`'s range read as its infinity -- `{1:1e39}/3` --
    // named by its index as the text writes it, from 1, as a vector's
    // component is (`value::unheld`).
    if let Some(e) = entries.iter().find(|e| !e.1.is_finite()) {
        return Err(format!(
            "index {}: a sparse vector's weight is a number at most 3.4028235e38 either side of 0",
            e.0 as u64 + 1
        ));
    }
    entries.retain(|e| e.1 != 0.0);
    Ok((dim, entries))
}

/// `entries` in index order, through the sort every ranking in the engine
/// already goes through -- equal scores go by id, and the index is the id
/// here -- rather than a sort of their own: one for the pairs and one for
/// `search`'s cursors were 8.9 KB of the browser module.
fn by_index(entries: &[(u32, f32)]) -> Vec<(u32, f32)> {
    // The id is the index above the entry's own position, so each finds its
    // weight again in one step.
    let mut keyed: Vec<(DocId, f32)> = Vec::with_capacity(entries.len());
    for (at, e) in entries.iter().enumerate() {
        keyed.push(((e.0 as DocId) << 32 | at as DocId, 0.0));
    }
    keyed.sort_by(crate::text::best_first);
    let mut out = Vec::with_capacity(entries.len());
    for (key, _) in &keyed {
        out.push(((key >> 32) as u32, entries[(key & 0xffff_ffff) as usize].1));
    }
    out
}

/// A whole number of digits alone, surrounding space allowed.
#[deny(clippy::arithmetic_side_effects)]
fn uint(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() || s.len() > 19 {
        return None;
    }
    let mut n = 0u64;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        // 19 digits at most, refused past that: under 10^19, and `u64`
        // holds 1.8 * 10^19. `b` is a digit.
        #[allow(clippy::arithmetic_side_effects)]
        {
            n = n * 10 + (b - b'0') as u64;
        }
    }
    Some(n)
}

/// pgvector's text form of a sparse vector, indices from 1. Weights print
/// as the shortest decimal that reads back as the same `f32`, as pgvector
/// prints them. Each index is below `dim`, as every write and the decoder
/// hold it (`codec::decode_value`), so its `+ 1` fits.
pub fn format_into(out: &mut String, dim: u32, entries: &[(u32, f32)]) {
    out.push('{');
    for (k, (i, v)) in entries.iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        out.push_str(&(i + 1).to_string());
        out.push(':');
        crate::num::f32_into(out, *v);
    }
    out.push_str("}/");
    out.push_str(&dim.to_string());
}

/// The dot product of two sparse vectors over the dimensions they share,
/// `None` when they share none. Summed in `f64`, as the index sums.
///
/// `b`, a query's, is passed over in a loop of its own, whose end a
/// processor guesses: as one step of a loop that moved one or the other, the
/// compiler made the step a choice of values, each waiting for the entry
/// the last one read, 3.6 to 4 ns a dimension where it is 0.3 -- in some
/// builds, and not in others.
pub fn dot(a: &[(u32, f32)], b: &[(u32, f32)]) -> Option<f64> {
    let mut j = 0;
    let mut sum = 0.0f64;
    let mut shared = false;
    for &(i, w) in a {
        while j < b.len() && b[j].0 < i {
            j += 1;
        }
        let Some(&(d, q)) = b.get(j) else { break };
        if d == i {
            sum += w as f64 * q as f64;
            shared = true;
            j += 1;
        }
    }
    shared.then_some(sum)
}

/// One dimension's documents, ascending by id, their weights beside them.
///
/// Parallel arrays for the reason the text index's are: the merge reads
/// ids and touches a weight only on a hit.
#[derive(Default)]
struct List {
    docs: Vec<DocId>,
    weights: Vec<f32>,
    /// The largest and smallest weight the list has held, for the MaxScore
    /// ceiling. Only ever widened: a removal can leave the bound loose,
    /// never wrong, and a rebuild makes it exact again. Both start at 0,
    /// which the ceiling is clamped to anyway.
    max: f32,
    min: f32,
}

impl List {
    /// `doc`'s weight; whether it was new to the list.
    fn set(&mut self, doc: DocId, w: f32) -> bool {
        self.max = self.max.max(w);
        self.min = self.min.min(w);
        match self.docs.binary_search(&doc) {
            Ok(at) => {
                self.weights[at] = w;
                false
            }
            Err(at) => {
                self.docs.insert(at, doc);
                self.weights.insert(at, w);
                true
            }
        }
    }

    /// `doc` out; whether the list held it.
    fn drop_doc(&mut self, doc: DocId) -> bool {
        let Ok(at) = self.docs.binary_search(&doc) else {
            return false;
        };
        self.docs.remove(at);
        self.weights.remove(at);
        true
    }

    fn bytes(&self) -> usize {
        self.docs.capacity() * std::mem::size_of::<DocId>() + self.weights.capacity() * 4 + 8
    }
}

/// The inverted index over one `sparse<N>` field.
///
/// Derived data, like the text index, and for the same reason not written
/// to the file: it is built from the documents by the first statement that
/// reads it after an open.
#[derive(Default)]
#[cfg(feature = "sparse")]
pub struct SparseIndex {
    /// Dimension -> where its list is in `lists`: the map a `DocMap` keeps
    /// its sparse ids in, reused. A map of its own for this key was 3.1 KB
    /// of the browser module.
    at: HashMap<DocId, u32>,
    /// A dimension's list stays when its last document goes, its memory
    /// given back; the dimension is likely to come again.
    lists: Vec<List>,
    docs: usize,
    /// What the lists hold, kept as they change rather than summed over
    /// every dimension when `--max-memory` asks, before every write.
    heap: usize,
}

#[cfg(feature = "sparse")]
impl SparseIndex {
    pub fn new() -> SparseIndex {
        SparseIndex::default()
    }

    /// Documents indexed: those with at least one non-zero entry.
    pub fn len(&self) -> usize {
        self.docs
    }

    pub fn is_empty(&self) -> bool {
        self.docs == 0
    }

    /// Dimensions some document has a weight in.
    pub fn dimensions(&self) -> usize {
        self.lists.iter().filter(|l| !l.docs.is_empty()).count()
    }

    pub fn postings_count(&self) -> usize {
        self.lists.iter().map(|l| l.docs.len()).sum()
    }

    /// The lists and the map to them as they sit in memory. Not RSS -- the
    /// same caveat as `Database::memory_bytes`.
    pub fn memory_bytes(&self) -> usize {
        self.heap
            + self.lists.capacity() * std::mem::size_of::<List>()
            + self.at.capacity() * (std::mem::size_of::<DocId>() + 4 + 1)
    }

    fn list(&self, i: u32) -> Option<&List> {
        self.at.get(&(i as DocId)).map(|k| &self.lists[*k as usize])
    }

    /// Whether the memory holds a list for each of `n` dimensions more, asked of
    /// a Durable Object's before a document goes in: the lists of 130 000 met once
    /// doubled past the reserve, and stopped the module.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn try_reserve(&mut self, n: usize) -> bool {
        self.lists.try_reserve(n).is_ok() && self.at.try_reserve(n).is_ok()
    }

    /// Puts a document in, counted -- where a panic unwinds ([`TORN`]) --
    /// as the first of its lists takes it, so that one a panic left in
    /// some of them is counted, as a removal finding it in any uncounts it.
    pub fn insert(&mut self, doc: DocId, entries: &[(u32, f32)]) {
        if entries.is_empty() {
            return;
        }
        let mut counted = false;
        for &(i, w) in entries {
            let k = match self.at.get(&(i as DocId)) {
                Some(k) => *k as usize,
                None => {
                    self.at.insert(i as DocId, self.lists.len() as u32);
                    self.lists.push(List::default());
                    self.heap += List::default().bytes();
                    self.lists.len() - 1
                }
            };
            let list = &mut self.lists[k];
            let before = list.bytes();
            let new = list.set(doc, w);
            self.heap += list.bytes() - before;
            if TORN && new && !counted {
                self.docs += 1;
                counted = true;
            }
            #[cfg(test)]
            crate::engine::unwinding::panic_at("+sparse-dim");
        }
        if !TORN {
            self.docs += 1;
        }
    }

    /// Takes a document out. `entries` must be what was indexed -- every
    /// caller reads the stored document first, as the text index's do --
    /// or a write a panic stopped part way, being put back: uncounted only
    /// where a list held it, a removal of what is not there moves nothing
    /// ([`crate::engine::Collection`]'s `put_back_torn`), where the count
    /// fell by one for every removal, the document held or not. Only that
    /// put-back removes what is not there, so a build no panic unwinds in
    /// counts as it did ([`TORN`]).
    pub fn remove(&mut self, doc: DocId, entries: &[(u32, f32)]) {
        if entries.is_empty() {
            return;
        }
        let mut held = false;
        for (i, _) in entries {
            if let Some(k) = self.at.get(&(*i as DocId)) {
                let list = &mut self.lists[*k as usize];
                held |= list.drop_doc(doc);
                if list.docs.is_empty() {
                    self.heap -= list.bytes() - List::default().bytes();
                    *list = List::default();
                }
            }
            #[cfg(test)]
            crate::engine::unwinding::panic_at("-sparse-dim");
        }
        self.docs = self.docs.saturating_sub(usize::from(held || !TORN));
    }

    /// Each dimension's documents and weights, by dimension, and the count
    /// of documents: the same for two indexes holding the same rows. A
    /// list's bounds are left out: only ever widened, a removal leaves
    /// them loose ([`List::max`]).
    #[cfg(test)]
    pub(crate) fn dump(&self) -> String {
        let mut dims: Vec<_> = (self.at.iter())
            .map(|(d, &k)| (*d, &self.lists[k as usize]))
            .filter(|(_, l)| !l.docs.is_empty())
            .map(|(d, l)| format!("{d}: {:?} {:?}", l.docs, l.weights))
            .collect();
        dims.sort();
        format!("{} docs {dims:?}", self.docs)
    }

    /// Gives back the growth slack of every list, where the index is known
    /// complete: its build from the documents, and `create index`.
    pub fn shrink_to_fit(&mut self) {
        self.heap = 0;
        for list in self.lists.iter_mut() {
            list.docs.shrink_to_fit();
            list.weights.shrink_to_fit();
            self.heap += list.bytes();
        }
        self.lists.shrink_to_fit();
    }

    pub fn clear(&mut self) {
        *self = SparseIndex::default();
    }

    /// The `k` documents with the largest dot product with `query`, best
    /// first, ties to the lower id. `accept` is the filter, tested on the
    /// documents that can still be kept.
    ///
    /// Two ways, both exact: `pruning_never_changes_the_answer` holds each
    /// to an exhaustive walk. Where the query's lists are dense in the ids
    /// they span they are summed a list at a time ([`summed`]): a SPLADE
    /// query's dozens of lists reach most of a collection, and MaxScore,
    /// walking them a document at a time ([`walk`]), took 2.54 ms p50 on
    /// BEIR FiQA against 0.68 summed, and 0.60 ms against 0.11 on SciFact,
    /// the same rows. Where few postings spread over a wide span of ids, a
    /// window summed is mostly marks to read for nothing, and the walk
    /// reads less. Bounding the walk by blocks did not pay: a block of each
    /// list's postings at a time, 2.69 ms, since the stretch every list
    /// could skip together was short; ranges of ids bounded across the
    /// lists, as block-max pruning does, left 443 of FiQA's 451 ranges of
    /// 128 ids to read, and held 35 MB more.
    pub fn search(
        &self,
        query: &[(u32, f32)],
        k: usize,
        accept: &dyn Fn(DocId) -> bool,
    ) -> Vec<(DocId, f32)> {
        let mut lists = self.cursors(query);
        if k == 0 || lists.is_empty() {
            return Vec::new();
        }
        // The browser sums whatever the density: its collections span few
        // ids, and the walk was 1.6 KB of its module.
        match cfg!(target_arch = "wasm32") || dense(&lists) {
            true => summed(&mut lists, k, accept),
            false => {
                let Ok(hits) = walk(lists, k, accept, ());
                hits
            }
        }
    }

    /// [`Self::search`] under a budget with `room` rows left
    /// (`--call-max-rows`, `--request-max-rows`), charged the documents it
    /// reads off its dimensions' lists: every one they hold, before they
    /// are summed, and what the walk reads as it reads it, as a text
    /// ranking is ([`crate::text::charge`]) -- or, of a wide query, where
    /// they are more, the rows read in the time its looks at the lists'
    /// heads take, each list's asked once a document walked and once a
    /// window summed.
    ///
    /// Lists that hold more than the room are walked however dense they
    /// are, as the walk may leave most of them unread, and the answer is
    /// the same: a dimension a million vectors have beside one a thousand
    /// have is 1 001 000 documents to the summing and 10 083 to the walk,
    /// which a call may read.
    ///
    /// The summing is [`Self::search`]'s, which finds its lists again: with
    /// the budget's code in one function with it, the loops no budget holds
    /// were laid out anew, 1% to 5% more cycles for a walk of five
    /// dimensions or more.
    #[cfg(feature = "statements")]
    pub fn search_held(
        &self,
        query: &[(u32, f32)],
        k: usize,
        accept: &dyn Fn(DocId) -> bool,
        charge: &dyn Fn(usize) -> Result<()>,
        room: usize,
    ) -> Result<Vec<(DocId, f32)>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        // Each dimension's list looked for, 10 ns.
        let found = query.len().saturating_sub(WIDE) * LOOKUP / HEADS;
        charge(found)?;
        let room = room.saturating_sub(found);
        let lists = self.cursors(query);
        let every: usize = lists.iter().map(|c| c.list.docs.len()).sum();
        // Twice a window: for the next one's first document, and in turn.
        // Few windows are empty where the lists are dense, so their span's
        // count is near the ones summed.
        let looks = (span(&lists) / WINDOW + 1).saturating_mul(2 * lists.len());
        let sums = every.max(looks / HEADS);
        // Its page is charged after it, as any `near`'s is.
        if !dense(&lists) || sums.saturating_add(k) > room {
            return match lists.len() < WIDE {
                true => held(lists, k, accept, charge),
                false => wide(lists, k, accept, charge),
            };
        }
        charge(sums)?;
        Ok(self.search(query, k, accept))
    }

    /// A cursor at the head of each list the query has a dimension in. In
    /// line in both that ask, at no bytes more, so that [`Self::search`] is
    /// the machine code it was before a budget had a walk.
    #[inline(always)]
    fn cursors(&self, query: &[(u32, f32)]) -> Vec<Cursor<'_>> {
        let mut found: Vec<Cursor> = Vec::with_capacity(query.len());
        for &(i, q) in query {
            if let Some(list) = self.list(i) {
                let (q64, max, min) = (q as f64, list.max as f64, list.min as f64);
                let ceiling = (q64 * max).max(q64 * min).max(0.0) * (1.0 + 1e-9);
                found.push(Cursor {
                    at: 0,
                    list,
                    weight: q64,
                    ceiling,
                });
            }
        }
        found
    }
}

/// Whether `lists` hold postings densely enough in the ids they span to be
/// summed: a window of [`WINDOW`] ids costs the summing its 1 024 words of
/// marks whether anything landed there or not, which is the walk's cost of
/// some 256 postings.
fn dense(lists: &[Cursor]) -> bool {
    let postings: usize = lists.iter().map(|c| c.list.docs.len()).sum();
    span(lists) / 256 < postings
}

/// How many ids `lists` span, their first document to their last.
fn span(lists: &[Cursor]) -> usize {
    let (mut first, mut last) = (DocId::MAX, 0);
    for c in lists {
        if let (Some(a), Some(z)) = (c.list.docs.first(), c.list.docs.last()) {
            (first, last) = (first.min(*a), last.max(*z));
        }
    }
    last.saturating_sub(first) as usize + 1
}

/// Keeps `doc` among the best `k` in `heap`, and says what a document now
/// has to score to get in: the worst kept, once `k` are.
fn keep(heap: &mut BinaryHeap<ByScore>, k: usize, score: f32, doc: DocId) -> f32 {
    heap.push(ByScore(score, doc));
    if heap.len() > k {
        heap.pop();
    }
    match heap.len() == k {
        true => heap.peek().map_or(f32::NEG_INFINITY, |s| s.0),
        false => f32::NEG_INFINITY,
    }
}

/// What `heap` kept, best first.
fn best(heap: BinaryHeap<ByScore>) -> Vec<(DocId, f32)> {
    let mut out: Vec<(DocId, f32)> = heap.into_iter().map(|s| (s.1, s.0)).collect();
    out.sort_by(crate::text::best_first);
    out
}

/// MaxScore as the text index walks it: each query dimension's ceiling is
/// the most it can add to any document, and once the kept `k` are all
/// better than what the dimensions with the smallest ceilings could add up
/// to together, those stop proposing documents and are only read for the
/// documents the rest propose. A dimension whose weights have a sign
/// against the query's adds at most nothing, so its ceiling is 0.
///
/// The bounds are compared once rounded to `f32`, the precision scores are
/// kept in: a document skipped for falling short of the worst kept score
/// cannot tie it, so the tie-break on the id never depends on what was
/// pruned. They carry a relative slack of 1e-9 against the rounding of
/// summing them in `f64`, far past what a sum of fewer than a million terms
/// can drift.
///
/// Made twice, as the text index's is: over a `tally` that counts nothing,
/// and over a budget's ([`crate::text::charge::Read`]). Its lists are asked
/// in one loop in both ([`Tally::APART`] is the text index's): apart, a
/// budget's walk took 1.5% to 3.5% more cycles here.
#[cfg(feature = "sparse")]
fn walk<T: Tally>(
    found: Vec<Cursor>,
    k: usize,
    accept: &dyn Fn(DocId) -> bool,
    mut tally: T,
) -> std::result::Result<Vec<(DocId, f32)>, T::Refusal> {
    // Smallest ceiling first, through the engine's one sort of scored
    // ids: the negated ceiling is the score, the cursor's place the id.
    // The order is the pruning's efficiency, never its answer -- `reach`
    // sums the ceilings in whatever order they stand -- so their
    // rounding to `f32` here costs nothing.
    let mut keyed: Vec<(DocId, f32)> = Vec::with_capacity(found.len());
    for (at, c) in found.iter().enumerate() {
        keyed.push((at as DocId, -(c.ceiling as f32)));
    }
    keyed.sort_by(crate::text::best_first);
    let mut cursors: Vec<Cursor> = Vec::with_capacity(found.len());
    for (at, _) in &keyed {
        cursors.push(found[*at as usize]);
    }
    let mut reach: Vec<f64> = Vec::with_capacity(cursors.len() + 1);
    reach.push(0.0);
    for c in &cursors {
        reach.push(reach[reach.len() - 1] + c.ceiling);
    }

    let mut heap: BinaryHeap<ByScore> = BinaryHeap::with_capacity(k + 1);
    let mut worst_kept = f32::NEG_INFINITY;
    let mut pivot = 0usize;
    loop {
        while pivot < cursors.len() && (reach[pivot + 1] as f32) < worst_kept {
            tally.passed(&cursors, pivot);
            pivot += 1;
        }
        if pivot == cursors.len() {
            break;
        }
        let mut doc = DocId::MAX;
        for c in &cursors[pivot..] {
            if let Some(d) = c.list.docs.get(c.at) {
                if *d < doc {
                    doc = *d;
                }
            }
        }
        if doc >= tally.until() {
            if doc == DocId::MAX {
                break;
            }
            tally.turn(&cursors, pivot)?;
            continue;
        }
        tally.seen(cursors.len() - pivot);
        let mut score = 0.0f64;
        for c in cursors[pivot..].iter_mut() {
            if c.list.docs.get(c.at) == Some(&doc) {
                score += c.weight * c.list.weights[c.at] as f64;
                c.at += 1;
            }
        }
        let mut gave_up = false;
        for j in (0..pivot).rev() {
            if ((score + reach[j + 1]) as f32) < worst_kept {
                gave_up = true;
                break;
            }
            tally.looked();
            let c = &mut cursors[j];
            c.at += c.list.docs[c.at..].partition_point(|d| *d < doc);
            if c.list.docs.get(c.at) == Some(&doc) {
                score += c.weight * c.list.weights[c.at] as f64;
            }
        }
        if !gave_up && accept(doc) {
            worst_kept = keep(&mut heap, k, score as f32, doc);
        }
    }
    tally.turn(&cursors, pivot)?;
    Ok(best(heap))
}

/// The walk a budget holds, of fewer than [`WIDE`] lists: one copy, called,
/// that the other's makes no room for.
#[cfg(all(feature = "sparse", feature = "statements"))]
#[inline(never)]
fn held(
    found: Vec<Cursor>,
    k: usize,
    accept: &dyn Fn(DocId) -> bool,
    charge: &dyn Fn(usize) -> Result<()>,
) -> Result<Vec<(DocId, f32)>> {
    let mut meter = Meter::new(Some(charge));
    for c in &found {
        meter.list(c.list.docs.len(), None)?;
    }
    walk(found, k, accept, Read::new(meter))
}

/// [`held`] over [`WIDE`] lists or more ([`Wide`]).
#[cfg(all(feature = "sparse", feature = "statements"))]
#[inline(never)]
fn wide(
    found: Vec<Cursor>,
    k: usize,
    accept: &dyn Fn(DocId) -> bool,
    charge: &dyn Fn(usize) -> Result<()>,
) -> Result<Vec<(DocId, f32)>> {
    let mut meter = Meter::new(Some(charge));
    for c in &found {
        meter.list(c.list.docs.len(), None)?;
    }
    walk(found, k, accept, Wide::new(meter))
}

/// The dimensions of a query [`dot`] passes in the time a row is read: 6 ns
/// each where the vector has as many, a branch guessed wrong at each turn
/// between the two, down to 0.3 where it has few. What an exact `near` of
/// many is charged for each row.
#[cfg(feature = "statements")]
pub(crate) const DIMS_A_ROW: usize = 32;

/// Ids summed at a time by [`summed`]: their sums are 512 KB, the most a
/// query holds whatever the collection's size, and a collection that spans
/// fewer ids sums them in a window its own size. The tests take 256, so
/// that their queries cross many.
const WINDOW: usize = if cfg!(test) { 1 << 8 } else { 1 << 16 };

/// The `k` best of what `lists` score, summed a list at a time into a slot
/// a document, a window of ids at a time: no document is chosen among the
/// lists' heads, and one is weighed against the worst kept once, when its
/// window is done. The sums are `f64` as the walk's are, so the two agree
/// once rounded to `f32` however their additions were ordered.
fn summed(lists: &mut [Cursor], k: usize, accept: &dyn Fn(DocId) -> bool) -> Vec<(DocId, f32)> {
    let window = WINDOW.min(span(lists).next_power_of_two()).max(64);
    // Resized, and the marks in words of `usize`, rather than `vec!` of
    // `f64` and of `u64`: each type's copy of it was 0.3 KB of the
    // browser module, and `usize`'s was there already.
    let mut sums: Vec<f64> = Vec::new();
    sums.resize(window, 0.0);
    let word = usize::BITS as usize;
    let mut held = vec![0usize; window / word];
    let mut heap: BinaryHeap<ByScore> = BinaryHeap::with_capacity(k + 1);
    let mut worst_kept = f32::NEG_INFINITY;
    loop {
        let next = lists
            .iter()
            .filter_map(|c| c.list.docs.get(c.at))
            .min()
            .copied();
        let Some(next) = next else {
            break;
        };
        let lo = next & !(window as DocId - 1);
        // Its last id, not the one past it: a file's or a primary's record
        // may hold ids whose window ends at 2^64, which wrapped to 0, and no
        // list ever moved.
        let last = lo + (window as DocId - 1);
        for c in lists.iter_mut() {
            let (docs, weights) = (&c.list.docs, &c.list.weights);
            while let Some(&d) = docs.get(c.at).filter(|d| **d <= last) {
                let i = (d - lo) as usize;
                sums[i] += c.weight * weights[c.at] as f64;
                held[i / word] |= 1 << (i % word);
                c.at += 1;
            }
        }
        for (w, bits) in held.iter_mut().enumerate() {
            while *bits != 0 {
                let i = w * word + bits.trailing_zeros() as usize;
                *bits &= *bits - 1;
                let (doc, score) = (lo + i as DocId, sums[i] as f32);
                sums[i] = 0.0;
                // Asked this way round, a NaN is kept, as the walk keeps it.
                if score < worst_kept || !accept(doc) {
                    continue;
                }
                worst_kept = keep(&mut heap, k, score, doc);
            }
        }
    }
    best(heap)
}

/// One query dimension's walk through its list.
#[derive(Clone, Copy)]
struct Cursor<'a> {
    at: usize,
    list: &'a List,
    /// The query's weight in this dimension.
    weight: f64,
    /// The most this dimension can add to any one document.
    ceiling: f64,
}

#[cfg(feature = "sparse")]
impl Place for Cursor<'_> {
    #[inline(always)]
    fn at(&self) -> usize {
        self.at
    }
    #[inline(always)]
    fn docs(&self) -> &[DocId] {
        &self.list.docs
    }
}

#[cfg(not(feature = "sparse"))]
pub use crate::off::SparseIndex;

#[cfg(all(test, feature = "sparse"))]
mod tests {
    use super::*;
    #[cfg(feature = "statements")]
    use crate::text::charge;

    fn v(s: &str) -> Vec<(u32, f32)> {
        parse(s).unwrap().1
    }

    #[test]
    fn reads_and_writes_pgvectors_text_form() {
        let (dim, e) = parse("{1:0.5,3:0.25}/5").unwrap();
        assert_eq!((dim, e.clone()), (5, vec![(0, 0.5), (2, 0.25)]));
        let mut s = String::new();
        format_into(&mut s, dim, &e);
        assert_eq!(s, "{1:0.5,3:0.25}/5");
        // Space where pgvector allows it, an empty vector, and order and
        // zeros settled on the way in.
        assert_eq!(parse(" { 3 : 0.25 , 1 : 0.5, 2: 0 } / 5 ").unwrap().1, e);
        assert_eq!(parse("{}/7").unwrap(), (7, vec![]));
        assert_eq!(parse(" { } / 7 ").unwrap(), (7, vec![]));
        assert_eq!(
            parse("{1:1e-3,2:+2}/2").unwrap().1,
            vec![(0, 0.001), (1, 2.0)]
        );
        let mut s = String::new();
        format_into(&mut s, 3, &[(0, 0.1), (2, -2.5e-7)]);
        assert_eq!(s, "{1:0.1,3:-0.00000025}/3");
        assert_eq!(parse(&s).unwrap().1, vec![(0, 0.1), (2, -2.5e-7)]);
    }

    #[test]
    fn refuses_what_is_not_a_sparse_vector() {
        for bad in [
            "{1:0.5}",
            "[1,2,3]",
            "{1:0.5}/0",
            "{1:0.5}/1000000001",
            "{0:0.5}/3",
            "{4:0.5}/3",
            "{1:0.5,1:0.25}/3",
            "{1:x}/3",
            "{1:NaN}/3",
            "{1:1e39}/3",
            "{-1:0.5}/3",
            "{1.5:0.5}/3",
            "{1:0.5,}/3",
            "{1:0.5}/3x",
            "",
            "{",
            "{}",
            "{}/",
            "{1:}/3",
            "{:1}/3",
            "{1:1}/3 x",
            "{1 1}/3",
            "1:1/3",
        ] {
            assert!(parse(bad).is_err(), "{bad} was read");
        }
    }

    /// A weight past a float's range is refused naming the range, as every
    /// reader of a number refuses one, where `1e-400` read as a 0 dropped.
    #[test]
    fn a_weight_past_a_float_s_range_is_refused_naming_it() {
        for (text, says) in [
            ("{1:0.5,2:1e400}/3", "at most 1.7976931348623157e308"),
            ("{1:-1e-400}/3", "0 or at least 5e-324"),
        ] {
            let e = parse(text).expect_err(text).to_string();
            let said = format!("sparse vector `{text}`: a weight is past a float's range");
            assert!(e.contains(&said) && e.contains(says), "{e}");
        }
    }

    #[test]
    fn ranks_by_dot_product_over_shared_dimensions() {
        let mut ix = SparseIndex::new();
        ix.insert(1, &v("{1:1,2:1}/4"));
        ix.insert(2, &v("{2:3}/4"));
        ix.insert(3, &v("{4:9}/4"));
        ix.insert(4, &v("{1:2}/4"));
        let q = v("{1:1,2:1}/4");
        let hits = ix.search(&q, 10, &|_| true);
        // 2 scores 3, 1 and 4 tie at 2 and go by id; 3 shares nothing.
        assert_eq!(hits, vec![(2, 3.0), (1, 2.0), (4, 2.0)]);
        assert_eq!(ix.search(&q, 2, &|_| true), vec![(2, 3.0), (1, 2.0)]);
        assert_eq!(ix.search(&q, 10, &|d| d != 2), vec![(1, 2.0), (4, 2.0)]);
        assert!(ix.search(&v("{3:1}/4"), 10, &|_| true).is_empty());
        assert!(ix.search(&q, 0, &|_| true).is_empty());
    }

    #[test]
    fn a_weight_against_the_query_lowers_the_score() {
        let mut ix = SparseIndex::new();
        ix.insert(1, &v("{1:1,2:-4}/2"));
        ix.insert(2, &v("{1:1}/2"));
        ix.insert(3, &v("{2:-1}/2"));
        let hits = ix.search(&v("{1:1,2:1}/2"), 10, &|_| true);
        assert_eq!(hits, vec![(2, 1.0), (3, -1.0), (1, -3.0)]);
    }

    #[test]
    fn removal_and_update_leave_what_a_fresh_build_would() {
        let mut ix = SparseIndex::new();
        ix.insert(1, &v("{1:1,2:1}/3"));
        ix.insert(2, &v("{2:2,3:1}/3"));
        let before = ix.memory_bytes();
        ix.remove(2, &v("{2:2,3:1}/3"));
        ix.insert(2, &v("{1:5}/3"));
        assert_eq!(ix.len(), 2);
        assert_eq!(ix.dimensions(), 2);
        assert_eq!(
            ix.search(&v("{1:1,2:1,3:1}/3"), 10, &|_| true),
            vec![(2, 5.0), (1, 2.0)]
        );
        ix.remove(1, &v("{1:1,2:1}/3"));
        ix.remove(2, &v("{1:5}/3"));
        assert!(ix.is_empty());
        assert_eq!(ix.dimensions(), 0);
        assert!(ix.memory_bytes() < before);
    }

    /// The exhaustive answer: every document scored against the query, the
    /// best `k` kept, ties to the lower id.
    fn exhaustive(
        docs: &[(DocId, Vec<(u32, f32)>)],
        q: &[(u32, f32)],
        k: usize,
        accept: &dyn Fn(DocId) -> bool,
    ) -> Vec<(DocId, f32)> {
        let mut all: Vec<(DocId, f32)> = docs
            .iter()
            .filter(|(id, _)| accept(*id))
            .filter_map(|(id, e)| dot(e, q).map(|s| (*id, s as f32)))
            .collect();
        all.sort_by(crate::text::best_first);
        all.truncate(k);
        all
    }

    #[test]
    fn pruning_never_changes_the_answer() {
        let mut seed = 0x5eed_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..400 {
            // Every third round a few long lists, as a SPLADE query meets.
            let (dims, n) = match round % 3 {
                0 => (2 + (next() % 10) as u32, 300 + (next() % 1500) as usize),
                _ => (8 + (next() % 200) as u32, 20 + (next() % 300) as usize),
            };
            let signed = round % 4 == 0;
            let entries = |len: u64, next: &mut dyn FnMut() -> u64| {
                let mut e: Vec<(u32, f32)> = Vec::new();
                for _ in 0..1 + next() % len {
                    let i = (next() % dims as u64) as u32;
                    // Skewed, as a model's weights are, and coarse so ties
                    // happen.
                    let mut w = ((next() % 64) as f32 / 8.0).powi(2) / 8.0 + 0.125;
                    if signed && next().is_multiple_of(3) {
                        w = -w;
                    }
                    e.push((i, w));
                }
                e.sort_by_key(|x| x.0);
                e.dedup_by_key(|x| x.0);
                e
            };
            let mut ix = SparseIndex::new();
            let mut docs = Vec::new();
            // Every third round the ids far apart, over several of the
            // windows the summing takes at a time.
            let stride = match round % 3 {
                1 => 1 + next() % 400,
                _ => 1,
            };
            for id in (1..=n as DocId).map(|i| i * stride) {
                let e = entries(24, &mut next);
                ix.insert(id, &e);
                docs.push((id, e));
            }
            // Some go again, the way updates and deletions leave an index.
            for _ in 0..n / 5 {
                let at = (next() % docs.len() as u64) as usize;
                let (id, old) = docs.remove(at);
                ix.remove(id, &old);
                if next() % 2 == 0 {
                    let e = entries(24, &mut next);
                    ix.insert(id, &e);
                    docs.push((id, e));
                }
            }
            docs.sort_by_key(|d| d.0);
            // The count `memory_bytes` reads is the sum it replaced.
            let walked = |ix: &SparseIndex| ix.lists.iter().map(List::bytes).sum::<usize>();
            assert_eq!(ix.heap, walked(&ix), "round {round}");
            if round % 50 == 0 {
                ix.shrink_to_fit();
                assert_eq!(ix.heap, walked(&ix), "round {round}, shrunk");
            }
            for _ in 0..8 {
                let q = entries(12, &mut next);
                let k = [1, 3, 10, 50][(next() % 4) as usize];
                let odd = next() % 2 == 0;
                let accept = |id: DocId| !odd || id % 2 == 1;
                let want = exhaustive(&docs, &q, k, &accept);
                assert_eq!(
                    ix.search(&q, k, &accept),
                    want,
                    "round {round}, k {k}, {q:?}"
                );
                // Each way on its own, whichever the lists' density picks.
                let Ok(walked) = walk(ix.cursors(&q), k, &accept, ());
                assert_eq!(walked, want, "round {round}, walked");
                let summed_ = summed(&mut ix.cursors(&q), k, &accept);
                assert_eq!(summed_, want, "round {round}, summed");
            }
        }
    }

    /// `q` under a budget of `rows`: what it was charged, and its answer
    /// where it was not refused.
    #[cfg(feature = "statements")]
    fn held_to(
        ix: &SparseIndex,
        q: &[(u32, f32)],
        k: usize,
        accept: &dyn Fn(DocId) -> bool,
        rows: usize,
    ) -> (usize, Option<Vec<(DocId, f32)>>) {
        let read = std::cell::Cell::new(0);
        let charge = |n: usize| {
            read.set(read.get() + n);
            match read.get() > rows {
                true => Err(Error::Query("past the rows".into())),
                false => Ok(()),
            }
        };
        let hits = ix.search_held(q, k, accept, &charge, rows);
        (read.get(), hits.ok())
    }

    /// Held to a budget, a `near` is the one it is without, to the bit: the
    /// walk charged what it reads -- never more than its lists hold, and
    /// far less where a rarer dimension carries it -- the summing every one
    /// they hold, or, where the budget has not as many, the walk's; and
    /// refused at one row less than the walk reads.
    #[test]
    #[cfg(feature = "statements")]
    fn a_budget_changes_no_answer_and_refuses_what_is_past_it() {
        let mut seed = 0xb0d6e7_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // Ids counted from 1 are summed; far enough apart, walked.
        for stride in [1, 3000] {
            let (mut asked, mut fewer) = (0, 0);
            let mut ix = SparseIndex::new();
            for id in 1..=6_000 {
                // Three dimensions most vectors have, of two hundred.
                let mut e: Vec<(u32, f32)> = (0..2 + next() % 6)
                    .map(|_| {
                        let among = [3, 200][(next() % 10 < 4) as usize];
                        ((next() % among) as u32, (next() % 64 + 1) as f32 / 16.0)
                    })
                    .collect();
                e.sort_by_key(|x| x.0);
                e.dedup_by_key(|x| x.0);
                ix.insert(id * stride, &e);
            }
            for i in 0..200 {
                let mut q: Vec<(u32, f32)> = (0..1 + next() % 5)
                    .map(|_| match next() % 10 < 4 {
                        true => ((next() % 3) as u32, 0.25),
                        false => ((next() % 200) as u32, 2.0),
                    })
                    .collect();
                q.sort_by_key(|x| x.0);
                q.dedup_by_key(|x| x.0);
                let k = [1, 10, 50][i % 3];
                let accept = |d: DocId| i % 5 != 0 || d.is_multiple_of(2);
                let held = |rows: usize| held_to(&ix, &q, k, &accept, rows);
                let bits =
                    |h: &[(DocId, f32)]| h.iter().map(|h| (h.0, h.1.to_bits())).collect::<Vec<_>>();
                let free = bits(&ix.search(&q, k, &accept));
                let lists = ix.cursors(&q);
                let every: usize = lists.iter().map(|c| c.list.docs.len()).sum();
                if every == 0 {
                    assert_eq!(held(0), (0, Some(Vec::new())), "{stride}, {q:?}");
                    continue;
                }
                let (read, hits) = held(usize::MAX);
                assert_eq!(bits(&hits.unwrap()), free, "{stride}, {q:?}");
                match dense(&lists) {
                    true => assert_eq!(read, every, "{stride}, {q:?}"),
                    false => assert!(read <= every, "{stride}, {q:?}: {read} of {every}"),
                }
                // The least it is answered under, summed no longer.
                let least = match held(every - 1) {
                    (read, Some(_)) => read,
                    (_, None) => every,
                };
                assert!(least <= read, "{stride}, {q:?}: {least}, then {read}");
                let (again, hits) = held(least);
                assert_eq!(again, least, "{stride}, {q:?}");
                assert_eq!(bits(&hits.unwrap()), free, "{stride}, {q:?}");
                assert_eq!(held(least - 1), (least, None), "{stride}, {q:?}");
                asked += 1;
                fewer += (least * 2 < every) as usize;
            }
            assert!(
                asked > 150 && fewer > 40,
                "{stride}: {asked} asked, {fewer} halved"
            );
        }
    }

    /// Past its budget a walk stops within a turn, wherever the bound falls,
    /// rather than read its lists to their end and be refused there, and one
    /// of many lists by the heads it looks at.
    #[test]
    #[cfg(feature = "statements")]
    fn a_walk_past_its_budget_stops_within_a_turn() {
        for stride in [1, 3000] {
            let mut ix = SparseIndex::new();
            for id in 1..=20_000 {
                ix.insert(id * stride, &[(0, 1.0), (1 + (id % 65) as u32, 1.0)]);
            }
            let looked = std::cell::Cell::new(0);
            let accept = |_: DocId| {
                looked.set(looked.get() + 1);
                true
            };
            // Every document ties, so none is left unread.
            for rows in [0, 1, 1_023, 1_024, 5_000, 19_999] {
                looked.set(0);
                let (_, hits) = held_to(&ix, &[(0, 1.0)], 10, &accept, rows);
                assert!(hits.is_none(), "{stride}, {rows}");
                let past = looked.get() - rows;
                assert!(past <= charge::TURN, "{stride}, {rows}: {past} past");
            }
            looked.set(0);
            let (read, hits) = held_to(&ix, &[(0, 1.0)], 10, &accept, 20_000);
            assert_eq!(
                (read, looked.get(), hits.unwrap().len()),
                (20_000, 20_000, 10)
            );
            for lists in [WIDE - 1, WIDE, 65] {
                looked.set(0);
                let q: Vec<(u32, f32)> = (1..=lists as u32).map(|i| (i, 1.0)).collect();
                assert!(held_to(&ix, &q, 10, &accept, 5_000).1.is_none());
                let rows = looked.get().max(looked.get() * lists / HEADS);
                assert!(
                    rows <= 5_000 + 2 * charge::TURN,
                    "{stride}, {lists}: {rows}"
                );
            }
        }
    }

    /// The last window of ids there is, summed as any other: rows a crafted
    /// file puts there, and a query's walk ends.
    #[test]
    fn the_last_window_of_ids_is_summed() {
        let mut ix = SparseIndex::new();
        let ids = || (1..=600u64).map(|i| DocId::MAX - i);
        for d in ids() {
            ix.insert(d, &[(0, 1.0), (1, (d % 7) as f32)]);
        }
        let found = ix.search(&[(0, 1.0), (1, 1.0)], 5, &|_| true);
        assert_eq!(found.len(), 5);
        assert!(
            found.iter().all(|&(d, s)| d % 7 == 6 && s == 7.0),
            "{found:?}"
        );
    }

    /// A `near` of many dimensions is the one it is without a budget, and
    /// charged what it takes: walked, the heads it looks at where they are
    /// more than the documents it reads; summed, a look at every list a
    /// window; and past the first [`WIDE`] dimensions, looking each up.
    #[test]
    #[cfg(feature = "statements")]
    fn a_wide_near_is_charged_what_it_takes() {
        // Every vector has one dimension of 800, ten vectors each.
        let make = |stride: DocId| {
            let mut ix = SparseIndex::new();
            for id in 0..8_000 {
                ix.insert(1 + id * stride, &[((id % 800) as u32, 1.0)]);
            }
            ix
        };
        let ask = |lists: u32| (0..lists).map(|i| (i, 1.0)).collect::<Vec<_>>();
        // Of 800 dimensions, those past the first 32 at 8 a row.
        let asked = |lists: usize| lists.saturating_sub(WIDE) * LOOKUP / HEADS;
        let far = make(3_000);
        for lists in [31, 32, 64, 800] {
            let q = ask(lists as u32);
            let (read, hits) = held_to(&far, &q, 10, &|_| true, usize::MAX);
            assert_eq!(hits.unwrap(), far.search(&q, 10, &|_| true), "{lists}");
            let heads = 10 * lists * lists / HEADS;
            let read = read - asked(lists);
            match lists <= WIDE {
                true => assert_eq!(read, 10 * lists),
                false => assert!(
                    read <= heads && read + 1 + heads / 1_000 >= heads,
                    "{lists}: {read} of {heads}"
                ),
            }
        }
        // Some 200 ids apart, 8 000 postings are just dense, and the tests'
        // windows hold one or two: the looks are more than the postings.
        let sums = make(200);
        let q = ask(800);
        assert!(dense(&sums.cursors(&q)));
        let (read, hits) = held_to(&sums, &q, 10, &|_| true, usize::MAX);
        assert_eq!(hits.unwrap(), sums.search(&q, 10, &|_| true));
        let windows = 8_000 * 200 / WINDOW;
        let looks = 2 * windows * 800 / HEADS;
        assert!(
            read.abs_diff(looks + asked(800)) <= 100,
            "{read} of {looks}"
        );
        // Dimensions no vector has are looked up and no more.
        let none: Vec<(u32, f32)> = (0..4_032).map(|i| (1_000 + i, 1.0)).collect();
        let (read, hits) = held_to(&far, &none, 10, &|_| true, usize::MAX);
        assert_eq!((read, hits), (500, Some(Vec::new())));
        assert!(held_to(&far, &none, 10, &|_| true, 499).1.is_none());
    }

    /// A list the walk leaves behind is looked up in at every document after:
    /// four heads each, charged where the lists are too short for the
    /// lookups to be told as documents read.
    #[test]
    #[cfg(feature = "statements")]
    fn a_wide_near_is_charged_the_lists_it_looks_up_in() {
        let (docs, light) = (6_400u64, 64u32);
        let mut ix = SparseIndex::new();
        for id in 0..docs {
            // Dimension 0 in every vector, each other in one of the last.
            let last = (docs - id) as u32;
            let mut e = vec![(0, 1.0)];
            e.extend((last <= light).then_some((last, 1.0)));
            ix.insert(1 + id * 3_000, &e);
        }
        let mut q = vec![(0, 1e6)];
        q.extend((1..=light).map(|i| (i, 1e-3)));
        let (read, hits) = held_to(&ix, &q, 10, &|_| true, usize::MAX);
        assert_eq!(hits.unwrap(), ix.search(&q, 10, &|_| true));
        // Ten fill the page looked for at every head; past them dimension 0
        // drives alone, each of its documents looked up in all the others.
        // The first turns are told the documents of the lists, all of them.
        let heads = (docs as usize - 10) * light as usize * LOOKUP;
        let least = heads / HEADS;
        let most = least + 2 * (docs as usize + light as usize);
        assert!((least..most).contains(&read), "{read} of {least}");
    }
}
