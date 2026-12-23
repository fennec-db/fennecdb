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

#[cfg(feature = "statements")]
use super::Test;
use super::VectorIndex;
use crate::query::Expr;
#[cfg(feature = "statements")]
use crate::query::Statement;
use crate::schema::Schema;
use crate::value::{DataType, Value};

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
pub(super) const ALONE: usize = 6;

/// The rows of a `lookup` copied, for a parent whose key's children were
/// found for one before it, in the time one is read.
#[cfg(feature = "statements")]
pub(super) const COPIED: usize = 4;

/// The fields of a list, each [`ALONE`] or not, no row is charged for.
pub(super) const FEW: usize = 4 * ROW / ALONE;

/// A key of an `order` by fields: read alone, held until the page is
/// known, compared.
pub(super) const KEY: usize = 24;

/// The conditions and values of a `case` weighed with the expression.
#[cfg(feature = "statements")]
const FIRST: usize = 2 * crate::query::PAIRS;
#[cfg(not(feature = "statements"))]
const FIRST: usize = 0;

/// What a value held until its statement is answered takes besides the
/// time it took to make: 32 bytes of the server's memory, and 128 for each
/// row charged of what it points at.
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

/// Weighs expressions as `eval` evaluates them, a node at a time: what
/// takes 14 ns a node on average where a bound filter's takes 3.
pub(super) struct Scale<'a> {
    params: &'a [Value],
    /// How many parameters come before `params`' first: a group's keys and
    /// aggregates.
    base: usize,
    /// The collection the expressions read their fields of by name, for a
    /// vector's length; none where a [`super::aggregate::Reader`] made the
    /// fields parameters.
    schema: Option<&'a Schema>,
    /// Each parameter's copy ([`copied`]), worked out once: a list's is a
    /// walk of it, and a statement may name it at every term.
    copies: Vec<Option<usize>>,
}

/// A weight in units, and the copy of the value it makes ([`copied`]).
#[derive(Clone, Copy, Default)]
pub(super) struct Weight {
    pub units: usize,
    copy: usize,
}

impl Weight {
    /// Its units where the value is held until the statement is answered.
    pub fn held(self) -> usize {
        (self.units + HELD).saturating_add(self.copy.saturating_mul(16))
    }

    fn and(self, o: Weight) -> Weight {
        Weight {
            units: self.units.saturating_add(o.units),
            copy: self.copy.saturating_add(o.copy),
        }
    }
}

impl<'a> Scale<'a> {
    pub fn new(params: &'a [Value], schema: Option<&'a Schema>) -> Scale<'a> {
        Scale {
            params,
            base: 0,
            schema: schema.filter(|s| s.fields.iter().any(|f| vector(&f.ty) > 0)),
            copies: Vec::new(),
        }
    }

    /// A scale of expressions over a group's `base` keys and aggregates,
    /// and `params` after them.
    pub fn after(base: usize, params: &'a [Value]) -> Scale<'a> {
        Scale {
            base,
            ..Scale::new(params, None)
        }
    }

    /// Parameter `i`'s copy taken as `copy`: a slot a row's field is read
    /// into, which holds nothing yet.
    pub fn note(&mut self, i: usize, copy: usize) {
        if self.copies.len() <= i {
            self.copies.resize(i + 1, None);
        }
        self.copies[i] = Some(copy);
    }

    fn param(&mut self, i: usize) -> usize {
        let given = i.checked_sub(self.base).and_then(|i| self.params.get(i));
        match (self.copies.get(i), given) {
            (Some(&Some(c)), _) => c,
            (_, Some(v @ (Value::List(_) | Value::Object(_)))) => {
                let c = copied(v);
                self.note(i, c);
                c
            }
            (_, Some(v)) => copied(v),
            (_, None) => 0,
        }
    }

    /// `e`, evaluated once.
    pub fn weigh(&mut self, e: &Expr) -> Weight {
        let leaf = |copy: usize| Weight {
            units: 2 + copy,
            copy,
        };
        // What it answers is no copy of what it read.
        let made = |own: usize, w: Weight| Weight {
            units: own.saturating_add(w.units),
            copy: 0,
        };
        match e {
            Expr::Lit(v) => leaf(copied(v)),
            Expr::Param(i) => leaf(self.param(*i)),
            Expr::Field(name) => {
                let copy = match self.schema.and_then(|s| s.field(name)).map(|f| &f.ty) {
                    Some(t) => vector(t),
                    None => 0,
                };
                Weight {
                    units: FIELD + copy,
                    copy,
                }
            }
            Expr::Not(a) | Expr::IsNull(a) => {
                let a = self.weigh(a);
                made(2, a)
            }
            Expr::And(a, b) | Expr::Or(a, b) => {
                let w = self.weigh(a).and(self.weigh(b));
                made(2, w)
            }
            Expr::Cmp(_, a, b) | Expr::Arith(_, a, b) | Expr::Has(a, b) => {
                let w = self.weigh(a).and(self.weigh(b));
                made(3, w)
            }
            // The text searched a byte at a time, 0.8 ns each.
            Expr::Like(a, b) => {
                let (hay, needle) = (self.weigh(a), self.weigh(b));
                let own = 3 + hay.copy.saturating_mul(16);
                made(own, hay.and(needle))
            }
            // Its values are charged as they are compared
            // ([`crate::engine::compared`]); what each is worked out by is
            // not.
            Expr::In(a, items) => {
                let mut w = self.weigh(a);
                for i in items {
                    let i = self.weigh(i);
                    w.units = w.units.saturating_add(i.units.saturating_sub(2));
                }
                made(3, w)
            }
            Expr::InParam(a, _) | Expr::InSelect(a, _) => {
                let a = self.weigh(a);
                made(3, a)
            }
            Expr::Call(name, args) => {
                let mut w = Weight::default();
                // `case` is no call: its conditions are asked in turn, and
                // those past its first are charged as they are reached
                // ([`super::call::branches`]).
                let case = name == "case";
                let pairs = args.len() / 2 * 2;
                for (i, a) in args.iter().enumerate() {
                    if !case || i < FIRST || i >= pairs {
                        w = w.and(self.weigh(a));
                    }
                }
                if case {
                    w.units = w.units.saturating_add(2);
                    return w;
                }
                // A pattern is read whole for each text it is asked of.
                let read = match name.as_str() {
                    "like" | "ilike" => 20,
                    _ => 1,
                };
                w.units = (w.units + CALL).saturating_add(w.copy.saturating_mul(read));
                // What answers a number, whatever it read.
                if let "len" | "norm" | "dot" | "l2" | "cosine" | "distance" | "within" | "like"
                | "ilike" | "bucket" | "hll_estimate" = name.as_str()
                {
                    w.copy = 0;
                }
                w
            }
        }
    }
}

/// A field's copy by its type alone: a vector's length is its field's.
pub(super) fn vector(t: &DataType) -> usize {
    match t {
        DataType::Vector(dim, _) => *dim / 4,
        _ => 0,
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

/// The bytes `v` takes held, a list's value 96: the value, its allocation
/// and its key in the set an `in` makes of the list.
#[cfg(feature = "statements")]
fn bytes(v: &Value) -> usize {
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

#[cfg(feature = "statements")]
#[inline(never)]
fn read_again(stmt: &Statement, params: &[Value]) -> usize {
    #[inline(never)]
    fn walk(e: &Expr, read: &mut [usize]) {
        if let Expr::Param(i) | Expr::InParam(_, i) = e {
            if let Some(n) = read.get_mut(*i) {
                *n += 1;
            }
        }
        if let Expr::InSelect(_, sel) = e {
            sel.each_tree(&mut |e| walk(e, read));
        }
        e.each_child(&mut |c| walk(c, read));
    }
    let mut read = vec![0usize; params.len()];
    let (set, filter, pick): (&[(String, Expr)], _, _) = match stmt {
        Statement::Select(s) | Statement::Explain(s) => {
            s.each_tree(&mut |e| walk(e, &mut read));
            (&[], &None, &None)
        }
        Statement::Update {
            set, filter, pick, ..
        } => (set, filter, pick),
        Statement::Delete { filter, pick, .. } => (&[], filter, pick),
        Statement::Put { docs, else_set, .. } => {
            for (_, e) in docs.iter().flatten() {
                walk(e, &mut read);
            }
            (else_set.as_deref().unwrap_or(&[]), &None, &None)
        }
        _ => return 0,
    };
    for (_, e) in set {
        walk(e, &mut read);
    }
    if let Some(e) = filter {
        walk(e, &mut read);
    }
    if let Some(p) = pick {
        for e in p.order.iter().filter_map(|s| s.expr.as_ref()) {
            walk(e, &mut read);
        }
    }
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

/// One test that is no `and` and no `or`.
#[cfg(feature = "statements")]
fn own(t: &Test, by: &mut Scale) -> usize {
    match t {
        Test::And(..) | Test::Or(..) | Test::Weighed(..) => 1,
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
        Test::Eval(e) => by.weigh(e).units,
        _ => 8,
    }
}

/// `t`, bound under a budget, charged what a row's asking takes: as it is
/// where the whole of it weighs nothing, and otherwise taken in parts of
/// [`PART`] units, each charged where it is asked ([`Test::Weighed`]). A
/// term an `and` stopped short of, or an `or` past its first match, is so
/// charged nothing, to within a part: charged whole before the scan, a
/// thousand alternatives behind an equality few rows hold were a hundred
/// rows each for what one comparison answered.
#[cfg(feature = "statements")]
pub(super) fn weighed<'q>(mut t: Test<'q>, by: &mut Scale) -> Test<'q> {
    if units(&t, by) >= FREE {
        part(&mut t, by);
    }
    t
}

/// `t` in parts, and what is left of it to its parent's.
#[cfg(feature = "statements")]
fn part(t: &mut Test, by: &mut Scale) -> usize {
    let n = match t {
        Test::And(a, b) | Test::Or(a, b) => {
            let a = part(a, by);
            a.saturating_add(part(b, by)).saturating_add(1)
        }
        Test::Not(a) => part(a, by).saturating_add(1),
        _ => own(t, by),
    };
    if n < PART {
        return n;
    }
    let whole = std::mem::replace(t, Test::IsNull(super::Slot::Id));
    *t = Test::Weighed(n / ROW, Box::new(whole));
    0
}
