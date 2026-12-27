//! A comparison of a typed field, or of what is worked out of one, that the
//! types alone decide, alike for every row: refused before a row is read
//! (docs/design/indexes.md#between-kinds).
//!
//! Two kinds order by kind (`Value::cmp_value`), every number below every
//! text, and are never equal: what a json field's values need, and what no
//! one means of a typed field. `del docs where a < $1`, and `a != $1`, handed
//! `"5"`, as a form sends it, took every row of an int `a`; `get people where
//! id = $1` handed it, as a URL gives it, found none, without a word; and
//! `at < "yesterday"` was every row holding a time.
//!
//! Beside another in an `or` a value of another kind finds nothing, and the
//! other side goes on: `n = $1 or t = $1` is an answer ([`At::Either`]).

use super::Database;
use crate::error::{Error, Result};
#[cfg(feature = "statements")]
use crate::query::{eval, truthy, EvalCtx, RowAccess};
use crate::query::{ArithOp, CmpOp, Column, Expr, Facet, Lookup, Named, Select, Sort, Statement};
use crate::schema::{split_path, Schema};
use crate::value::{compared_vector, DataType, Value};
use std::cell::Cell;

impl Database {
    /// Each comparison in `stmt` held to sides that may decide it by what they
    /// hold ([`Asked::under`]), over no rows too: by order, by `=`, `!=` and
    /// each value an `in` lists, by `has`, `~` and `like`.
    ///
    /// Each way a statement comes in asks it, of the statement as its writer
    /// sent it, under the lock it then runs under; the engine's own entries
    /// stay below it. A token's rules are joined to a statement as literals
    /// that hold a claim to its kind by the very order between kinds
    /// (`fennec_http::access`), and the scan and every index still answer
    /// alike between kinds, as a json field's values are met.
    pub fn kinds_held(&self, stmt: &Statement, params: &[Value]) -> Result<()> {
        self.kinds_named(stmt, params, &placed, None).map(drop)
    }

    /// [`Self::kinds_held`], and whether it is by the kinds of its parameters
    /// alone, whatever values of them they are.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub(super) fn kinds_told(&self, stmt: &Statement, params: &[Value]) -> Result<bool> {
        self.kinds_named(stmt, params, &placed, None)
            .map(|met| met & HANDED == 0)
    }

    /// [`Self::kinds_held`], each parameter called what `named` calls it: a
    /// definition's are its arguments and its claims, `declared` the type of
    /// each as it is defined ([`Asked::declared`]). What the walk met.
    pub(super) fn kinds_named(
        &self,
        stmt: &Statement,
        params: &[Value],
        named: &dyn Fn(usize) -> String,
        declared: Option<Declared>,
    ) -> Result<u8> {
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let asked = Asked::of(&of, params, named, declared);
        asked.statement(stmt);
        asked.told()
    }
}

#[cfg(feature = "statements")]
impl Database {
    /// [`Self::kinds_held`] of a binding's condition, as it is defined: it
    /// reads the row as `new.f` and `old.f`, and no parameter.
    pub(super) fn binding_held(&self, b: &crate::named::Binding) -> Result<()> {
        let Some(e) = &b.condition else {
            return Ok(());
        };
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let rows: &[&str] = &["new.", "old."];
        let row = Over::row(&b.collection);
        let asked = Asked::of(&of, &[], &placed, None);
        asked.expr(&Over { rows, ..row }, e, At::Alone);
        asked.told().map(drop)
    }
}

/// What a condition is worked out of at a run: the event, or no row, and
/// the arguments and claims of a call.
#[cfg(feature = "statements")]
pub(super) type Run<'a, 'e, 'c> = (&'a mut dyn RowAccess, &'e EvalCtx<'c>);

/// [`Database::kinds_held`] of a condition a definition holds beside its
/// body and asks of no row: its `check`, of its parameters and its claims,
/// or its hook's, of the event, which is json. Each value is of the type
/// `declared`. As it is defined it is asked whole; at a `run`, a text beside
/// a time naming one or none by what it holds, each comparison where the
/// condition comes to it ([`Asked::holds`]).
#[cfg(feature = "statements")]
pub(super) fn condition_held(
    e: &Expr,
    run: Option<Run>,
    named: &dyn Fn(usize) -> String,
    declared: Declared,
) -> Result<()> {
    let params = run.as_ref().map_or(&[][..], |(_, ctx)| ctx.params);
    let asked = Asked::of(&|_| None, params, named, Some(declared));
    let Some((row, ctx)) = run else {
        asked.expr(&Over::row(""), e, At::Alone);
        return asked.told().map(drop);
    };
    let row = std::cell::RefCell::new(row);
    let holds = |e: &Expr| {
        let v = eval(e, &mut **row.borrow_mut(), ctx);
        v.ok().map(|v| truthy(&v))
    };
    let asked = Asked {
        holds: Some(&holds),
        ..asked
    };
    asked.expr(&Over::row(""), e, At::Alone);
    asked.told().map(drop)
}

/// Whether [`condition_held`] may refuse `e` at a run of its definition:
/// where its types do already, a definition stored before they were asked,
/// or where a text a run hands it stands beside a time. Of any other its
/// types answer for every run.
#[cfg(feature = "statements")]
pub(super) fn condition_asks(e: &Expr, declared: Declared) -> bool {
    let asked = Asked::of(&|_| None, &[], &placed, Some(declared));
    asked.expr(&Over::row(""), e, At::Alone);
    asked.told().map_or(true, |met| met & HANDED != 0)
}

/// [`Database::kinds_held`] of a condition alone over the rows of a source, as
/// a collection of `schema` will hold them, no database at hand: an importer's
/// `--where`. A column of times may hold a text there that names none, which
/// `created != ''` leaves out.
pub fn kinds_held_over(schema: &Schema, filter: &Expr) -> Result<()> {
    let of = |c: &str| (c == schema.name).then_some(schema);
    let asked = Asked {
        source: true,
        ..Asked::of(&of, &[], &placed, None)
    };
    asked.expr(&Over::row(&schema.name), filter, At::Alone);
    asked.told().map(drop)
}

/// Whether `stmt` compares anything read off a row, and so has what
/// [`Database::kinds_held`] asks, whatever its parameters hold: what a
/// caller asks it for, and keeps the statement for as it was sent where it
/// is about to change it.
pub fn compares_kinds(stmt: &Statement) -> bool {
    let asked = Asked::of(&|_| None, &[], &placed, None);
    asked.statement(stmt);
    asked.told() != Ok(0)
}

/// `$1`, as a statement's text names its first parameter.
fn placed(i: usize) -> String {
    format!("${}", i.saturating_add(1))
}

/// The kinds a value may be of, a bit each: a time is a number, and apart
/// here for the text beside it, which must name one. From [`ITEMS`] up, the
/// kinds of the items a list holds, and from [`LONG`] up how many numbers a
/// vector or a point is.
type Kinds = u64;
const BOOL: Kinds = 1;
const NUMBER: Kinds = 2;
const TIME: Kinds = 4;
const TEXT: Kinds = 8;
const BYTES: Kinds = 16;
/// A list `has` looks into, a point among them.
const LIST: Kinds = 32;
const VECTOR: Kinds = 64;
const SPARSE: Kinds = 128;
const OBJECT: Kinds = 256;
/// The bits of a value's own kind, or of an item's in its place.
const OWN: Kinds = 0xFFFF;
const ITEMS: u32 = 16;
const LONG: u32 = 32;
/// Those a value is of whatever it holds, by which it is met by its own.
const PLAIN: Kinds = BOOL | NUMBER | TEXT;
/// Every kind but a time and bytes, which JSON has none of.
const WRITTEN: Kinds = PLAIN | LIST | VECTOR | SPARSE | OBJECT;
/// What a json field and a path into one hold, met by every kind.
const JSON: Kinds = WRITTEN | WRITTEN << ITEMS;
/// What nothing tells the kind of.
const ANY: Kinds = JSON | (TIME | BYTES) | (TIME | BYTES) << ITEMS;

/// What a refusal calls each kind, its bit's place here.
const CALLED: [&str; 9] = [
    "a bool",
    "a number",
    "a time",
    "a text",
    "bytes",
    "a list",
    "a vector",
    "a sparse vector",
    "an object",
];

/// Past every kind: what a function answers is of its arguments' kinds, the
/// first's here, a `first(e by k)`'s among them.
const FIRST: Kinds = 1 << 9;
/// The first argument's, a time or epoch milliseconds: `bucket` refuses any
/// other.
const CLOCK: Kinds = 1 << 10;
/// Each argument's up to one that holds a value, which is then the answer.
const HELD: Kinds = 1 << 11;
/// Each argument's.
const EACH: Kinds = 1 << 12;
/// A `case`'s `then`s and its `else`: every second argument and the last.
const THENS: Kinds = 1 << 13;

/// What each function answers: one kind whatever it is given, or its
/// arguments' ([`FIRST`] and those after it). One not here may answer any,
/// and is asked nothing.
const ANSWERS: [(&str, u16); 32] = [
    ("count", NUMBER as u16),
    ("approx_count_distinct", NUMBER as u16),
    ("sum", NUMBER as u16),
    ("avg", NUMBER as u16),
    ("len", NUMBER as u16),
    ("distance", NUMBER as u16),
    ("cosine", NUMBER as u16),
    ("l2", NUMBER as u16),
    ("dot", NUMBER as u16),
    ("norm", NUMBER as u16),
    ("hll_estimate", NUMBER as u16),
    ("now", TIME as u16),
    ("slot", TIME as u16),
    ("timestamp", TIME as u16),
    ("within", BOOL as u16),
    ("like", BOOL as u16),
    ("ilike", BOOL as u16),
    ("expired", BOOL as u16),
    ("hll_accumulate", BYTES as u16),
    ("hll_combine", BYTES as u16),
    ("normalize", VECTOR as u16),
    ("min", FIRST as u16),
    ("max", FIRST as u16),
    ("first", FIRST as u16),
    ("last", FIRST as u16),
    ("lower", FIRST as u16),
    ("upper", FIRST as u16),
    ("bucket", CLOCK as u16),
    ("coalesce", HELD as u16),
    ("greatest", EACH as u16),
    ("least", EACH as u16),
    ("case", THENS as u16),
];

/// Whether `name` is a function of the engine's that answers by what it is
/// given alone, or by the statement's one time. None of an aggregate, which
/// answers by its group, of `expired()`, which reads the row's time, and of
/// one an embedder registered, a random draw for all that is known of it.
pub(crate) fn answers_alike(name: &str) -> bool {
    !crate::query::AGGREGATES.contains(&name)
        && name != crate::query::EXPIRED
        && ANSWERS.iter().any(|(n, _)| *n == name)
}

/// The type a definition gives the `i`th value its body is handed, a
/// parameter's, a claim's or a place's of the row it reads: none for a place
/// that is a path into a json field, which may be of any.
pub(super) type Declared<'a, 't> = &'a dyn Fn(usize) -> Option<&'t DataType>;

/// Whether a part of a condition holds at a run of it, where working it out is
/// no error.
#[cfg(feature = "statements")]
type Holds<'a> = &'a dyn Fn(&Expr) -> Option<bool>;

/// What the walk asks a comparison by: the collections' schemas, and what
/// the parameters hold.
struct Asked<'a, 't> {
    of: &'a dyn Fn(&str) -> Option<&'a Schema>,
    params: &'a [Value],
    named: &'a dyn Fn(usize) -> String,
    /// The types a definition gives its parameters, its claims and its
    /// places of a row, where what is asked is its own, as it is defined, or
    /// a condition it holds beside its body: one of them beside a literal is
    /// then a side of a known type as a field is, and so in what its
    /// `insert`s write. A statement's own two values are asked nothing, their
    /// comparison one answer for every row by any kinds.
    declared: Option<Declared<'a, 't>>,
    /// At a run of a condition, whether a part of it holds: what stands before
    /// a comparison in an `or`, an `and` or a `case` decides whether it is
    /// asked, as [`eval`] works it out ([`Asked::holds`]).
    #[cfg(feature = "statements")]
    holds: Option<Holds<'a>>,
    /// Whether the rows are a source's ([`kinds_held_over`]).
    source: bool,
    /// What the walk met: [`ROW`], [`HANDED`], [`OPEN`] and [`SOON`].
    met: Cell<u8>,
    /// The first refusal, which the walk goes on past: carried up through each
    /// of its calls, it was a third of their code in the browser module.
    no: Cell<Option<Error>>,
    /// The sides last found to be of two kinds, for a refusal to say: what is
    /// read off a row, and what stands beside it, none where nothing could.
    odd: Cell<Option<(&'a Expr, Option<&'a Expr>)>>,
    /// And the value that is of the other, one a list holds among them.
    value: Cell<Option<&'a Value>>,
}

/// Something read off a row was compared ([`compares_kinds`]).
const ROW: u8 = 1;
/// A comparison whose answer hangs on what a value handed over holds, not on
/// its kind alone: a text beside a time, a list beside bytes or a vector.
const HANDED: u8 = 2;
/// A definition's parameter that is json, which its type tells no kind of.
const OPEN: u8 = 4;
/// A text beside a time that names none ([`Asked::named_time`]).
const SOON: u8 = 8;
/// What the walk of a definition met that each run of its body is asked by.
#[cfg(feature = "statements")]
pub(super) const RUN: u8 = HANDED | OPEN;

/// Where a comparison stands, by which one its types decide is refused.
#[derive(Clone, Copy, PartialEq)]
enum At {
    /// By itself, or beside another in an `and`: refused.
    Alone,
    /// Beside another in an `or`: one that finds nothing is let by, and the
    /// other side goes on.
    Either,
    /// Under a `not`, or compared itself, where one that finds nothing is
    /// what finds every row: refused, and an `or` there lets none by.
    Not,
}

/// What an expression's names are read as.
struct Over<'o, 'a> {
    /// The collection whose fields they are.
    collection: &'o str,
    /// Its schema, looked up by its name once a field is asked for.
    schema: Cell<Option<Option<&'a Schema>>>,
    /// The list whose columns a `having` and an `order` name too, and the
    /// kinds of each.
    list: Option<(&'o Named<'o>, &'o [Kinds])>,
    /// What a field's name may stand after: `new.` in an upsert's values,
    /// `old.` too in a binding's condition.
    rows: &'o [&'o str],
}

impl<'o, 'a> Over<'o, 'a> {
    fn row(collection: &'o str) -> Over<'o, 'a> {
        Over {
            collection,
            schema: Cell::new(None),
            list: None,
            rows: &[],
        }
    }
}

impl<'a, 't> Asked<'a, 't> {
    fn of(
        of: &'a dyn Fn(&str) -> Option<&'a Schema>,
        params: &'a [Value],
        named: &'a dyn Fn(usize) -> String,
        declared: Option<Declared<'a, 't>>,
    ) -> Asked<'a, 't> {
        Asked {
            of,
            params,
            named,
            declared,
            #[cfg(feature = "statements")]
            holds: None,
            source: false,
            met: Cell::new(0),
            no: Cell::new(None),
            odd: Cell::new(None),
            value: Cell::new(None),
        }
    }

    /// What the walk refused, or what it met.
    fn told(self) -> Result<u8> {
        match self.no.into_inner() {
            Some(e) => Err(e),
            None => Ok(self.met.get()),
        }
    }

    fn met(&self, what: u8) {
        self.met.set(self.met.get() | what);
    }

    /// [`Asked::declared`], which a build without named statements is never
    /// told, and holds none of the code of.
    fn defines(&self) -> bool {
        cfg!(feature = "statements") && self.declared.is_some()
    }

    /// Whether a time of the kinds `of` may be a text that names none yet: a
    /// row's as its source holds it, which the browser module reads none of.
    fn unread(&self, of: Kinds) -> bool {
        cfg!(not(target_arch = "wasm32")) && self.source && of & TIME != 0
    }

    /// The type a definition gives the parameter at `i`.
    fn declared(&self, i: usize) -> Option<&'t DataType> {
        self.declared.and_then(|of| of(i))
    }

    /// The kinds of it, any for a json one.
    fn declares(&self, i: usize) -> Kinds {
        let of = self.declared(i).map_or(JSON, of_type);
        self.met(if of == JSON { OPEN } else { 0 });
        of
    }

    fn statement(&self, stmt: &'a Statement) {
        let (collection, set, filter, pick): (_, &[(String, Expr)], _, _) = match stmt {
            Statement::Select(s) | Statement::Explain(s) => return self.select(s),
            Statement::Update {
                collection,
                set,
                filter,
                pick,
                ..
            } => (collection, set, filter, pick),
            Statement::Delete {
                collection,
                filter,
                pick,
                ..
            } => (collection, &[], filter, pick),
            Statement::Put {
                collection,
                docs,
                else_set,
                ..
            } => {
                // A document's values read no row, but a definition's its
                // places.
                if self.defines() {
                    for (_, e) in docs.iter().flatten() {
                        self.expr(&Over::row(collection), e, At::Alone);
                    }
                }
                match else_set {
                    Some(set) => (collection, set, &None, &None),
                    None => return,
                }
            }
            _ => return,
        };
        let rows: &[&str] = match stmt {
            Statement::Put { .. } => &["new."],
            _ => &[],
        };
        let row = Over {
            rows,
            ..Over::row(collection)
        };
        if let Some(f) = filter {
            self.expr(&row, f, At::Alone);
        }
        for (_, e) in set {
            self.expr(&row, e, At::Alone);
        }
        if let Some(p) = pick {
            self.keys(&row, &p.order);
        }
    }

    fn keys(&self, over: &Over<'_, 'a>, order: &'a [Sort]) {
        for s in order {
            if let Some(e) = &s.expr {
                self.expr(over, e, At::Alone);
            }
        }
    }

    /// Taken apart as [`Select::each_tree`] takes it, with no `..`: a field
    /// the select gains does not compile here until it is walked or named
    /// `_`.
    fn select(&self, s: &'a Select) {
        let Select {
            collection,
            filter,
            aggregate,
            computed,
            group,
            having,
            order,
            lookup,
            facets,
            // Values worked out once, compared with nothing.
            near: _,
            matcher: _,
            rerank: _,
            marks: _,
            // Names, counts and flags: no expression.
            project: _,
            limit: _,
            offset: _,
            count: _,
            fuse: _,
            require: _,
            flat: _,
        } = s;
        // A list that aggregates or a plain one, never both.
        let list = match aggregate.is_empty() {
            true => computed,
            false => aggregate,
        };
        self.level(collection, filter, list, group, having, order);
        for Facet {
            rest,
            field: _,
            top: _,
            ranges: _,
            disjunctive: _,
        } in facets
        {
            if let Some(Some(e)) = rest {
                self.expr(&Over::row(collection), e, At::Alone);
            }
        }
        let mut level = lookup.as_ref();
        while let Some(Lookup {
            collection,
            filter,
            aggregate,
            group,
            having,
            order,
            next,
            on: _,
            parent: _,
            project: _,
            limit: _,
            offset: _,
            required: _,
        }) = level
        {
            self.level(collection, filter, aggregate, group, having, order);
            level = next.as_deref();
        }
    }

    /// What a select and a `lookup` level both hold, by the fields of its
    /// own collection.
    fn level(
        &self,
        collection: &str,
        filter: &'a Option<Expr>,
        list: &'a [Column],
        group: &'a [Expr],
        having: &'a Option<Expr>,
        order: &'a [Sort],
    ) {
        let row = Over::row(collection);
        if let Some(f) = filter {
            self.expr(&row, f, At::Alone);
        }
        for c in list {
            self.expr(&row, &c.expr, At::Alone);
        }
        for g in group {
            self.expr(&row, g, At::Alone);
        }
        if having.is_none() && order.iter().all(|s| s.expr.is_none()) {
            return;
        }
        let named = Named::new(list, list.len());
        // Each once, however often it is named.
        let mut kinds = Vec::with_capacity(list.len());
        for c in list {
            kinds.push(self.kinds(&row, &c.expr));
        }
        let over = Over {
            list: Some((&named, &kinds)),
            ..row
        };
        if let Some(h) = having {
            self.expr(&over, h, At::Alone);
        }
        self.keys(&over, order)
    }

    /// `e`, or a part of it, where it finds no row by its types alone and an
    /// `or` above may go on by its other side ([`At::Either`]).
    ///
    /// A leaf is passed over where it stands: a `set` by its id holds
    /// nothing else, and a call each was a third of what it is asked. The
    /// rest stays out of line, or this is the recursion and a leaf its call.
    #[inline]
    fn expr(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> Option<&'a Expr> {
        match e {
            Expr::Field(_) | Expr::Lit(_) | Expr::Param(_) => None,
            e => self.under(over, e, at),
        }
    }

    /// Each comparison held to sides that may decide it by what they hold,
    /// and refused where their types do, alike for every row, but where it
    /// finds nothing beside another in an `or`. An `or` finds nothing where
    /// every side does, and is refused by its first; one a type is true of for
    /// every row, a `!=` or an order, is refused there too, and so is `like`,
    /// an error at the first row it meets.
    #[inline(never)]
    fn under(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> Option<&'a Expr> {
        let odd = match e {
            Expr::Cmp(_, a, b) if self.plain(over, a, b) => return None,
            Expr::And(a, b) | Expr::Or(a, b) => {
                let or = matches!(e, Expr::Or(..));
                let side = if or && at != At::Not { At::Either } else { at };
                let first = self.expr(over, a, side);
                if self.holds(a) == Some(or) {
                    return first.filter(|_| !or);
                }
                let then = self.expr(over, b, side);
                if or {
                    then.and(first)
                } else {
                    first.or(then)
                }
            }
            e => (!self.may(over, e, at)).then_some(e),
        };
        let lets_by = |odd: &&Expr| match odd {
            Expr::Cmp(op, ..) => *op == CmpOp::Eq,
            Expr::Call(..) => false,
            _ => true,
        };
        let let_by = odd.filter(|odd| at == At::Either && lets_by(odd));
        if let (Some(odd), None) = (odd, let_by) {
            self.refuse(over, odd);
        }
        // What a function is handed, or a sum is of, stands by itself, and so
        // do the conditions of a `case` and its values: one that finds nothing
        // goes on by the `else`, whatever that says.
        let below = match e {
            Expr::And(..) | Expr::Or(..) => return let_by,
            Expr::Call(..) | Expr::Arith(..) if at != At::Not => At::Alone,
            _ => At::Not,
        };
        // At a run of a condition, a `case` comes to the values its own choose.
        let case = matches!(e, Expr::Call(name, _) if name == "case");
        let (mut then, mut goes, mut done) = (false, None, false);
        e.each_child(&mut |c| {
            if !done && !(then && goes == Some(false)) {
                self.expr(over, c, below);
            }
            done |= then && goes == Some(true);
            if case && !then {
                goes = self.holds(c);
            }
            then = !then;
        });
        let_by
    }

    /// Whether `e` holds, at a run of a condition alone: `$s = '' or $s >
    /// now()`, `''` what an argument left out is, was refused its own default
    /// as a text that names no time. A statement is asked whole, before a row:
    /// `None`, as where working it out is an error, which its run says.
    fn holds(&self, _e: &Expr) -> Option<bool> {
        #[cfg(feature = "statements")]
        if let Some(holds) = self.holds {
            return holds(_e);
        }
        None
    }

    /// Whether `a` is a field and `b` a value of its own kind, as in nearly
    /// every comparison, let by for less than half of what the rest take.
    fn plain(&self, over: &Over<'_, 'a>, a: &Expr, b: &Expr) -> bool {
        let (Expr::Field(name), Some(v)) = (a, self.given(b)) else {
            return false;
        };
        self.met(ROW);
        self.field(over, name).map_or(0, of_type) & of_value(v) & PLAIN != 0
    }

    /// Whether the comparison `e` hangs on what a row holds, and not on the
    /// kinds of its sides alone. The values an `in` lists, and those of a list
    /// handed over that `has` looks into, are the `or` of their `=`: one that may
    /// be met is enough, or a list of none. Under a `not` each is asked, for one
    /// of another kind keeps no row out.
    fn may(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> bool {
        let one = matches!(at, At::Alone | At::Either);
        let (what, list) = match e {
            Expr::Cmp(op, a, b) => {
                return self.compared(over, a, b, matches!(op, CmpOp::Eq | CmpOp::Ne));
            }
            Expr::Like(..) => return self.texts(over, e),
            Expr::Call(name, _) if name == "like" || name == "ilike" => {
                return self.texts(over, e);
            }
            Expr::InSelect(_, sel) => {
                self.select(sel);
                return true;
            }
            Expr::In(a, items) => {
                // Its kinds once, however many it lists.
                let of = match self.given(a) {
                    Some(_) => 0,
                    None => self.kinds(over, a) & PLAIN,
                };
                for i in items {
                    let same = self.given(i).is_some_and(|v| of & of_value(v) != 0);
                    self.met(if same { ROW } else { 0 });
                    if (same || self.compared(over, a, i, true)) == one {
                        return one;
                    }
                }
                return !one || items.is_empty();
            }
            Expr::InParam(a, i) if self.defines() => {
                self.met(ROW);
                let list = self.declares(*i);
                let its = items_of(list);
                let of = self.kinds(over, a);
                return list & (LIST | VECTOR) == 0 || self.beside(a, of, e, its, true);
            }
            Expr::InParam(a, i) => (&**a, self.params.get(*i)),
            Expr::Has(a, b) => match self.given(a) {
                Some(list) => (&**b, Some(list)),
                None => {
                    self.met(ROW);
                    let (of, its) = (self.kinds(over, a), self.kinds(over, b));
                    let items = of >> ITEMS & OWN;
                    if of != 0 && items == 0 && its != 0 {
                        return self.odd(a, None);
                    }
                    return self.beside(a, items, b, its, true);
                }
            },
            _ => return true,
        };
        if self.given(what).is_some() {
            return true;
        }
        self.met(ROW);
        let of = self.kinds(over, what);
        let (into, list) = match (e, list) {
            (_, None | Some(Value::Null)) => return true,
            (Expr::Has(a, _), Some(Value::List(l))) => (&**a, l),
            // A list of numbers alone, which `has` finds nothing in, and what
            // is no list: `in` refuses it as it runs.
            (Expr::Has(a, _), _) => return self.odd(a, None),
            (_, Some(Value::List(l))) => (e, l),
            (_, Some(Value::Vector(v))) if !v.is_empty() => {
                return meet(of, NUMBER, true) || self.odd(what, Some(e));
            }
            _ => return true,
        };
        for v in list {
            let same = of & of_value(v) & PLAIN != 0;
            if (same || self.held(of, v, true, true)) == one {
                return one || self.odd(what, Some(into));
            }
        }
        !one || list.is_empty()
    }

    /// Notes what a refusal says: `side` can be nothing of what stands
    /// beside it, `other`, or is nothing its comparison takes.
    #[cold]
    #[inline(never)]
    fn odd(&self, side: &'a Expr, other: Option<&'a Expr>) -> bool {
        self.odd.set(Some((side, other)));
        false
    }

    /// Whether `a` beside `b` hangs on what a row holds: by order, or `equal`,
    /// by `=` and `!=`.
    fn compared(&self, over: &Over<'_, 'a>, a: &'a Expr, b: &'a Expr, equal: bool) -> bool {
        // A declared parameter is told beside the field, as a value is.
        let handed = |e: &Expr| matches!(e, Expr::Lit(_) | Expr::Param(_));
        let turned = self.given(a).is_some() || handed(a) && !handed(b);
        let (side, other) = if turned { (b, a) } else { (a, b) };
        // A statement's own two values are one answer whatever a row holds.
        if self.given(side).is_some() {
            return true;
        }
        self.met(ROW);
        let (of, its) = (self.kinds(over, side), self.kinds(over, other));
        self.beside(side, of, other, its, equal)
    }

    /// Whether `side`, of the kinds `of`, may be `other`, of the kinds `its`,
    /// or stand before it. Not where a value written or handed over is of none
    /// of the kinds the other side may be ([`Asked::held`]), nor where two
    /// sides read off a row, or worked out of what was handed over, can be of
    /// none in common ([`meet`]). A json path, of any, compares as it does. A
    /// definition's parameter is of the type it declares, a json one of any
    /// too, and a text a run hands it beside a time names one.
    fn beside(&self, side: &'a Expr, of: Kinds, other: &'a Expr, its: Kinds, equal: bool) -> bool {
        let held = match self.given(other) {
            Some(v) => self.held(of, v, equal, matches!(other, Expr::Param(_))),
            None if self.defines() => self.takes((side, of), (other, its), equal),
            None => meet(of, its, equal),
        };
        if !held {
            return self.odd(side, Some(other));
        }
        if !self.defines() {
            return true;
        }
        for (time, of, text, its) in [(side, of, other, its), (other, its, side, of)] {
            let (Expr::Param(i) | Expr::InParam(_, i)) = text else {
                continue;
            };
            if its & TEXT == 0 || of & TIME == 0 || of & (TEXT | BYTES) != 0 {
                continue;
            }
            self.met(HANDED);
            let named = match self.params.get(*i) {
                Some(Value::List(l)) => l.iter().all(|v| self.named_time(v)),
                v => v.is_none_or(|v| self.named_time(v)),
            };
            if !named {
                return self.odd(time, Some(text));
            }
        }
        true
    }

    /// [`meet`] in a definition, where a side may be a list it declares: of
    /// items of a kind the other side's never are, it is no row's whatever a call
    /// hands over, but for an empty one, which nobody declares it for. How long
    /// it is and what it holds, the call is asked.
    fn takes(&self, (a, of): (&Expr, Kinds), (b, its): (&Expr, Kinds), equal: bool) -> bool {
        let (field, i, list) = match (a, b) {
            (_, Expr::Param(i) | Expr::InParam(_, i)) => (of, *i, its),
            (Expr::Param(i), _) => (its, *i, of),
            _ => return meet(of, its, equal),
        };
        let (beside, items) = (items_of(field), items_of(list));
        let lists = field & (LIST | VECTOR | BYTES);
        if list & LIST == 0 || lists == 0 || field & WRITTEN == WRITTEN {
            return meet(of, its, equal);
        }
        self.met(HANDED);
        // A vector's numbers and bytes are read of a list of numbers alone, and
        // bytes of whole ones.
        let floats = |ty: &DataType| matches!(ty, DataType::List(t) if **t == DataType::Float);
        if lists & LIST == 0 && items == TIME
            || lists == BYTES && self.declared(i).is_some_and(floats)
        {
            return false;
        }
        let beside = beside | if lists & BYTES != 0 { NUMBER } else { 0 };
        meet(beside, items, true) && !apart(field, list, equal)
    }

    /// Whether `v` names a time, or is no text.
    fn named_time(&self, v: &'a Value) -> bool {
        if v.as_text().is_none_or(|t| crate::time::parse(t).is_ok()) {
            return true;
        }
        self.met(SOON);
        self.value.set(Some(v));
        false
    }

    /// Whether each side of a `~` or a `like` may be a text, or one is a null,
    /// which is none and finds nothing.
    fn texts(&self, over: &Over<'_, 'a>, e: &'a Expr) -> bool {
        let (mut odd, mut null) = (None, false);
        let mut own = matches!(e, Expr::Like(..));
        e.each_child(&mut |c| {
            match self.given(c) {
                Some(v) => null |= v.is_null(),
                None => {
                    own = false;
                    self.met(ROW);
                }
            }
            let of = self.kinds(over, c);
            if of != 0 && of & TEXT == 0 && !self.unread(of) {
                odd = odd.or(Some(c));
            }
        });
        match odd {
            Some(c) if !null && !own => self.odd(c, None),
            _ => true,
        }
    }

    /// Whether what is of the kinds `of` may be the value `v`, or stand before
    /// it: [`meet`], and by what it holds, a text beside a time naming one and
    /// a list one the other side may be ([`Asked::list`]). `handed` over, that
    /// hangs on the value.
    fn held(&self, of: Kinds, v: &'a Value, equal: bool, handed: bool) -> bool {
        // What a json field holds may be any value, however deep it nests.
        if of & WRITTEN == WRITTEN {
            return true;
        }
        let held = match v {
            Value::Text(_) if of & (TEXT | BYTES) == 0 && of & TIME != 0 => {
                self.met(if handed { HANDED } else { 0 });
                return equal && self.unread(of) || self.named_time(v);
            }
            Value::Vector(_) | Value::List(_) if of & (LIST | VECTOR | BYTES) != 0 => {
                match self.list(of, v, equal, handed) {
                    Some(held) => held,
                    None => return false,
                }
            }
            v => meet(of, of_value(v), equal),
        };
        if !held {
            self.value.set(Some(v));
        }
        held
    }

    /// Whether the list `v` may be one of the kinds `of`, or stand before it:
    /// beside bytes one of theirs, and beside a list one of its length, where
    /// its type says one, whose items may each be equal to its; `None` where
    /// one may not. By order it goes as far as the first.
    fn list(&self, of: Kinds, v: &'a Value, equal: bool, handed: bool) -> Option<bool> {
        let bytes = of & (LIST | VECTOR) == 0;
        let long = of >> LONG;
        if handed && (bytes || equal && long != 0) {
            self.met(HANDED);
        }
        if bytes {
            let bytes = v.clone().key_as(&DataType::Bytes);
            return Some(matches!(bytes, Some(Value::Bytes(_))));
        }
        let n = match v {
            Value::List(l) => l.len(),
            Value::Vector(f) => f.len(),
            _ => 0,
        };
        if equal && long != 0 && long != n as Kinds {
            return Some(false);
        }
        let asked = if equal { n } else { n.min(1) };
        match v {
            Value::List(l) => {
                let mut items = l.iter().take(asked);
                let held = items.all(|v| self.held(items_of(of), v, true, handed));
                // A vector is compared with numbers alone, by order too.
                held.then(|| of & LIST != 0 || compared_vector(v).is_some())
            }
            _ => Some(asked == 0 || meet(items_of(of), NUMBER, true)),
        }
    }

    /// The value `e` is, a literal or a parameter: none in a definition for
    /// a parameter, which is a side of the type declared.
    fn given<'e>(&self, e: &'e Expr) -> Option<&'e Value>
    where
        'a: 'e,
    {
        match e {
            Expr::Param(_) if self.defines() => None,
            e => self.value(e),
        }
    }

    /// What a literal or a parameter holds: nothing, for one no one handed
    /// over, which is refused as the statement runs.
    fn value<'e>(&self, e: &'e Expr) -> Option<&'e Value>
    where
        'a: 'e,
    {
        match e {
            Expr::Lit(v) => Some(v),
            Expr::Param(i) => Some(self.params.get(*i).unwrap_or(&Value::Null)),
            _ => None,
        }
    }

    /// The type `name` is declared with, a path's field's where it is json.
    fn field(&self, over: &Over<'_, 'a>, name: &str) -> Option<&'a DataType> {
        let name = (over.rows.iter())
            .find_map(|r| name.strip_prefix(r))
            .unwrap_or(name);
        if name == "id" {
            return Some(&DataType::Int);
        }
        let schema = over.schema.get().unwrap_or_else(|| {
            let schema = (self.of)(over.collection);
            over.schema.set(Some(schema));
            schema
        })?;
        let json = || (schema.field(split_path(name)?.0)).filter(|f| f.ty == DataType::Json);
        schema.field(name).or_else(json).map(|f| &f.ty)
    }

    /// The kinds the values `e` answers may be of, a null's none: all where
    /// nothing tells, and none where it answers nothing but a null or an
    /// error, which is the run's to say. A leaf is read where it stands, as
    /// [`Self::expr`] passes one over.
    #[inline]
    fn kinds(&self, over: &Over<'_, 'a>, e: &Expr) -> Kinds {
        match e {
            Expr::Field(name) => {
                let field = self.field(over, name).map(of_type);
                let column = over.list.and_then(|(l, k)| k.get(l.at(name)?).copied());
                match (field, column) {
                    (None, None) => ANY,
                    // A column under the name of a field it is not may be
                    // either in a `having`, by the group's keys.
                    (f, c) => f.unwrap_or(0) | c.unwrap_or(0),
                }
            }
            Expr::Param(i) if self.defines() => self.declares(*i),
            Expr::Lit(_) | Expr::Param(_) => self.value(e).map_or(ANY, of_value),
            e => self.made(over, e),
        }
    }

    /// [`Self::kinds`] of what is worked out of others.
    fn made(&self, over: &Over<'_, 'a>, e: &Expr) -> Kinds {
        match e {
            Expr::Arith(op, a, b) => worked(*op, self.kinds(over, a), self.kinds(over, b)),
            Expr::Call(name, args) => {
                let mut rows = ANSWERS.iter();
                let answers = rows.find(|(n, _)| **n == **name);
                let answers = answers.map_or(ANY, |(_, k)| Kinds::from(*k));
                if answers & OWN < FIRST {
                    return answers;
                }
                let mut of = 0;
                for (i, a) in args.iter().enumerate() {
                    let one = match answers {
                        FIRST | CLOCK => i == 0,
                        THENS => i % 2 == 1 || i + 1 == args.len(),
                        _ => true,
                    };
                    if one {
                        // Of any length: two of them may be of two.
                        of |= self.kinds(over, a) & ((1 << LONG) - 1);
                    }
                    if answers == HELD && self.given(a).is_some_and(|v| !v.is_null()) {
                        break;
                    }
                }
                match answers {
                    CLOCK if of != ANY => of & (NUMBER | TIME),
                    _ => of,
                }
            }
            // A condition.
            _ => BOOL,
        }
    }

    /// The comparison `e` refused, the first of a statement's.
    #[cold]
    #[inline(never)]
    fn refuse(&self, over: &Over<'_, 'a>, e: &'a Expr) {
        let no = self.no.take().unwrap_or_else(|| self.refused(over, e));
        self.no.set(Some(no));
    }

    /// The comparison `e`, refused by the kinds of its two sides: of an `in`,
    /// and of a list, by the first value that is of another.
    fn refused(&self, over: &Over<'_, 'a>, e: &'a Expr) -> Error {
        // What is odd of it, noted anew: another was met since.
        self.met.set(0);
        self.value.set(None);
        self.may(over, e, At::Not);
        let mut out = String::new();
        let op = match e {
            Expr::Cmp(op, ..) => match op {
                CmpOp::Eq => "=",
                CmpOp::Ne => "!=",
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
            },
            Expr::Has(..) => "has",
            Expr::Like(..) => "~",
            Expr::Call(name, _) => name,
            _ => "=",
        };
        let (side, other) = self.odd.get().unwrap_or((e, None));
        let value = self.value.get();
        if let (Some(Value::Text(t)), true) = (value, self.met.get() & SOON != 0) {
            out.push('`');
            out.push_str(&cut(t));
            out.push_str("` names no time: ");
            self.quoted(side, true, &mut out);
            out.push_str(
                " is compared with an ISO time, `2026-12-25T07:00:00Z`, or epoch milliseconds",
            );
            return Error::Query(out);
        }
        self.quoted(side, self.given(side).is_none(), &mut out);
        out.push_str(" is ");
        self.kind(over, side, &mut out);
        if let Some(other) = other {
            out.push_str(", and ");
            // One of those a list holds.
            let one = value.filter(|v| {
                let own = self.given(other);
                !own.is_some_and(|own| std::ptr::eq(own, *v))
            });
            if let Some(v) = one {
                said(v, &mut out);
                out.push_str(" in ");
            }
            let row = !matches!(other, Expr::Lit(_) | Expr::Param(_) | Expr::InParam(..));
            self.quoted(other, row, &mut out);
            out.push_str(" is ");
            match one {
                Some(v) => out.push_str(v.type_name()),
                None => self.kind(over, other, &mut out),
            }
        }
        out.push_str(match (other, op) {
            (Some(_), _) => ": `",
            (_, "has") => ", not a list: `",
            _ => ", not a text: `",
        });
        out.push_str(op);
        out.push_str(match other {
            Some(other) if self.by_rows(over, e, side, other) => {
                "` between them goes by their kinds, not by what they hold"
            }
            Some(_) => "` between them holds for every row or for none",
            None => "` finds nothing",
        });
        // A list of numbers alone is read as a vector.
        if let (Expr::Has(a, b), Some(Value::Vector(_))) = (e, self.given(side)) {
            out.push_str("; write `");
            self.said(b, &mut out);
            out.push_str(" in ");
            self.said(a, &mut out);
            out.push('`');
        }
        Error::Query(out)
    }

    /// Whether `e`, refused, may hold for one row and not for another: an order
    /// goes by kind, and one row's list is empty, before any, where another's is
    /// not, or what is of several kinds is of one below the other side's here and
    /// of one above it there.
    fn by_rows(&self, over: &Over<'_, 'a>, e: &Expr, a: &Expr, b: &Expr) -> bool {
        let (a, b) = (self.kinds(over, a) & OWN, self.kinds(over, b) & OWN);
        let several = |k: Kinds| !k.is_power_of_two();
        let lists = LIST | VECTOR;
        matches!(e, Expr::Cmp(op, ..) if !matches!(op, CmpOp::Eq | CmpOp::Ne))
            && (a & lists != 0 && b & lists != 0 || several(a) || several(b))
    }

    /// `e` as [`Self::said`] says it, or as `code` is.
    fn quoted(&self, e: &Expr, code: bool, out: &mut String) {
        let code = if code { "`" } else { "" };
        out.push_str(code);
        self.said(e, out);
        out.push_str(code);
    }

    /// What `e` is said to be: a field's and a value's type as it is
    /// declared, or the kinds an expression may be of.
    fn kind(&self, over: &Over<'_, 'a>, e: &Expr, out: &mut String) {
        let of = self.kinds(over, e);
        let ty = match e {
            Expr::Field(name) => self.field(over, name).filter(|ty| of_type(ty) == of),
            Expr::Param(i) | Expr::InParam(_, i) => self.declared(*i),
            _ => None,
        };
        let value = match e {
            Expr::InParam(_, i) => self.params.get(*i),
            e => self.value(e),
        };
        match (ty, value) {
            (Some(ty), _) => out.push_str(&ty.name()),
            (None, Some(v)) => out.push_str(v.type_name()),
            _ => {
                let mut or = "";
                for (i, k) in CALLED.iter().enumerate() {
                    if of >> i & 1 == 1 {
                        out.push_str(or);
                        out.push_str(k);
                        or = " or ";
                    }
                }
            }
        }
    }

    /// `e` as a refusal names it: a field and a parameter by their names, a
    /// literal as it is written, a call by its function, and what is worked
    /// out of them by its own two sides.
    fn said(&self, e: &Expr, out: &mut String) {
        match e {
            Expr::Field(name) => out.push_str(name),
            Expr::Param(i) | Expr::InParam(_, i) => out.push_str(&(self.named)(*i)),
            Expr::Lit(v) => said(v, out),
            // `-a`, as the parser reads it. Matched: `==` between two whole
            // expressions is 4 KB of the browser module, asked nowhere else.
            Expr::Arith(ArithOp::Mul, minus, b) if matches!(**minus, Expr::Lit(Value::Int(-1))) => {
                out.push('-');
                self.said_in(b, out);
            }
            Expr::Arith(op, a, b) => {
                self.said_in(a, out);
                out.push(' ');
                out.push_str(op.symbol());
                out.push(' ');
                self.said_in(b, out);
            }
            Expr::Call(name, _) if name == "case" => out.push_str("case ... end"),
            Expr::Call(name, _) => {
                out.push_str(name);
                out.push_str("(...)");
            }
            _ => out.push_str("(...)"),
        }
    }

    /// A side of an operation, one that is an operation too as `(...)`.
    fn said_in(&self, e: &Expr, out: &mut String) {
        match e {
            Expr::Arith(..) => out.push_str("(...)"),
            e => self.said(e, out),
        }
    }
}

/// A value as a refusal names it, as it is written.
fn said(v: &Value, out: &mut String) {
    match v {
        Value::Text(t) => {
            out.push('\'');
            out.push_str(&cut(t));
            out.push('\'');
        }
        v => out.push_str(&cut(&crate::json::to_string(v))),
    }
}

/// The kinds a field of the type `ty` holds.
fn of_type(ty: &DataType) -> Kinds {
    match ty {
        DataType::Bool => BOOL,
        DataType::Int | DataType::Float => NUMBER,
        DataType::Timestamp => TIME,
        DataType::Text => TEXT,
        DataType::Bytes => BYTES,
        DataType::Vector(n, _) => VECTOR | (*n as Kinds) << LONG,
        DataType::Sparse(_) => SPARSE,
        DataType::List(t) => LIST | (of_type(t) & OWN) << ITEMS,
        // A longitude and a latitude.
        DataType::Geo => LIST | NUMBER << ITEMS | 2 << LONG,
        DataType::Json => JSON,
    }
}

/// The kind `v` is of, a null's none.
fn of_value(v: &Value) -> Kinds {
    match v {
        Value::Null => 0,
        Value::Bool(_) => BOOL,
        Value::Int(_) | Value::Float(_) => NUMBER,
        Value::Timestamp(_) => TIME,
        Value::Text(_) => TEXT,
        Value::Bytes(_) => BYTES,
        Value::Vector(_) => VECTOR,
        // Of what it holds, asked one by one ([`Asked::list`]).
        Value::List(_) => LIST | OWN << ITEMS,
        Value::Sparse(..) => SPARSE,
        Value::Object(_) => OBJECT,
    }
}

/// The kinds of the items of a list of the kinds `of`: a vector's are numbers.
fn items_of(of: Kinds) -> Kinds {
    of >> ITEMS & OWN | if of & VECTOR != 0 { NUMBER } else { 0 }
}

/// The kinds of `l op r` ([`crate::query::arith`]), sides of the kinds `l`
/// and `r`: none of two it refuses, and any where a side may be, a name no
/// field has among them, which is told so as the statement runs.
fn worked(op: ArithOp, l: Kinds, r: Kinds) -> Kinds {
    if l == ANY || r == ANY {
        return ANY;
    }
    let of = |a, b, k| match l & a != 0 && r & b != 0 {
        true => k,
        false => 0,
    };
    of(NUMBER, NUMBER, NUMBER)
        | match op {
            ArithOp::Add => of(TIME, NUMBER, TIME) | of(NUMBER, TIME, TIME) | of(TEXT, TEXT, TEXT),
            ArithOp::Sub => of(TIME, NUMBER, TIME) | of(TIME, TIME, NUMBER),
            ArithOp::Mul | ArithOp::Div => 0,
        }
}

/// The kinds that are each compared with the next by what both hold, not by
/// their kinds alone (`Value::cmp_read`), in the order of their bits: a number
/// beside a time by their values, a time beside a text, read as the time it
/// names, a text beside bytes by their bytes, and bytes beside a list, the
/// numbers JSON writes them as -- and beside a vector's, two bits on. The
/// numbers are one kind here; a bool, a sparse vector and an object are
/// compared so beside their own alone, and a list column beside a vector one
/// by their kinds.
const NEXT: Kinds = NUMBER | TIME | TEXT | BYTES | LIST;

/// Whether a value of the kinds `l` may be compared with one of `r` by what
/// they hold: any, where either is but a null or an error, and, to be `equal`,
/// no two vectors of two lengths.
fn meet(l: Kinds, r: Kinds, equal: bool) -> bool {
    let of = l & NEXT;
    let with = l | (of << 1 | of >> 1) & NEXT | (l & BYTES) << 2 | (l & VECTOR) >> 2;
    l == 0 || r == 0 || with & r & OWN != 0 && !apart(l, r, equal)
}

/// Whether two of the kinds `l` and `r` are to be `equal` and are of two lengths.
fn apart(l: Kinds, r: Kinds, equal: bool) -> bool {
    let (m, n) = (l >> LONG, r >> LONG);
    equal && m != 0 && n != 0 && m != n
}

/// A text as a refusal names it: the first 40 characters of a longer one.
fn cut(t: &str) -> String {
    match t.char_indices().nth(40) {
        Some((at, _)) => format!("{}...", t.get(..at).unwrap_or_default()),
        None => t.to_string(),
    }
}

#[cfg(all(test, feature = "statements"))]
mod tests {
    use super::*;

    /// What a call asks its `check` again is what it may be refused for: a
    /// comparison its types refuse, and a text beside a time. Of the rest
    /// its types answered as its text was read, and a call pays nothing.
    #[test]
    fn a_condition_is_asked_at_a_run_where_a_value_may_be_refused() {
        let cmp = |op, a: Expr, b: Expr| Expr::Cmp(op, Box::new(a), Box::new(b));
        let lit = |v: Value| Expr::Lit(v);
        let now = || Expr::Call("now".into(), Vec::new());
        let text = || Value::Text("2026-01-01".into());
        let (n, s, at, j) = (
            Expr::Param(0),
            Expr::Param(1),
            Expr::Param(2),
            Expr::Param(3),
        );
        let types = [
            DataType::Int,
            DataType::Text,
            DataType::Timestamp,
            DataType::Json,
        ];
        let asks = |e: &Expr| condition_asks(e, &|i| types.get(i));
        for (e, asked) in [
            (cmp(CmpOp::Gt, n.clone(), lit(Value::Int(0))), false),
            (cmp(CmpOp::Ne, n.clone(), lit(text())), true),
            (cmp(CmpOp::Eq, n.clone(), lit(text())), true),
            (cmp(CmpOp::Eq, n.clone(), lit(Value::Int(1))), false),
            (cmp(CmpOp::Eq, s.clone(), now()), true),
            (cmp(CmpOp::Lt, n.clone(), lit(text())), true),
            (cmp(CmpOp::Lt, s.clone(), lit(text())), false),
            (cmp(CmpOp::Lt, s.clone(), now()), true),
            (cmp(CmpOp::Ge, at.clone(), s.clone()), true),
            (cmp(CmpOp::Ge, at.clone(), now()), false),
            (cmp(CmpOp::Ge, n.clone(), at.clone()), false),
            (cmp(CmpOp::Gt, j.clone(), lit(Value::Int(5))), false),
            (cmp(CmpOp::Gt, j.clone(), s.clone()), false),
            (cmp(CmpOp::Gt, j.clone(), now()), true),
            (cmp(CmpOp::Lt, now(), lit(Value::Text("soon".into()))), true),
        ] {
            assert_eq!(asks(&e), asked, "{e:?}");
            let and = |a, b| Expr::And(Box::new(a), Box::new(b));
            let held = cmp(CmpOp::Eq, n.clone(), n.clone());
            assert_eq!(asks(&and(held, e.clone())), asked, "{e:?} beside another");
        }
    }
}
