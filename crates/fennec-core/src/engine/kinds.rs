//! A comparison by order -- `<`, `<=`, `>`, `>=`, `between`'s two -- of a
//! typed field with a value that is never of its kind, refused before a row
//! is read (docs/design/indexes.md#between-kinds).
//!
//! Two kinds order by kind (`Value::cmp_value`), every number below every
//! text: what a json field's values need, and what no one means of a typed
//! field, whose every row is then on one side of the value. `del docs where
//! a < $1` handed `"5"`, as a form sends it, took every row of an int `a`,
//! and `at < "yesterday"` every row holding a time.

use super::Database;
use crate::error::{Error, Result};
use crate::query::{CmpOp, Column, Expr, Facet, Lookup, Named, Select, Sort, Statement};
use crate::schema::Schema;
use crate::value::{DataType, Value};
use std::cell::Cell;

impl Database {
    /// Each comparison by order in `stmt` held to the kind of its typed side
    /// ([`Asked::ordered`]): refused where the value beside it is of
    /// another, over no rows too. `=`, `!=` and `in` find a value of another
    /// kind equal to none, which is an answer, and are asked nothing.
    ///
    /// Each way a statement comes in asks it, of the statement as its writer
    /// sent it, under the lock it then runs under; the engine's own entries
    /// stay below it. A token's rules are joined to a statement as literals
    /// that hold a claim to its kind by the very order between kinds
    /// (`fennec_http::access`), and the scan and every index still answer
    /// alike between kinds, as a json field's values are met.
    pub fn kinds_held(&self, stmt: &Statement, params: &[Value]) -> Result<()> {
        self.kinds_named(stmt, params, &placed)
    }

    /// [`Self::kinds_held`], each parameter called what `named` calls it: a
    /// definition's are its arguments and its claims.
    pub(super) fn kinds_named(
        &self,
        stmt: &Statement,
        params: &[Value],
        named: &dyn Fn(usize) -> String,
    ) -> Result<()> {
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let asked = Asked {
            of: &of,
            params,
            named,
            met: Cell::new(false),
        };
        asked.statement(stmt)
    }
}

#[cfg(feature = "statements")]
impl Database {
    /// [`Self::kinds_held`] of the condition of a statement bound to
    /// `collection`'s writes, which reads the row as `new.f` and `old.f`.
    pub(super) fn condition_kinds(&self, collection: &str, condition: &Expr) -> Result<()> {
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let asked = Asked {
            of: &of,
            params: &[],
            named: &placed,
            met: Cell::new(false),
        };
        let rows: &[&str] = &["new.", "old."];
        let row = Over::row(collection);
        asked.expr(&Over { rows, ..row }, condition)
    }
}

/// [`Database::kinds_held`] of a condition alone over a collection of
/// `schema`, no database at hand: an importer's `--where`.
pub fn kinds_held_over(schema: &Schema, filter: &Expr) -> Result<()> {
    let asked = Asked {
        of: &|c| (c == schema.name).then_some(schema),
        params: &[],
        named: &placed,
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
        met: Cell::new(false),
    };
    asked.statement(stmt).is_err() || asked.met.get()
}

/// `$1`, as a statement's text names its first parameter.
fn placed(i: usize) -> String {
    format!("${}", i.saturating_add(1))
}

/// What the walk asks a comparison by: the collections' schemas, and what
/// the parameters hold.
struct Asked<'a> {
    of: &'a dyn Fn(&str) -> Option<&'a Schema>,
    params: &'a [Value],
    named: &'a dyn Fn(usize) -> String,
    /// Whether a value was compared by order ([`compares_kinds`]).
    met: Cell<bool>,
}

/// What an expression's names are read as.
#[derive(Clone, Copy)]
struct Over<'o> {
    /// The collection whose fields they are.
    collection: &'o str,
    /// The list whose columns a `having` and an `order` name too.
    list: Option<(&'o Named<'o>, &'o [Column])>,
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

impl<'a> Asked<'a> {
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
                else_set: Some(set),
                ..
            } => (collection, set, &None, &None),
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
        let over = Over {
            list: Some((&named, list)),
            ..row
        };
        if let Some(h) = having {
            self.expr(&over, h)?;
        }
        self.keys(&over, order)
    }

    /// A leaf is passed over where it stands: a `set` by its id holds
    /// nothing else, and a call each was a third of what it is asked.
    #[inline]
    fn expr(&self, over: &Over, e: &Expr) -> Result<()> {
        match e {
            Expr::Field(_) | Expr::Lit(_) | Expr::Param(_) => Ok(()),
            e => self.under(over, e),
        }
    }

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

    /// `a op b` by order, one side a value written or handed over and the
    /// other of a type that is known ([`Self::typed`]): refused where the
    /// value is of another kind ([`beside`]). Two fields, a json path and
    /// what is worked out of a row are left to order as they do.
    fn ordered(&self, over: &Over, op: CmpOp, a: &Expr, b: &Expr) -> Result<()> {
        let (side, given, v) = match (self.value(a), self.value(b)) {
            (None, Some(v)) => (a, b, v),
            (Some(v), None) => (b, a, v),
            _ => return Ok(()),
        };
        self.met.set(true);
        match self.typed(over, side) {
            Some(ty) if !beside(ty, v) => Err(self.refused(op, (side, ty), (given, v))),
            _ => Ok(()),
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

    /// The type of each value `e` answers, where it is known: a field's, a
    /// column's a `having` names, and that of a function whose answer is a
    /// number or a time whatever it is given.
    fn typed(&self, over: &Over, e: &Expr) -> Option<&'a DataType> {
        match e {
            Expr::Field(name) => {
                let name = (over.rows.iter())
                    .find_map(|r| name.strip_prefix(r))
                    .unwrap_or(name);
                let field = match name {
                    "id" => Some(&DataType::Int),
                    f => (self.of)(over.collection)?.field(f).map(|f| &f.ty),
                };
                let column = (over.list).and_then(|(l, list)| list.get(l.at(name)?));
                match column {
                    None => field,
                    // A column under the name of a field it is not may be
                    // either in a `having`, by the group's keys: left to it.
                    Some(c)
                        if field.is_some() && !matches!(&c.expr, Expr::Field(f) if f == name) =>
                    {
                        None
                    }
                    Some(c) => self.typed(
                        &Over {
                            list: None,
                            ..*over
                        },
                        &c.expr,
                    ),
                }
            }
            Expr::Call(name, args) => match &**name {
                "count" | "approx_count_distinct" | "len" => Some(&DataType::Int),
                "sum" | "avg" | "distance" | "cosine" | "l2" | "dot" => Some(&DataType::Float),
                "now" | "slot" | "timestamp" => Some(&DataType::Timestamp),
                "min" | "max" | "first" | "last" => self.typed(over, args.first()?),
                _ => None,
            },
            _ => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn refused(
        &self,
        op: CmpOp,
        (side, ty): (&Expr, &DataType),
        (given, v): (&Expr, &Value),
    ) -> Error {
        // The one a field is, or what a function answers.
        let (what, call) = match side {
            Expr::Call(name, _) => (&**name, "(...)"),
            Expr::Field(name) => (&**name, ""),
            _ => ("", ""),
        };
        if let (DataType::Timestamp, Value::Text(t)) = (ty, v) {
            return Error::Query(format!(
                "`{}` names no time: `{what}{call}` is compared with an ISO time, \
                 `2026-12-25T07:00:00Z`, or epoch milliseconds",
                cut(t)
            ));
        }
        let is = match (call, ty) {
            ("(...)", DataType::Int | DataType::Float) => "a number".to_string(),
            _ => ty.name(),
        };
        let given = match (given, v) {
            (Expr::Param(i), _) => (self.named)(*i),
            (_, Value::Text(t)) => format!("'{}'", cut(t)),
            _ => cut(&crate::json::to_string(v)),
        };
        let op = match op {
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            _ => ">=",
        };
        Error::Query(format!(
            "`{what}{call}` is {is}, and {given} is {}: `{op}` between them holds for every row \
             or for none",
            v.type_name()
        ))
    }
}

/// Whether a value of the type `ty` and `v` are ordered by what they hold,
/// not by their kinds alone: of one kind (`Value::cmp_value`), every list
/// one, as a field reads a list of numbers for its own; a time beside a text
/// that names one, a text field's as each row's is read (`Value::cmp_read`);
/// bytes beside the numbers JSON writes them as; and a null, ordered beside
/// nothing.
fn beside(ty: &DataType, v: &Value) -> bool {
    use DataType as T;
    use Value as V;
    match (ty, v) {
        (T::Json, _) | (_, V::Null) => true,
        (T::Timestamp, V::Text(t)) => crate::time::parse(t).is_ok(),
        (T::Text, V::Timestamp(_)) => true,
        (T::Bytes, V::Vector(_) | V::List(_)) => {
            matches!(v.clone().key_as(ty), Some(V::Bytes(_)))
        }
        (T::Bool, V::Bool(_))
        | (T::Int | T::Float | T::Timestamp, V::Int(_) | V::Float(_) | V::Timestamp(_))
        | (T::Text | T::Bytes, V::Text(_) | V::Bytes(_))
        | (
            T::Vector(..) | T::Sparse(_) | T::List(_) | T::Geo,
            V::Vector(_) | V::Sparse(..) | V::List(_),
        ) => true,
        _ => false,
    }
}

/// A text as a refusal names it: the first 40 characters of a longer one.
fn cut(t: &str) -> String {
    match t.char_indices().nth(40) {
        Some((at, _)) => format!("{}...", t.get(..at).unwrap_or_default()),
        None => t.to_string(),
    }
}
