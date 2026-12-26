//! A comparison by order -- `<`, `<=`, `>`, `>=`, `between`'s two -- of a
//! typed field, or of what is worked out of one, with what is never of its
//! kind, refused before a row is read (docs/design/indexes.md#between-kinds).
//!
//! Two kinds order by kind (`Value::cmp_value`), every number below every
//! text: what a json field's values need, and what no one means of a typed
//! field, whose every row is then on one side of the value. `del docs where
//! a < $1` handed `"5"`, as a form sends it, took every row of an int `a`,
//! and `at < "yesterday"` every row holding a time.

use super::Database;
use crate::error::{Error, Result};
#[cfg(feature = "statements")]
use crate::query::{eval, truthy, EvalCtx, RowAccess};
use crate::query::{ArithOp, CmpOp, Column, Expr, Facet, Lookup, Named, Select, Sort, Statement};
use crate::schema::{split_path, Schema};
use crate::value::{DataType, Value};
use std::cell::Cell;

impl Database {
    /// Each comparison by order in `stmt` held to sides that may be of one
    /// kind ([`Asked::ordered`]), over no rows too. `=`, `!=` and `in` find a
    /// value of another kind equal to none, which is an answer, and are asked
    /// nothing.
    ///
    /// Each way a statement comes in asks it, of the statement as its writer
    /// sent it, under the lock it then runs under; the engine's own entries
    /// stay below it. A token's rules are joined to a statement as literals
    /// that hold a claim to its kind by the very order between kinds
    /// (`fennec_http::access`), and the scan and every index still answer
    /// alike between kinds, as a json field's values are met.
    pub fn kinds_held(&self, stmt: &Statement, params: &[Value]) -> Result<()> {
        self.kinds_named(stmt, params, &placed, None)
    }

    /// [`Self::kinds_held`], each parameter called what `named` calls it: a
    /// definition's are its arguments and its claims, `declared` the type of
    /// each as it is defined ([`Asked::declared`]).
    pub(super) fn kinds_named(
        &self,
        stmt: &Statement,
        params: &[Value],
        named: &dyn Fn(usize) -> String,
        declared: Option<Declared>,
    ) -> Result<()> {
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let asked = Asked {
            of: &of,
            params,
            named,
            declared,
            met: Cell::new(false),
        };
        asked.statement(stmt)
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
        let asked = Asked {
            of: &of,
            params: &[],
            named: &placed,
            declared: None,
            met: Cell::new(false),
        };
        let rows: &[&str] = &["new.", "old."];
        let row = Over::row(&b.collection);
        asked.expr(&Over { rows, ..row }, e)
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
/// condition comes to it ([`Asked::reached`]).
#[cfg(feature = "statements")]
pub(super) fn condition_held(
    e: &Expr,
    run: Option<Run>,
    named: &dyn Fn(usize) -> String,
    declared: Declared,
) -> Result<()> {
    let asked = Asked {
        of: &|_| None,
        params: run.as_ref().map_or(&[], |(_, ctx)| ctx.params),
        named,
        declared: Some(declared),
        met: Cell::new(false),
    };
    match run {
        Some((row, ctx)) => asked.reached(e, row, ctx),
        None => asked.expr(&Over::row(""), e),
    }
}

/// Whether [`condition_held`] may refuse `e` at a run of its definition:
/// where its types do already, a definition stored before they were asked,
/// or where a text a run hands it stands beside a time. Of any other its
/// types answer for every run.
#[cfg(feature = "statements")]
pub(super) fn condition_asks(e: &Expr, declared: Declared) -> bool {
    let asked = Asked {
        of: &|_| None,
        params: &[],
        named: &placed,
        declared: Some(declared),
        met: Cell::new(false),
    };
    asked.expr(&Over::row(""), e).is_err() || asked.met.get()
}

/// [`Database::kinds_held`] of a condition alone over a collection of
/// `schema`, no database at hand: an importer's `--where`.
pub fn kinds_held_over(schema: &Schema, filter: &Expr) -> Result<()> {
    let asked = Asked {
        of: &|c| (c == schema.name).then_some(schema),
        params: &[],
        named: &placed,
        declared: None,
        met: Cell::new(false),
    };
    asked.expr(&Over::row(&schema.name), filter)
}

/// Whether `stmt` compares anything with a value by order, and so has what
/// [`Database::kinds_held`] asks, whatever its parameters hold: what a
/// caller about to change the statement keeps it for, as it was sent. Nearly
/// none does.
pub fn compares_kinds(stmt: &Statement) -> bool {
    let asked = Asked {
        of: &|_| None,
        params: &[],
        named: &placed,
        declared: None,
        met: Cell::new(false),
    };
    asked.statement(stmt).is_err() || asked.met.get()
}

/// `$1`, as a statement's text names its first parameter.
fn placed(i: usize) -> String {
    format!("${}", i.saturating_add(1))
}

/// The kinds a value may be of, a bit each, in the order they have: a time
/// is a number, and apart here for the text beside it, which must name one.
const BOOL: u8 = 1;
const NUMBER: u8 = 2;
const TIME: u8 = 4;
const TEXT: u8 = 8;
const BYTES: u8 = 16;
const LIST: u8 = 32;
const OBJECT: u8 = 64;
/// What a json field and a path into one hold: any but a time and bytes,
/// which JSON has none of.
const JSON: u8 = BOOL | NUMBER | TEXT | LIST | OBJECT;
/// What nothing tells the kind of.
const ANY: u8 = JSON | TIME | BYTES;

/// What a refusal calls each kind, its bit's place here.
const CALLED: [&str; 7] = [
    "a bool",
    "a number",
    "a time",
    "a text",
    "bytes",
    "a list",
    "an object",
];

/// Past every kind: what a function answers is of its arguments' kinds, the
/// first's here, a `first(e by k)`'s among them.
const FIRST: u8 = 128;
/// The first argument's, a time or epoch milliseconds: `bucket` refuses any
/// other.
const CLOCK: u8 = 129;
/// Each argument's up to one that holds a value, which is then the answer.
const HELD: u8 = 130;
/// Each argument's.
const EACH: u8 = 131;
/// A `case`'s `then`s and its `else`: every second argument and the last.
const THENS: u8 = 132;

/// What each function answers: one kind whatever it is given, or its
/// arguments' ([`FIRST`] and those after it). One not here may answer any,
/// and is asked nothing.
const ANSWERS: [(&str, u8); 32] = [
    ("count", NUMBER),
    ("approx_count_distinct", NUMBER),
    ("sum", NUMBER),
    ("avg", NUMBER),
    ("len", NUMBER),
    ("distance", NUMBER),
    ("cosine", NUMBER),
    ("l2", NUMBER),
    ("dot", NUMBER),
    ("norm", NUMBER),
    ("hll_estimate", NUMBER),
    ("now", TIME),
    ("slot", TIME),
    ("timestamp", TIME),
    ("within", BOOL),
    ("like", BOOL),
    ("ilike", BOOL),
    ("expired", BOOL),
    ("hll_accumulate", BYTES),
    ("hll_combine", BYTES),
    ("normalize", LIST),
    ("min", FIRST),
    ("max", FIRST),
    ("first", FIRST),
    ("last", FIRST),
    ("lower", FIRST),
    ("upper", FIRST),
    ("bucket", CLOCK),
    ("coalesce", HELD),
    ("greatest", EACH),
    ("least", EACH),
    ("case", THENS),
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
    /// Whether a value was compared by order ([`compares_kinds`]); of a
    /// definition's own, whether one was whose answer hangs on what a run
    /// hands it ([`condition_asks`]).
    met: Cell<bool>,
}

/// What an expression's names are read as.
#[derive(Clone, Copy)]
struct Over<'o> {
    /// The collection whose fields they are.
    collection: &'o str,
    /// The list whose columns a `having` and an `order` name too, and the
    /// kinds of each.
    list: Option<(&'o Named<'o>, &'o [u8])>,
    /// What a field's name may stand after: `new.` in an upsert's values,
    /// `old.` too in a binding's condition.
    rows: &'o [&'o str],
}

impl<'o> Over<'o> {
    fn row(collection: &'o str) -> Over<'o> {
        Over {
            collection,
            list: None,
            rows: &[],
        }
    }
}

impl<'a, 't> Asked<'a, 't> {
    /// [`Asked::declared`], which a build without named statements is never
    /// told, and holds none of the code of.
    fn defines(&self) -> bool {
        cfg!(feature = "statements") && self.declared.is_some()
    }

    /// The type a definition gives the parameter at `i`.
    fn declares(&self, i: usize) -> Option<&'t DataType> {
        self.declared.and_then(|of| of(i))
    }

    fn statement(&self, stmt: &Statement) -> Result<()> {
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
                        self.expr(&Over::row(collection), e)?;
                    }
                }
                match else_set {
                    Some(set) => (collection, set, &None, &None),
                    None => return Ok(()),
                }
            }
            _ => return Ok(()),
        };
        let row = Over::row(collection);
        if let Some(f) = filter {
            self.expr(&row, f)?;
        }
        let rows: &[&str] = match stmt {
            Statement::Put { .. } => &["new."],
            _ => &[],
        };
        for (_, e) in set {
            self.expr(&Over { rows, ..row }, e)?;
        }
        if let Some(p) = pick {
            self.keys(&row, &p.order)?;
        }
        Ok(())
    }

    fn keys(&self, over: &Over, order: &[Sort]) -> Result<()> {
        for s in order {
            if let Some(e) = &s.expr {
                self.expr(over, e)?;
            }
        }
        Ok(())
    }

    /// Taken apart as [`Select::each_tree`] takes it, with no `..`: a field
    /// the select gains does not compile here until it is walked or named
    /// `_`.
    fn select(&self, s: &Select) -> Result<()> {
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
        self.level(collection, filter, list, group, having, order)?;
        for Facet {
            rest,
            field: _,
            top: _,
            ranges: _,
            disjunctive: _,
        } in facets
        {
            if let Some(Some(e)) = rest {
                self.expr(&Over::row(collection), e)?;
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
            self.level(collection, filter, aggregate, group, having, order)?;
            level = next.as_deref();
        }
        Ok(())
    }

    /// What a select and a `lookup` level both hold, by the fields of its
    /// own collection.
    fn level(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        list: &[Column],
        group: &[Expr],
        having: &Option<Expr>,
        order: &[Sort],
    ) -> Result<()> {
        let row = Over::row(collection);
        if let Some(f) = filter {
            self.expr(&row, f)?;
        }
        for c in list {
            self.expr(&row, &c.expr)?;
        }
        for g in group {
            self.expr(&row, g)?;
        }
        if having.is_none() && order.iter().all(|s| s.expr.is_none()) {
            return Ok(());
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
            self.expr(&over, h)?;
        }
        self.keys(&over, order)
    }

    /// A leaf is passed over where it stands: a `set` by its id holds
    /// nothing else, and a call each was a third of what it is asked. The
    /// rest stays out of line, or this is the recursion and a leaf its call.
    #[inline]
    fn expr(&self, over: &Over, e: &Expr) -> Result<()> {
        match e {
            Expr::Field(_) | Expr::Lit(_) | Expr::Param(_) => Ok(()),
            e => self.under(over, e),
        }
    }

    #[inline(never)]
    fn under(&self, over: &Over, e: &Expr) -> Result<()> {
        match e {
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.expr(over, a)?;
                return self.expr(over, b);
            }
            Expr::Cmp(op, a, b) => {
                if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
                    self.ordered(over, *op, a, b)?;
                }
                self.expr(over, a)?;
                return self.expr(over, b);
            }
            Expr::InSelect(_, sel) => self.select(sel)?,
            _ => {}
        }
        let mut held = Ok(());
        e.each_child(&mut |c| {
            if held.is_ok() {
                held = self.expr(over, c);
            }
        });
        held
    }

    /// [`Self::expr`] of a condition alone, as [`eval`] works it out: what
    /// stands before a comparison in an `or`, an `and` or a `case` decides
    /// whether it is asked. `$s = '' or $s > now()`, `''` what an argument left
    /// out is, was refused its own default as a text that names no time. A
    /// body's filter is asked whole, before a row.
    #[cfg(feature = "statements")]
    fn reached(&self, e: &Expr, row: &mut dyn RowAccess, ctx: &EvalCtx) -> Result<()> {
        match e {
            Expr::And(a, b) | Expr::Or(a, b) => {
                self.reached(a, row, ctx)?;
                return match truthy(&eval(a, row, ctx)?) == matches!(e, Expr::And(..)) {
                    true => self.reached(b, row, ctx),
                    false => Ok(()),
                };
            }
            Expr::Call(name, args) if name == "case" => {
                let (pairs, rest) = args.as_chunks::<2>();
                for [c, v] in pairs {
                    self.reached(c, row, ctx)?;
                    if truthy(&eval(c, row, ctx)?) {
                        return self.reached(v, row, ctx);
                    }
                }
                return rest.iter().try_for_each(|e| self.reached(e, row, ctx));
            }
            Expr::Cmp(op, a, b) if !matches!(op, CmpOp::Eq | CmpOp::Ne) => {
                self.ordered(&Over::row(""), *op, a, b)?;
            }
            _ => {}
        }
        let mut held = Ok(());
        e.each_child(&mut |c| {
            if held.is_ok() {
                held = self.reached(c, row, ctx);
            }
        });
        held
    }

    /// `a op b` by order, held to sides that are of one kind: refused where
    /// a value written or handed over is of none of the kinds the other side
    /// may be ([`beside`]), and where two sides read off a row, or worked out
    /// of what was handed over, can be of none in common ([`meet`]). A json
    /// path, of any, orders as it does. A definition's parameter is of the
    /// type it declares, a json one of any too, and a text a run hands it
    /// beside a time names one.
    fn ordered(&self, over: &Over, op: CmpOp, a: &Expr, b: &Expr) -> Result<()> {
        // A declared parameter is told beside the field, as a value is.
        let handed = |e: &Expr| matches!(e, Expr::Lit(_) | Expr::Param(_));
        let (side, other) = match (self.given(a), self.given(b)) {
            (Some(_), Some(_)) => return Ok(()),
            (Some(_), None) => (b, a),
            _ if handed(a) && !handed(b) => (b, a),
            _ => (a, b),
        };
        if !self.defines() {
            self.met.set(true);
        }
        let of = self.kinds(over, side);
        let held = match self.given(other) {
            Some(v) => beside(of, v),
            None => meet(of, self.kinds(over, other)),
        };
        if !held {
            return Err(self.refused(over, op, side, other));
        }
        if self.defines() {
            let its = self.kinds(over, other);
            for (time, of, text, its) in [(side, of, other, its), (other, its, side, of)] {
                let handed = matches!(text, Expr::Param(_)) && its & TEXT != 0;
                if !handed || of & TIME == 0 || of & (TEXT | BYTES) != 0 {
                    continue;
                }
                self.met.set(true);
                let v = self.value(text).filter(|v| v.as_text().is_some());
                if v.is_some_and(|v| !beside(of, v)) {
                    return Err(self.refused(over, op, time, text));
                }
            }
        }
        Ok(())
    }

    /// The value `e` is, a literal or a parameter: none in a definition for
    /// a parameter, which is a side of the type declared.
    fn given<'e>(&'e self, e: &'e Expr) -> Option<&'e Value> {
        match e {
            Expr::Param(_) if self.defines() => None,
            e => self.value(e),
        }
    }

    /// What a literal or a parameter holds: nothing, for one no one handed
    /// over, which is refused as the statement runs.
    fn value<'e>(&'e self, e: &'e Expr) -> Option<&'e Value> {
        match e {
            Expr::Lit(v) => Some(v),
            Expr::Param(i) => Some(self.params.get(*i).unwrap_or(&Value::Null)),
            _ => None,
        }
    }

    /// The type `name` is declared with, a path's field's where it is json.
    fn field(&self, over: &Over, name: &str) -> Option<&'a DataType> {
        let name = (over.rows.iter())
            .find_map(|r| name.strip_prefix(r))
            .unwrap_or(name);
        if name == "id" {
            return Some(&DataType::Int);
        }
        let schema = (self.of)(over.collection)?;
        let json = || (schema.field(split_path(name)?.0)).filter(|f| f.ty == DataType::Json);
        schema.field(name).or_else(json).map(|f| &f.ty)
    }

    /// The kinds the values `e` answers may be of, a null's none: all where
    /// nothing tells, and none where it answers nothing but a null or an
    /// error, which is the run's to say. A leaf is read where it stands, as
    /// [`Self::expr`] passes one over.
    #[inline]
    fn kinds(&self, over: &Over, e: &Expr) -> u8 {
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
            Expr::Param(i) if self.defines() => self.declares(*i).map_or(JSON, of_type),
            Expr::Lit(_) | Expr::Param(_) => self.value(e).map_or(ANY, of_value),
            e => self.made(over, e),
        }
    }

    /// [`Self::kinds`] of what is worked out of others.
    fn made(&self, over: &Over, e: &Expr) -> u8 {
        match e {
            Expr::Arith(op, a, b) => worked(*op, self.kinds(over, a), self.kinds(over, b)),
            Expr::Call(name, args) => {
                let mut rows = ANSWERS.iter();
                let answers = rows.find(|(n, _)| **n == **name).map_or(ANY, |(_, k)| *k);
                if answers <= ANY {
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
                        of |= self.kinds(over, a);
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

    #[cold]
    #[inline(never)]
    fn refused(&self, over: &Over, op: CmpOp, side: &Expr, other: &Expr) -> Error {
        let (mut what, mut beside) = (String::new(), String::new());
        self.said(side, &mut what);
        let time = self.kinds(over, side) & TIME != 0;
        if let (true, Some(Value::Text(t))) = (time, self.value(other)) {
            return Error::Query(format!(
                "`{}` names no time: `{what}` is compared with an ISO time, \
                 `2026-12-25T07:00:00Z`, or epoch milliseconds",
                cut(t)
            ));
        }
        // A value by itself, and what is read off a row as the side is.
        let quote = match other {
            Expr::Lit(_) | Expr::Param(_) => "",
            _ => "`",
        };
        self.said(other, &mut beside);
        let op = match op {
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            _ => ">=",
        };
        Error::Query(format!(
            "`{what}` is {}, and {quote}{beside}{quote} is {}: `{op}` between them holds for \
             every row or for none",
            self.kind(over, side),
            self.kind(over, other)
        ))
    }

    /// What `e` is said to be: a field's and a value's type as it is
    /// declared, or the kinds an expression may be of.
    fn kind(&self, over: &Over, e: &Expr) -> String {
        let of = self.kinds(over, e);
        let ty = match e {
            Expr::Field(name) => (self.field(over, name))
                .filter(|ty| of_type(ty) == of)
                .map(DataType::name),
            Expr::Param(i) if self.defines() => self.declares(*i).map(DataType::name),
            e => self.value(e).map(|v| v.type_name().to_string()),
        };
        ty.unwrap_or_else(|| {
            let mut may = String::new();
            for (i, k) in CALLED.iter().enumerate() {
                if of >> i & 1 == 1 {
                    may.push_str(if may.is_empty() { "" } else { " or " });
                    may.push_str(k);
                }
            }
            may
        })
    }

    /// `e` as a refusal names it: a field and a parameter by their names, a
    /// literal as it is written, a call by its function, and what is worked
    /// out of them by its own two sides.
    fn said(&self, e: &Expr, out: &mut String) {
        match e {
            Expr::Field(name) => out.push_str(name),
            Expr::Param(i) => out.push_str(&(self.named)(*i)),
            Expr::Lit(Value::Text(t)) => {
                out.push('\'');
                out.push_str(&cut(t));
                out.push('\'');
            }
            Expr::Lit(v) => out.push_str(&cut(&crate::json::to_string(v))),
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

/// The kinds a field of the type `ty` holds.
fn of_type(ty: &DataType) -> u8 {
    match ty {
        DataType::Bool => BOOL,
        DataType::Int | DataType::Float => NUMBER,
        DataType::Timestamp => TIME,
        DataType::Text => TEXT,
        DataType::Bytes => BYTES,
        DataType::Vector(..) | DataType::Sparse(_) | DataType::List(_) | DataType::Geo => LIST,
        DataType::Json => JSON,
    }
}

/// The kind `v` is of, a null's none.
fn of_value(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(_) => BOOL,
        Value::Int(_) | Value::Float(_) => NUMBER,
        Value::Timestamp(_) => TIME,
        Value::Text(_) => TEXT,
        Value::Bytes(_) => BYTES,
        Value::Vector(_) | Value::Sparse(..) | Value::List(_) => LIST,
        Value::Object(_) => OBJECT,
    }
}

/// The kinds of `l op r` ([`crate::query::arith`]), sides of the kinds `l`
/// and `r`: none of two it refuses, and any where a side may be, a name no
/// field has among them, which is told so as the statement runs.
fn worked(op: ArithOp, l: u8, r: u8) -> u8 {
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

/// The kinds that are each ordered beside the next by what both hold, not by
/// their kinds alone (`Value::cmp_value`), in the order of their bits: a
/// number beside a time by their values, a time beside a text, read as the
/// time it names (`Value::cmp_read`), a text beside bytes by their bytes, and
/// bytes beside a list, the numbers JSON writes them as. The numbers are one
/// kind here and every list one, as a field reads a list of numbers for its
/// own; a bool and an object are ordered so beside their own alone.
const NEXT: u8 = NUMBER | TIME | TEXT | BYTES | LIST;

/// Whether a value of the kinds `l` may be ordered beside one of `r`: any,
/// where either is but a null or an error, ordered beside nothing.
fn meet(l: u8, r: u8) -> bool {
    let of = l & NEXT;
    let with = l | (of << 1 | of >> 1) & NEXT;
    l == 0 || r == 0 || with & r != 0
}

/// [`meet`] of the value `v`, by what it holds: a text beside a time must
/// name one, and a list beside bytes be of theirs.
fn beside(of: u8, v: &Value) -> bool {
    match v {
        Value::Text(t) if of & (TEXT | BYTES) == 0 && of & TIME != 0 => {
            crate::time::parse(t).is_ok()
        }
        Value::Vector(_) | Value::List(_) if of & LIST == 0 && of & BYTES != 0 => {
            matches!(v.clone().key_as(&DataType::Bytes), Some(Value::Bytes(_)))
        }
        v => meet(of, of_value(v)),
    }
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
            (cmp(CmpOp::Ne, n.clone(), lit(text())), false),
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
