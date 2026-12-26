//! What a comparison with a value of another kind says of a field by the
//! type it is declared, read off a filter without changing it.
//!
//! A scoped token's rule holds what it compares to the kind of the value it
//! compares it with (`fennec_http::access`, `kind_held`): `level <= 5 and
//! level > true`, since a bool is below every int and is not a level of 5 or
//! less. Beside the comparison the edge is asked of each value of a json
//! field; of a declared field's it is true of every one or of none, and
//! asked of a thousand rows it was 227 instructions each, a count of them
//! 37% more. So a filter is bound and planned as [`seen`] reads it, the edge
//! gone where the type answers it, to the same rows: null passes neither an
//! order nor its edge.
//!
//! By reference. Folded in the statement, which is not the engine's to
//! change, the edge of a time cost its whole copy a request: 10 800
//! instructions of a row's read by id.
//!
//! Natively alone: the browser module holds no policy, a Durable Object's
//! neither, and each asks a filter as it is written.

use super::*;

/// What an edge says of a collection's rows by the types it declares.
#[cfg(not(target_arch = "wasm32"))]
enum Says<'e> {
    /// It holds for every one.
    Every,
    /// It holds for every one that has the field, and for no other.
    Valued(&'e str),
    /// It holds for none.
    Never,
}

/// `e`, or the part of it that says of every row of a collection declared
/// `schema` what the whole says: a comparison without the edge beside it
/// that its field's type answers, and the one side a [`split`] comes to.
/// Nothing that may fail is let go: an edge compares a field with a value.
///
/// Asked of each node each time a filter is planned and bound, and told by
/// an `and`'s or an `or`'s second side alone where that is no edge, as nearly
/// all are: in its callers, since a call each was 170 instructions of a row
/// read by id and one more term.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
pub fn seen<'e>(schema: &Schema, e: &'e Expr) -> &'e Expr {
    match e {
        Expr::And(_, b) | Expr::Or(_, b) if may_be_edge(b) => read(schema, e),
        _ => e,
    }
}

/// Whether `e` may be an edge, by what it is alone: an order beside a bool, a
/// text or bytes, or a group of them.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn may_be_edge(e: &Expr) -> bool {
    use Value::{Bool, Bytes, Text};
    match e {
        Expr::Cmp(CmpOp::Eq | CmpOp::Ne, ..) => false,
        Expr::Cmp(_, _, v) => matches!(**v, Expr::Lit(Bool(_) | Text(_) | Bytes(_))),
        e => matches!(e, Expr::Not(_) | Expr::And(..) | Expr::Or(..)),
    }
}

/// [`seen`] of an `and` or an `or` whose second side may be an edge.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
fn read<'e>(schema: &Schema, mut e: &'e Expr) -> &'e Expr {
    loop {
        e = match e {
            Expr::And(a, b) => match split(schema, a, b, CmpOp::Lt) {
                Some(side) => side,
                None => match says(schema, b) {
                    Some(Says::Every) => a,
                    Some(Says::Valued(f)) if orders(a, f) => a,
                    _ => return e,
                },
            },
            Expr::Or(a, b) => match split(schema, a, b, CmpOp::Ge) {
                Some(side) => side,
                None => match says(schema, b) {
                    Some(Says::Never) => a,
                    _ => return e,
                },
            },
            _ => return e,
        };
    }
}

/// What `e` says of every row of a collection declared `schema`; `None`
/// where it is no edge, or a row's value has to be read for it.
#[cfg(not(target_arch = "wasm32"))]
fn says<'e>(schema: &Schema, e: &'e Expr) -> Option<Says<'e>> {
    match e {
        Expr::Cmp(op, x, v) => {
            let (Expr::Field(f), Expr::Lit(v)) = (&**x, &**v) else {
                return None;
            };
            // Before the field is looked for: a value no edge is of.
            let edge = match v {
                Value::Bool(b) => *b,
                Value::Text(t) => t.is_empty(),
                Value::Bytes(b) => b.first() == Some(&0xFF),
                _ => false,
            };
            if !edge {
                return None;
            }
            let ty = match f == "id" {
                true => &DataType::Int,
                false => &schema.field(f)?.ty,
            };
            let every = match (ty, v, op) {
                (DataType::Text, Value::Text(_), CmpOp::Ge) => true,
                (DataType::Text, Value::Text(_), CmpOp::Lt) => false,
                (DataType::Bool, Value::Bool(_), CmpOp::Le) => true,
                (DataType::Bool, Value::Bool(_), CmpOp::Gt) => false,
                // `x != ""` holds for a null too, and is no edge.
                (_, _, CmpOp::Eq | CmpOp::Ne) => return None,
                _ => by_kind(ty, *op, v)?,
            };
            Some(match every {
                true => Says::Valued(f),
                false => Says::Never,
            })
        }
        Expr::Not(a) => match says(schema, a)? {
            Says::Never => Some(Says::Every),
            _ => None,
        },
        Expr::Or(a, b) => match split(schema, a, b, CmpOp::Ge) {
            Some(side) => says(schema, side),
            None => match (says(schema, a)?, says(schema, b)?) {
                (Says::Never, Says::Never) => Some(Says::Never),
                _ => None,
            },
        },
        Expr::And(a, b) => says(schema, split(schema, a, b, CmpOp::Lt)?),
        _ => None,
    }
}

/// Whether `e` orders the field `f` beside something, which no null passes.
#[cfg(not(target_arch = "wasm32"))]
fn orders(e: &Expr, f: &str) -> bool {
    let is = |x: &Expr| matches!(x, Expr::Field(x) if x == f);
    match e {
        Expr::Cmp(CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge, x, y) => is(x) || is(y),
        _ => false,
    }
}

/// The side that says what both do of `x >= "" or x >= "<text>"`, `a` and
/// `b` with `op` a `>=`, and of `x < "" and x < "<text>"` with a `<`: the
/// edge below a text that reads as a time, which a time compares with as
/// the time it names and a text as the text it is. No one comparison says
/// both -- an int and a time order alike against every value but such a
/// text -- so a rule writes the two (`fennec_http::access`). A `timestamp`
/// field's values are times, which `""` names none of, so the second; any
/// other's -- a json field's among them, whose times are their ISO texts --
/// are no times, and every one the second takes the first takes too, `""`
/// being below every text. A comparison an ordered index says as a key
/// either way, where both were tested row by row through its range.
#[cfg(not(target_arch = "wasm32"))]
fn split<'e>(schema: &Schema, a: &'e Expr, b: &'e Expr, op: CmpOp) -> Option<&'e Expr> {
    let beside = |e: &'e Expr| match e {
        Expr::Cmp(o, x, v) if *o == op => match (&**x, &**v) {
            (Expr::Field(f), Expr::Lit(Value::Text(t))) => Some((f, t)),
            _ => None,
        },
        _ => None,
    };
    let (f, first) = beside(a)?;
    if !first.is_empty() || beside(b)?.0 != f {
        return None;
    }
    let time = (schema.field(f)).is_some_and(|f| f.ty == DataType::Timestamp);
    Some(if time { b } else { a })
}

/// Hands `take` each term of the `and` chain `e` is, as [`seen`] reads it.
#[cfg(not(target_arch = "wasm32"))]
fn terms<'e>(schema: &Schema, e: &'e Expr, take: &mut dyn FnMut(&'e Expr)) {
    match seen(schema, e) {
        Expr::And(a, b) => {
            terms(schema, a, take);
            terms(schema, b, take);
        }
        e => take(e),
    }
}

/// [`Expr::conjuncts`] of a filter as [`seen`] reads it.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn conjuncts<'e>(schema: &Schema, e: &'e Expr, out: &mut Vec<&'e Expr>) {
    terms(schema, e, &mut |t| out.push(t));
}

/// [`Expr::conjunct_ranges`] of a filter as [`seen`] reads it.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn ranges<'e>(
    schema: &Schema,
    e: &'e Expr,
    params: &'e [Value],
    out: &mut Vec<(&'e str, CmpOp, &'e Value)>,
) {
    terms(schema, e, &mut |t| out.extend(t.range_key(params)));
}

/// [`Expr::only_ranges_on`] of a filter as [`seen`] reads it.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn only_ranges_on(schema: &Schema, e: &Expr, field: &str, params: &[Value]) -> bool {
    let mut only = true;
    terms(schema, e, &mut |t| {
        only &= matches!(t.range_key(params), Some((f, ..)) if f == field);
    });
    only
}

/// `e` as it is written, and so each below.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn seen<'e>(_: &Schema, e: &'e Expr) -> &'e Expr {
    e
}

#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn conjuncts<'e>(_: &Schema, e: &'e Expr, out: &mut Vec<&'e Expr>) {
    e.conjuncts(out);
}

#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn ranges<'e>(
    _: &Schema,
    e: &'e Expr,
    params: &'e [Value],
    out: &mut Vec<(&'e str, CmpOp, &'e Value)>,
) {
    e.conjunct_ranges(params, out);
}

#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn only_ranges_on(_: &Schema, e: &Expr, field: &str, params: &[Value]) -> bool {
    e.only_ranges_on(field, params)
}
