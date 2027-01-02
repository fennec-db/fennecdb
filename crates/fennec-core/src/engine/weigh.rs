//! What a statement asks of a row, weighed against the row's own read
//! (`docs/design/quotas.md#a-rows-weight`).
//!
//! A budget is told rows, and a row is charged one whatever is asked of
//! it: a filter of a thousand equalities took 9 us a row for one, a
//! condition reading a 10 MB parameter at each of its terms a minute for a
//! single row. So where a budget holds a statement its expressions are
//! weighed once, before they run, in units a comparison of a bound filter
//! takes three of, and a row whose weight is past [`FREE`] is charged a row
//! more for each [`ROW`] of them. Nothing is counted a node, and nothing at
//! all where no budget holds.

use super::VectorIndex;
#[cfg(feature = "statements")]
use super::{Folded, Slot, Test};
use crate::query::Expr;
#[cfg(feature = "statements")]
use crate::query::Statement;
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
use crate::value::DataType;
use crate::value::Value;

/// The units evaluated in the time a row is read: 96 ns over a million rows
/// of twelve fields, at some 3 ns each.
pub(super) const ROW: usize = 32;

/// The units a row's own charge covers, each pass over the rows for itself:
/// a filter of 42 comparisons, seven computed columns.
#[cfg(feature = "statements")]
const FREE: usize = 4 * ROW;

/// A part of a filter charged as one ([`weighed`]): what an `and` or an
/// `or` left unasked is told within it.
#[cfg(feature = "statements")]
const PART: usize = 2 * ROW;

/// A field read by its name out of the store, where no reader decodes it
/// for the whole row.
const FIELD: usize = 12;

/// A function: found by its name, its arguments' list made and let go.
const CALL: usize = 20;

/// A value put in a page's row, read with its others in one pass.
pub(super) const COLUMN: usize = 3;

/// A value read out of its row alone: a `lookup` level's, or one beside a
/// computed column. Some 90 ns, where this says 18: what it makes is held
/// to the bytes an answer may be.
#[cfg(feature = "statements")]
pub(super) const ALONE: usize = 6;

/// The rows of a `lookup` copied, for a parent whose key's children were
/// found for one before it, in the time one is read.
#[cfg(feature = "statements")]
pub(super) const COPIED: usize = 4;

/// The fields of a list, each [`ALONE`] or not, no row is charged for.
#[cfg(feature = "statements")]
pub(super) const FEW: usize = 4 * ROW / ALONE;

/// A key of an `order` by fields: read alone, held until the page is
/// known, compared.
pub(super) const KEY: usize = 24;

/// What a value held until its statement is answered takes besides the
/// time it took to make: 32 bytes of the server's memory.
pub(super) const HELD: usize = 8;

/// A group's key or aggregate, folded into, answered and put in order:
/// some hundred bytes of memory each.
pub(super) const GROUPED: usize = 16;

/// The rows a row of `units` is charged besides its own.
#[cfg(feature = "statements")]
pub(super) fn past(units: usize) -> usize {
    match units < FREE {
        true => 0,
        false => units / ROW,
    }
}

/// `v`'s copy in units, past the value itself: a text's a unit for 64
/// bytes, 16 to 100 ns a kilobyte; a list's two a value, seven more for a
/// text's own allocation; a vector's what the functions over one make of it
/// too, 0.3 ns a component each time it is copied, scaled and summed.
pub(super) fn copied(v: &Value) -> usize {
    match v {
        Value::Text(t) => t.len() / 64,
        Value::Bytes(b) => b.len() / 64,
        Value::Vector(v) => v.len() / 4,
        Value::Sparse(_, v) => v.len() / 4,
        Value::List(items) => items.iter().map(member).sum(),
        Value::Object(members) => members.iter().map(|(_, v)| 7 + member(v)).sum(),
        _ => 0,
    }
}

fn member(v: &Value) -> usize {
    2 + copied(v) + 7 * matches!(v, Value::Text(_)) as usize
}

/// Whether `e` may make a text, or a list: a value longer than the 32 bytes
/// of any, whose length is asked at each row. No truth is, no length, and no
/// sum one of whose sides is a number: `+` joins two texts or adds two.
#[cfg(feature = "statements")]
pub(super) fn is_long(e: &Expr) -> bool {
    use crate::query::ArithOp;
    match e {
        Expr::Arith(ArithOp::Add, a, b) => is_long(a) && is_long(b),
        Expr::Lit(v) => {
            use Value::{Bool, Float, Int, Null, Timestamp};
            !matches!(v, Null | Bool(_) | Int(_) | Float(_) | Timestamp(_))
        }
        Expr::Call(name, _) => name != "len",
        Expr::Param(_) | Expr::Field(_) => true,
        Expr::By(e, _) => is_long(e),
        _ => false,
    }
}

/// Weighs expressions as `eval` evaluates them, a node at a time: what
/// takes 14 ns a node on average where a bound filter's takes 3. What a
/// text's length adds is not here: a text searched, joined or read by a
/// function is told of as it is ([`super::call::told`]), whatever it was
/// made of.
pub(super) struct Scale<'a> {
    params: &'a [Value],
    /// How many parameters come before `params`' first: the slots a row's
    /// fields and paths are read into, or a group's keys and aggregates.
    base: usize,
    /// Each parameter's copy ([`copied`]), worked out once: a list's is a
    /// walk of it, and a statement may name it at every term.
    copies: Vec<Option<usize>>,
    /// How often each parameter that is not among `params` is named, by its
    /// place: a slot, whose copies are known once it holds a row's value.
    uses: Vec<usize>,
}

impl<'a> Scale<'a> {
    pub fn new(params: &'a [Value]) -> Scale<'a> {
        Scale::after(0, params)
    }

    /// A scale of expressions over `base` slots, and `params` after them.
    pub fn after(base: usize, params: &'a [Value]) -> Scale<'a> {
        Scale {
            params,
            base,
            copies: Vec::new(),
            uses: Vec::new(),
        }
    }

    /// How often slot `at` is named.
    #[cfg(feature = "statements")]
    pub fn named(&self, at: usize) -> usize {
        self.uses.get(at).copied().unwrap_or(0)
    }

    /// Past the last slot named.
    #[cfg(feature = "statements")]
    pub fn slots(&self) -> usize {
        self.uses.len()
    }

    fn param(&mut self, i: usize) -> usize {
        let given = i.checked_sub(self.base).filter(|i| *i < self.params.len());
        let (of, at) = match given {
            Some(i) => (self.copies.len(), i),
            None => (self.uses.len(), i),
        };
        if of <= at {
            match given {
                Some(_) => self.copies.resize(at + 1, None),
                None => self.uses.resize(at + 1, 0),
            }
        }
        match given {
            Some(i) => *self.copies[i].get_or_insert_with(|| copied(&self.params[i])),
            None => {
                self.uses[i] += 1;
                0
            }
        }
    }

    /// The units `e` takes, evaluated once.
    pub fn weigh(&mut self, e: &Expr) -> usize {
        let mut all = |own: usize, of: &mut dyn Iterator<Item = &Expr>| {
            of.fold(own, |n, e| n.saturating_add(self.weigh(e)))
        };
        match e {
            Expr::Lit(v) => 2 + copied(v),
            Expr::Param(i) => 2 + self.param(*i),
            Expr::Field(_) => FIELD,
            Expr::Not(a) | Expr::IsNull(a) => all(2, &mut [&**a].into_iter()),
            Expr::And(a, b) | Expr::Or(a, b) => all(2, &mut [&**a, &**b].into_iter()),
            Expr::Cmp(_, a, b) | Expr::Arith(_, a, b) | Expr::Has(a, b) | Expr::Like(a, b) => {
                all(3, &mut [&**a, &**b].into_iter())
            }
            // Its values are charged as they are compared
            // ([`crate::engine::compared`]); what each is worked out by is
            // not.
            Expr::In(a, items) => {
                let asked = self.weigh(a).saturating_add(3);
                items.iter().fold(asked, |n, i| {
                    n.saturating_add(self.weigh(i).saturating_sub(2))
                })
            }
            Expr::InParam(a, _) | Expr::InSelect(a, _) => all(3, &mut [&**a].into_iter()),
            // What compares it is weighed as it stands, by whatever order.
            Expr::By(e, _) => self.weigh(e),
            // `case` is no call: its conditions are asked in turn, and
            // those past its first are told as they are reached
            // ([`super::call::branches`]).
            Expr::Call(name, args) if name == "case" => {
                let (pairs, rest) = args.as_chunks::<2>();
                let first = pairs.iter().take(crate::query::PAIRS).flatten();
                all(2, &mut first.chain(rest))
            }
            Expr::Call(_, args) => all(CALL, &mut args.iter()),
        }
    }
}

/// The rows a walk of `ix`'s graph over a beam `beam` wide is charged: 2 for
/// each of the first 128 it holds, which is every `near` at the `ef` an
/// index has unless told, and past them one and one more for each 128
/// dimensions -- 0.2 to 0.4 us each of 32, 0.6 to 1.3 of 768, the
/// neighbours each brings measured with it. No beam is wider than the
/// graph. The vectors not linked into it yet are measured each, 79 ns of
/// 768 dimensions and in a pass, and charged a quarter of that, so that a
/// call is not refused for the minute its collection is being loaded.
#[cfg(feature = "statements")]
pub(super) fn walk(ix: &VectorIndex, beam: usize) -> usize {
    const NEAR: usize = 128;
    let held = beam.min(ix.len() + ix.dead());
    let past = held.saturating_sub(NEAR);
    2 * held.min(NEAR) + past * (1 + ix.dim / 128) + ix.unlinked() * ix.dim / 4096
}

/// The rows each vector an exact search measures is charged besides its
/// own: 79 ns of 768 dimensions, a row's read.
pub(super) fn wide(ix: &VectorIndex, n: usize) -> usize {
    n.saturating_mul(ix.dim / 2048)
}

/// The units comparing `a` with `b`, two rows' values of an `order`'s key,
/// takes, by how far they are the same: a text's bytes 1 for 256, by a
/// language's order, which reads a letter at a time, 1 for 4, and 3 a value of
/// a list or an object.
#[cfg(all(feature = "statements", not(target_arch = "wasm32")))]
pub(super) fn compared(a: &Value, b: &Value, by: super::TextOrder) -> usize {
    let same = |a: &[u8], b: &[u8]| {
        let both = a.as_chunks::<32>().0.iter().zip(b.as_chunks::<32>().0);
        32 * both.take_while(|(a, b)| a.eq_ignore_ascii_case(*b)).count()
    };
    let is = |a: &Value, b: &Value| a.cmp_value(b).is_eq();
    match (a, b) {
        (Value::Text(a), Value::Text(b)) => {
            same(a.as_bytes(), b.as_bytes()) / if by.coll.is_some() { 4 } else { 256 }
        }
        (Value::Bytes(a), Value::Bytes(b)) => same(a, b) / 256,
        (Value::List(a), Value::List(b)) => {
            3 * a.iter().zip(b).take_while(|(a, b)| is(a, b)).count()
        }
        (Value::Object(a), Value::Object(b)) => {
            let both = a.iter().zip(b);
            3 * both
                .take_while(|(a, b)| a.0 == b.0 && is(&a.1, &b.1))
                .count()
        }
        _ => 0,
    }
}

/// Whether every value of `t` is held in the 32 bytes of any.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
pub(super) fn is_short(t: &DataType) -> bool {
    matches!(
        t,
        DataType::Int | DataType::Float | DataType::Bool | DataType::Timestamp
    )
}

/// The bytes `v` takes held, a list's value 96: the value, its allocation
/// and its key in the set an `in` makes of the list.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
pub(super) fn bytes(v: &Value) -> usize {
    match v {
        Value::Text(t) => t.len(),
        Value::Bytes(b) => b.len(),
        Value::Vector(v) => 4 * v.len(),
        Value::Sparse(_, v) => 8 * v.len(),
        Value::List(items) => items.iter().map(|v| 96 + bytes(v)).sum(),
        Value::Object(members) => members.iter().map(|(k, v)| 96 + k.len() + bytes(v)).sum(),
        _ => 0,
    }
}

/// The rows a statement is charged for the parameters it reads again: a
/// row for 128 bytes each time past the first, whose bytes its request
/// brought. A plan copies a value for each term naming it, and a set is
/// made of a list for each `in` -- five hundred terms over one of 10 MB
/// were 5 GB of a server's memory. Under 128 KB in all it is charged none.
#[cfg(feature = "statements")]
pub(super) fn repeated(stmt: &Statement, params: &[Value]) -> usize {
    let long = |v: &Value| match v {
        Value::Text(t) => t.len() >= 1024,
        Value::Bytes(b) => b.len() >= 1024,
        Value::Vector(v) => v.len() >= 256,
        Value::Sparse(_, v) => v.len() >= 128,
        Value::List(v) => v.len() >= 8,
        Value::Object(v) => v.len() >= 8,
        _ => false,
    };
    match params.iter().any(long) {
        true => read_again(stmt, params),
        false => 0,
    }
}

/// How often `stmt` names each of its `n` parameters: as a value, and, where
/// `lists`, as the list of an `in`.
#[cfg(feature = "statements")]
#[inline(never)]
fn named(stmt: &Statement, n: usize, lists: bool) -> Vec<usize> {
    #[inline(never)]
    fn walk(e: &Expr, lists: bool, read: &mut [usize]) {
        let of = match e {
            Expr::Param(i) => Some(i),
            Expr::InParam(_, i) if lists => Some(i),
            _ => None,
        };
        if let Some(n) = of.and_then(|i| read.get_mut(*i)) {
            *n += 1;
        }
        if let Expr::InSelect(_, sel) = e {
            sel.each_tree(&mut |e| walk(e, lists, read));
        }
        e.each_child(&mut |c| walk(c, lists, read));
    }
    let mut read = vec![0usize; n];
    let mut each = |e: &Expr| walk(e, lists, &mut read);
    let (set, filter, pick): (&[(String, Expr)], _, _) = match stmt {
        Statement::Select(s) | Statement::Explain(s) => {
            s.each_tree(&mut each);
            (&[], &None, &None)
        }
        Statement::Update {
            set, filter, pick, ..
        } => (set, filter, pick),
        Statement::Delete { filter, pick, .. } => (&[], filter, pick),
        Statement::Put { docs, else_set, .. } => {
            docs.iter().flatten().for_each(|(_, e)| each(e));
            (else_set.as_deref().unwrap_or(&[]), &None, &None)
        }
        _ => return read,
    };
    set.iter().for_each(|(_, e)| each(e));
    filter.iter().for_each(&mut each);
    for e in pick.iter().flat_map(|p| &p.order) {
        e.expr.iter().for_each(&mut each);
    }
    read
}

/// How many copies `stmt`, no call, holds at once of each of its `n` parameters,
/// for a Durable Object to ask its memory for before it runs, each made whole
/// with nothing asked between: one for each time it names it as a value, a
/// `put`'s documents all made before the first is written; where that is a
/// field's, one more as its kind reads it, and in a `set` one for the record,
/// made beside the row it takes the place of; and one of a `put`'s own list
/// (`put <c> $n`). None of the list of an `in`, looked up where it is: asked for
/// copies it does not make, a `del` of 70 000 keys was refused in a full module,
/// whose way back it is.
#[cfg(feature = "statements")]
pub fn copies(stmt: &Statement, n: usize) -> Vec<usize> {
    let mut times = named(stmt, n, false);
    let more = match stmt {
        Statement::Put { .. } => 1,
        Statement::Update { .. } => 2,
        _ => 0,
    };
    (times.iter_mut().filter(|n| **n > 0)).for_each(|n| *n += more);
    if let Statement::Put {
        docs_param: Some(i),
        ..
    } = stmt
    {
        times.iter_mut().skip(*i).take(1).for_each(|n| *n += 1);
    }
    times
}

#[cfg(feature = "statements")]
#[inline(never)]
fn read_again(stmt: &Statement, params: &[Value]) -> usize {
    let read = named(stmt, params.len(), true);
    let again = read.iter().zip(params).filter(|(n, _)| **n > 1);
    let rows: usize = again
        .map(|(n, v)| (n - 1).saturating_mul(bytes(v) / 128))
        .sum();
    match rows < 1024 {
        true => 0,
        false => rows,
    }
}

/// The statement's own walk of a bound filter's tests: what one row's takes
/// where each is asked.
#[cfg(feature = "statements")]
fn units(t: &Test, by: &mut Scale) -> usize {
    match t {
        Test::And(a, b) | Test::Or(a, b) => {
            let a = units(a, by);
            a.saturating_add(units(b, by)).saturating_add(1)
        }
        t => own(t, by),
    }
}

/// One test that is no `and` and no `or`, whatever the length of the text it
/// reads adds ([`through`]).
#[cfg(feature = "statements")]
fn own(t: &Test, by: &mut Scale) -> usize {
    match t {
        Test::And(..) | Test::Or(..) | Test::Weighed(..) | Test::Told(..) => 1,
        Test::Not(a) => units(a, by).saturating_add(1),
        Test::IsNull(_) => 1,
        // An order of a language's works a key out of each text.
        Test::Cmp { coll: Some(_), .. } => ROW / 2,
        Test::Cmp { value, .. } => 2 + matches!(value, Value::Text(_)) as usize,
        Test::In(_, values) => 1 + values.len(),
        // Charged as it compares ([`super::call::compared`]).
        Test::Singly(..) => 1,
        Test::Like(_, v) | Test::Has(_, v) => 6 + copied(v),
        #[cfg(not(target_arch = "wasm32"))]
        Test::Long(_, v) => 6 + v.len() / 64,
        // Read whole for each row, for an escape it may end in.
        Test::Pattern(_, p) => 8 + p.pat.len() / 3,
        Test::Eval(e) => by.weigh(e),
        Test::Bound(e) => by.weigh(e),
        _ => 8,
    }
}

/// `t`, bound under a budget, charged what a row's asking takes: as it is
/// where the whole of it weighs nothing, and otherwise taken in parts of
/// [`PART`] units, each charged where it is asked ([`Test::Weighed`]). A
/// term an `and` stopped short of, or an `or` past its first match, is so
/// charged nothing, to within a part: charged whole before the scan, a
/// thousand alternatives behind an equality few rows hold were a hundred
/// rows each for what one comparison answered. And a test beside
/// a long text is told how long the row's own is ([`Test::Told`]).
#[cfg(feature = "statements")]
pub(super) fn weighed<'q>(mut t: Test<'q>, by: &mut Scale) -> Test<'q> {
    let wide = units(&t, by) >= FREE;
    part(&mut t, by, wide);
    t
}

/// `t` in parts where the filter is `wide`, and what is left of it to its
/// parent's.
#[cfg(feature = "statements")]
fn part(t: &mut Test, by: &mut Scale, wide: bool) -> usize {
    let n = match t {
        Test::And(a, b) | Test::Or(a, b) => {
            let a = part(a, by, wide);
            let b = part(b, by, wide);
            a.saturating_add(b).saturating_add(1)
        }
        Test::Not(a) => part(a, by, wide).saturating_add(1),
        _ => {
            let n = own(t, by);
            if let Some(slot) = beside(t) {
                let read = std::mem::replace(t, Test::IsNull(slot));
                *t = Test::Told(slot, Box::new(read));
            }
            n
        }
    };
    if !wide || n < PART {
        return n;
    }
    let whole = std::mem::replace(t, Test::IsNull(Slot::Id));
    *t = Test::Weighed(n / ROW, Box::new(whole));
    0
}

/// The field `t` compares with a text long enough that a row's may be read
/// far into for it.
#[cfg(feature = "statements")]
fn beside(t: &Test) -> Option<Slot> {
    let long = |v: &Value| v.as_text().is_some_and(|t| t.len() >= 256);
    match t {
        Test::Cmp { slot, value, .. } => long(value).then_some(*slot),
        Test::Folded(s, _, f) => match &**f {
            Folded::Cmp { value, .. } => long(value).then_some(*s),
            _ => None,
        },
        _ => None,
    }
}

/// The bytes of a row's text from which on the tests of `t` that read one to
/// its end tell the budget how long it is ([`super::Filter::told`]): a
/// kilobyte for one, looked for a letter that begins it nowhere else, and
/// less by as often as it is gone over, by how many tests and how often
/// each. A shorter text is read in the time the row's own charge covers, and
/// asks one comparison of its length.
#[cfg(feature = "statements")]
pub(super) fn telling(t: &Test) -> usize {
    fn over(t: &Test) -> usize {
        let times = |n: &str| crate::query::times(n.as_bytes());
        match t {
            Test::And(a, b) | Test::Or(a, b) => over(a).saturating_add(over(b)),
            Test::Not(t) | Test::Weighed(_, t) | Test::Told(_, t) => over(t),
            Test::Like(_, Value::Text(n)) => times(n),
            Test::Pattern(_, p) => p.pat.split('%').map(times).max().unwrap_or(1),
            Test::Folded(_, _, f) => match &**f {
                Folded::Like(n) => times(n),
                Folded::InSet(..) => 1,
                _ => 0,
            },
            Test::Has(..) | Test::InSet(..) => 1,
            #[cfg(not(target_arch = "wasm32"))]
            Test::Long(..) | Test::Listed(..) => 1,
            _ => 0,
        }
    }
    (1024 / over(t).max(1)).max(64)
}
