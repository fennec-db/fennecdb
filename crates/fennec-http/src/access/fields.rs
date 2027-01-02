//! Field grants: `read(a, b)` in a rule, the fields of the rows it admits
//! that a read shows.
//!
//! ```text
//! orders  read(id, pickup, pickup_name, run_at, status)  where run_at <= now()     for courier
//! orders  read                                           where courier = $jwt.sub  for courier
//! ```
//!
//! A row shows the union of the fields of the read rules that admit it, and
//! `id` always: a courier sees a ready order's pickup to claim it, and the
//! customer's door once the order is theirs. The rest of a row answers
//! `null`. A field no read rule grants is not there for the token: `select
//! *` leaves it out, `\d`, `/_schema` and the MCP `schema` tool do not list
//! it, and naming it anywhere is refused (403) whether or not the
//! collection has it, so a name tried says nothing of the schema.
//!
//! **Masking the rows is not enough.** A field withheld from a row must not
//! show through what a statement does with it: which rows a `where` keeps,
//! how an `order` puts them, a `group`'s keys, a `facet`'s counts, an
//! aggregate, `match`'s and `near`'s ranking, which children a `lookup`'s
//! key attaches, a `set`'s values -- written into a field the token reads,
//! or failing with an error that says what they met. So:
//!
//! - A `where` term reading a field `f` some rule withholds becomes
//!   `(showing_f and term)`, `showing_f` the `or` of the filters of the read
//!   rules granting `f`: a row that does not show `f` passes none of its
//!   terms, whatever it holds, and `not` over one says nothing either. `and`
//!   is asked left to right and stops at the first false, so the term is
//!   never worked out over such a row -- `10 / n > 1` divides by no `n` it
//!   may not see. In a `set`'s and a `del`'s `where`, in a `lookup` level's,
//!   a disjunctive facet's and an inner `get`'s.
//! - `order`, `group`, `having`, a `facet`, an aggregate, `match`, `near`,
//!   `rerank`, a highlight, a `lookup` key (both sides), a `set`'s values
//!   and an upsert's `else set` may read `f` only where every row they
//!   reach shows it -- [`View::open`] -- and are refused (403, naming the
//!   field) otherwise. The server knows that in two ways: every read rule
//!   of the collection grants `f`, so every row a read reaches shows it; or
//!   one rule granting `f` admits every row the statement reaches, having
//!   no filter or one whose `and` terms are each an `and` term of the
//!   statement's own `where`, its parameters bound -- the courier's `get
//!   orders ... where courier = $1 order delivered_at desc`, `$1` their
//!   `sub`, reaches the orders the second rule above admits alone. The
//!   terms are the policy's, without what the server put beside one to
//!   hold it to its value's kind ([`Reach::holds`]). Nothing finer is
//!   proved, and nothing guessed. A disjunctive facet reaches its own
//!   filter's rows, not the `where`'s. An `order` key is a column of the
//!   list over groups alone ([`View::ordered`]).
//! - A level let read `f` so is held to the rows that show it, before any
//!   term of its `where` ([`View::narrow`]): what the `where` says of them
//!   is not enough, since a term of it over a field some row withholds is
//!   held to the rows showing that one, and under a `not` passes the rest
//!   -- `dept not in ("board")` the board's own.
//! - A computed column reading `f` is `case when showing_f then <it> end`,
//!   null where the row does not show it and never worked out there.
//! - A rule is asked of a row's fields, never of a column that has a field's
//!   name: where the list calls what it works out by one a rule reads, the
//!   field comes beside it under a name no statement writes ([`View::answer`]).
//!   Over groups a name is a column's only where the engine reads the column
//!   ([`View::folded`]).
//! - An inner `get`'s column of `f` is made of the rows showing `f`: its
//!   `where` takes `showing_f`, so the list holds no value it may not see.
//!
//! A write's rows are found as they were (an update grant says what it may
//! change, the read rules what it may see): the terms of its `where` are
//! held as a read's, so a `del ... where dropoff = $1` tells nothing by the
//! rows it counts, and its `returning` is masked as a read's rows are. An
//! update rule wider than the read rules reaches rows no read rule shows,
//! and a field every read rule grants is held there as every field was
//! before field grants: what field lists take away, they take away there
//! too, and nothing more.
//!
//! **Against PostgreSQL.** Column privileges (`GRANT SELECT (a, b)`) are
//! the role's and the same on every row, and a statement naming a column
//! the role lacks is refused whole -- `SELECT *` included. Here what a row
//! shows is decided by the rules admitting it, which PostgreSQL says with a
//! view of `CASE WHEN <policy> THEN col END` columns over a security
//! barrier; its `WHERE` over those columns then reads `NULL` where this
//! reads the term as false -- a `dropoff is null` there finds every order
//! not claimed. A `select` of a field shown on some rows answers `null` on
//! the rest rather than refusing, since that is what the rule says the row
//! is to this token.
//!
//! **Cost.** A token none of whose rules name fields takes the path it took
//! before: [`Scope::fielded`] is asked once a statement, and `None` is its
//! mask. One whose do pays, per answered row, the filters of the rules that
//! could show it more, worked out over the row's own columns -- the fields
//! they read appended to the projection where it leaves them out or gives
//! their name to something else, and taken off after -- and its plain `get`s
//! are not written straight from the stored bytes where a column is masked
//! (`query_json`).

use super::{
    denied, order_of, over, read_over, Bound, Guesses, Scope, Unanswered, Written, READ, UPDATE,
};
use fennec_core::prelude::*;
use fennec_core::query::{
    eval, group_keys, having_folds, param_list, too_deep, truthy, EvalCtx, Lookup, Named, Pick,
    RowAccess, MAX_EXPR_DEPTH,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;

/// What an answer must not show a token whose rules name fields: a level
/// of rows each -- the statement's own or a write's `returning`, then each
/// `lookup` level's -- by the collection its rows are of.
#[derive(Debug)]
pub struct Mask {
    levels: Vec<Level>,
}

#[derive(Debug)]
struct Level {
    collection: String,
    /// Columns appended for the rules alone -- the fields their filters
    /// read, where the list leaves them out or gives their name to something
    /// else ([`APART`]) -- taken off after.
    added: usize,
    /// The names of the columns that are no field's ([`Made`]): a highlight,
    /// of a field shown on every row, and a computed column, which the engine
    /// masked itself (`case`).
    own: Vec<String>,
    /// Nothing to do: rows of groups, a count, or a collection none of
    /// whose rules name fields.
    idle: bool,
}

impl Level {
    fn idle(collection: &str) -> Level {
        Level {
            collection: collection.to_string(),
            added: 0,
            own: Vec::new(),
            idle: true,
        }
    }
}

/// What stands before a field's name in that of a column holding it for the
/// rules alone, where the list gives the field's own name to something else
/// ([`View::answer`]): no name a statement writes begins with a dot.
const APART: char = '.';

/// The columns a list makes, highlights and what it works out, by the names
/// they answer under: asked of each column of the list in turn whether it is
/// one of them, or a field's. As the engine reads the list
/// (`Database::select`), each is one column, the first of its name: a field
/// that is called `highlight(body)` comes after the highlight of `body`.
struct Made<'a> {
    own: &'a [String],
    /// Which of them were met, a bit each, where they are few.
    met: u32,
    /// Those not met yet, where they are more than [`FEW`].
    many: Option<HashSet<&'a str>>,
}

/// How many names are told apart one by one, a set holding the more: a list
/// searched at every name held a thread for 8.7 s over the 40 000 of a 320 KB
/// statement.
const FEW: usize = 32;

/// Names, each once in the order they come: past a [`FEW`] told apart by a set.
#[derive(Default)]
struct Once<'a> {
    names: Vec<&'a str>,
    seen: HashSet<&'a str>,
}

impl<'a> Once<'a> {
    fn add(&mut self, name: &'a str) {
        if self.names.len() < FEW {
            if !self.names.contains(&name) {
                self.names.push(name);
            }
            return;
        }
        if self.seen.is_empty() {
            self.seen.extend(self.names.iter().copied());
        }
        if self.seen.insert(name) {
            self.names.push(name);
        }
    }

    fn owned(self) -> Vec<String> {
        self.names.into_iter().map(str::to_string).collect()
    }
}

impl<'a> Made<'a> {
    fn of(own: &'a [String]) -> Made<'a> {
        let many = || own.iter().map(String::as_str).collect();
        Made {
            own,
            met: 0,
            many: (own.len() > FEW).then(many),
        }
    }

    /// Whether the next column of the list, called `name`, is one it makes.
    fn next(&mut self, name: &str) -> bool {
        // Most lists make none.
        if self.own.is_empty() {
            return false;
        }
        if let Some(many) = &mut self.many {
            return many.remove(name);
        }
        let mut few = self.own.iter().enumerate();
        let at = few.position(|(i, o)| self.met & (1 << i) == 0 && o == name);
        self.met |= at.map_or(0, |i| 1 << i);
        at.is_some()
    }
}

/// A field's name, or the field a path reads into. Read byte by byte: a name is
/// short, and asked of at every use of one.
fn base(name: &str) -> &str {
    match name.bytes().position(|b| b == b'.') {
        Some(dot) => &name[..dot],
        None => name,
    }
}

/// The fields `e` reads, outside an inner `get` -- whose are its own
/// collection's -- leaving out `id`, shown on every row.
fn fields_of(e: &Expr) -> Vec<String> {
    read_by(e, false)
}

/// [`fields_of`], and where `upsert`, an upsert's `else set` value: its
/// `new.` names the document written, the token's own, and is no field of
/// the row.
///
/// Each once, in the order they are read.
pub(crate) fn read_by(e: &Expr, upsert: bool) -> Vec<String> {
    fn walk<'e>(e: &'e Expr, upsert: bool, out: &mut Once<'e>) {
        if let Expr::Field(name) = e {
            let b = base(name);
            if b != "id" && !(upsert && name.starts_with(super::NEW)) {
                out.add(b);
            }
            return;
        }
        e.each_child(&mut |c| walk(c, upsert, out));
    }
    let mut out = Once::default();
    walk(e, upsert, &mut out);
    out.owned()
}

/// The terms of `e`'s top-level `and` chain.
fn and_terms<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    match e {
        Expr::And(a, b) => {
            and_terms(a, out);
            and_terms(b, out);
        }
        e => out.push(e),
    }
}

/// `e`, a caller's tree a withheld field's rules were ANDed into, held to
/// [`MAX_EXPR_DEPTH`] as the text it came in was: each term reading such a
/// field goes under its rules' terms, as many levels as they are.
fn deep_held(e: Expr) -> Result<Expr> {
    match e.depth() > MAX_EXPR_DEPTH {
        true => Err(too_deep()),
        false => Ok(e),
    }
}

fn all_of(mut terms: Vec<Expr>) -> Option<Expr> {
    let last = terms.pop()?;
    Some(
        terms
            .into_iter()
            .rev()
            .fold(last, |t, s| Expr::And(Box::new(s), Box::new(t))),
    )
}

/// The rows a statement level reaches, as far as the server proves it: the
/// `and` terms of its own `where`, its parameters bound, against which a
/// rule's terms are matched one by one.
struct Reach<'p> {
    terms: Vec<Expr>,
    params: &'p [Value],
    /// Whether they hold the filter of each of the level's rules, by its place,
    /// once asked: 10 000 sums over a `where` of as many terms asked it of each.
    held: RefCell<Vec<Option<bool>>>,
    /// The fields the level was let read for the rule its `where` holds
    /// ([`View::open`]), whose rows it is then held to ([`View::narrow`]).
    relied: RefCell<Vec<String>>,
}

impl<'p> Reach<'p> {
    fn of(filter: Option<&Expr>, params: &'p [Value]) -> Reach<'p> {
        let mut terms = Vec::new();
        if let Some(f) = filter {
            and_terms(f, &mut terms);
        }
        Reach {
            terms: terms.into_iter().map(|t| written_in(t, params)).collect(),
            params,
            held: RefCell::default(),
            relied: RefCell::default(),
        }
    }

    /// Whether the `where` holds `filter`, the level's `i`th rule's, as the
    /// policy writes it: each of its `and` terms one of the `where`'s. What the
    /// server puts beside a comparison to hold it to its value's kind
    /// ([`super::kind_held`]) no caller knows to write, and is left out.
    fn holds(&self, i: usize, filter: &Expr) -> bool {
        if let Some(Some(held)) = self.held.borrow().get(i) {
            return *held;
        }
        let every = |f: &Expr| {
            let mut terms = Vec::new();
            and_terms(f, &mut terms);
            terms.iter().all(|t| self.terms.contains(t))
        };
        let is = every(filter) || every(&super::as_written(filter, true));
        let mut held = self.held.borrow_mut();
        if held.len() <= i {
            held.resize(i + 1, None);
        }
        held[i] = Some(is);
        is
    }

    /// Notes that the level is let read `f` for the rule its `where` holds.
    fn rely(&self, f: &str) {
        let mut relied = self.relied.borrow_mut();
        if !relied.iter().any(|x| x == f) {
            relied.push(f.to_string());
        }
    }
}

/// `e`, a term of a caller's, its parameters written in: `in $n` as the
/// `in [..]` its list is, matched as one written out would be.
fn written_in(e: &Expr, params: &[Value]) -> Expr {
    let mut e = e.clone();
    let _ = e.rewrite(&mut |x| {
        if let Expr::Param(i) = x {
            if let Some(v) = params.get(*i) {
                *x = Expr::Lit(v.clone());
            }
            return Ok(true);
        }
        if let Expr::InParam(lhs, i) = x {
            if let Ok(l) = param_list(params, *i) {
                let items = l.iter().cloned().map(Expr::Lit).collect();
                let lhs = std::mem::replace(lhs, Box::new(Expr::Lit(Value::Null)));
                *x = Expr::In(lhs, items);
            }
        }
        Ok(false)
    });
    e
}

/// Whether `x`, a term of a caller's `where`, is the rule's `t`, its
/// parameters written in. A list is written in only where it is as long as
/// the rule's: a caller's holds up to 100 000 values.
fn says(x: &Expr, t: &Expr, params: &[Value]) -> bool {
    if x == t {
        return true;
    }
    let may = match (x, t) {
        (Expr::InParam(_, i), Expr::In(_, items)) => {
            param_list(params, *i).is_ok_and(|l| l.len() == items.len())
        }
        (Expr::InParam(..), _) => false,
        _ => x.max_param() > 0,
    };
    may && written_in(x, params) == *t
}

/// Whether an `and` term of `e`, a caller's `where`, is the rule's `t`.
fn has_term(e: &Expr, t: &Expr, params: &[Value]) -> bool {
    match e {
        Expr::And(a, b) => has_term(a, t, params) || has_term(b, t, params),
        x => says(x, t, params),
    }
}

/// `e`, a caller's `where`, without the `and` terms that are the rule's
/// `t`; `None` where it was nothing else.
fn without_term(e: Expr, t: &Expr, params: &[Value]) -> Option<Expr> {
    match e {
        Expr::And(a, b) => match (without_term(*a, t, params), without_term(*b, t, params)) {
            (Some(a), Some(b)) => Some(Expr::And(Box::new(a), Box::new(b))),
            (a, b) => a.or(b),
        },
        x => (!says(&x, t, params)).then_some(x),
    }
}

/// Whether every row of a collection shows `f`, by `rules`, a token's read rules
/// there: one with no filter grants it, or every one does.
fn always<'r>(mut rules: impl Iterator<Item = &'r Bound> + Clone, f: &str) -> bool {
    let mut open = rules.clone().filter(|r| r.filter.is_none());
    open.any(|r| View::grants(r, f)) || rules.all(|r| View::grants(r, f))
}

/// A token's read rules over one collection, one of them naming the fields
/// it shows.
pub(super) struct View<'a> {
    collection: String,
    rules: Vec<&'a Bound>,
}

impl<'a> View<'a> {
    /// `None` where no read rule of the token over `collection` names
    /// fields: every field shows, as before field grants.
    pub(super) fn of(scope: &'a Scope, collection: &str) -> Option<View<'a>> {
        if !scope.fielded {
            return None;
        }
        let rules: Vec<&Bound> = scope
            .rules
            .iter()
            .filter(|r| r.ops & READ != 0 && r.covers(collection))
            .collect();
        if rules.iter().all(|r| r.read_fields.is_none()) {
            return None;
        }
        Some(View {
            collection: collection.to_string(),
            rules,
        })
    }

    /// Each rule's filter as it is asked of rows of `schema`, read once for
    /// all of them ([`read_over`]): `None` where it is as it is written.
    fn over(&self, schema: Option<&Schema>) -> Vec<Option<Expr>> {
        let read = |r: &&Bound| read_over(r.filter()?, schema?, &[]);
        self.rules.iter().map(read).collect()
    }

    fn grants(r: &Bound, f: &str) -> bool {
        f == "id"
            || r.read_fields
                .as_ref()
                .is_none_or(|list| list.iter().any(|x| x == f))
    }

    /// Whether some row may show `f`.
    fn granted(&self, f: &str) -> bool {
        self.rules.iter().any(|r| Self::grants(r, f))
    }

    /// The fields some row may show, where every read rule lists its own:
    /// `None` where one shows every field.
    fn shown_fields(&self) -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for r in &self.rules {
            for f in r.read_fields.as_deref()? {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        Some(out)
    }

    /// Whether every row the token reads shows `f`.
    fn everywhere(&self, f: &str) -> bool {
        self.rules.iter().all(|r| Self::grants(r, f))
    }

    /// Whether every row of the collection shows `f`, whatever a level's
    /// `where` ([`always`]).
    fn always(&self, f: &str) -> bool {
        always(self.rules.iter().copied(), f)
    }

    /// The filters of the rules granting `f` that a `where` may hold: those of
    /// their own collection alone. One reading another is, once that is read,
    /// the `in` list it came to, which no caller is told: over REST, which holds
    /// a read under the lock that answered the rules, `select=max(secret)&
    /// owner=in.(zed)` was 200 where the list was `['zed']` and 403 where it was
    /// not.
    fn holdable<'v>(&'v self, f: &'v str) -> impl Iterator<Item = (usize, &'v Expr)> {
        let may = move |r: &&&Bound| !r.reads_out && Self::grants(r, f);
        let rules = self.rules.iter().enumerate().filter(move |(_, r)| may(r));
        rules.filter_map(|(i, r)| Some((i, r.filter()?)))
    }

    /// Whether every row `reach` holds shows `f`: each row of the
    /// collection does, or the `where` holds the filter of a rule granting
    /// it, which the level is then held to ([`Self::narrow`]).
    fn open(&self, f: &str, reach: &Reach) -> bool {
        if self.always(f) {
            return true;
        }
        let held = self.holdable(f).any(|(i, flt)| reach.holds(i, flt));
        if held {
            // Every name no rule lists is shown by the same rules, those listing
            // none: noted once, whatever it is, and not looked for among the
            // 30 000 others a statement makes up.
            let mut lists = self.rules.iter().filter_map(|r| r.read_fields.as_deref());
            let listed = lists.any(|list| list.iter().any(|x| x == f));
            reach.rely(if listed { f } else { "" });
        }
        held
    }

    /// `filter`, a level's `where` as [`Self::guard`] left it, held to the
    /// rows that show each field the level was let read for what the `where`
    /// holds ([`Self::open`]), before any term of the caller's.
    ///
    /// The `where` alone does not hold it there. Its terms over a field the
    /// row does not show were held out in their turn, and one under a `not`
    /// is then true of the very rows the rule keeps out: beside `read(name)`,
    /// `read(dept) where owner = $jwt.sub` and `read(amount) where dept not in
    /// ("board")`, the `max(amount)` of a `where` saying the last was the
    /// board's. Nor does it hold what the server puts beside a comparison to
    /// hold it to its value's kind, without which a value of another kind
    /// stood among the rule's rows. And a term that may fail, written ahead of
    /// the rule's, ran over the rows the rule keeps out and told of them by
    /// failing.
    ///
    /// The one rule's terms where the `where` holds them all or no other
    /// rule grants the field, each asked once; else the `or` of the filters
    /// of the rules that do, so that a row another shows it by is left in:
    /// whether the one admits that row is no answer of this token's.
    fn narrow(&self, reach: Reach, filter: &mut Option<Expr>) -> Result<()> {
        let params = reach.params;
        let mut first: Vec<Expr> = Vec::new();
        let mut rest = filter.take();
        for f in reach.relied.into_inner() {
            let by: Vec<&Expr> = (self.rules.iter())
                .filter(|r| Self::grants(r, &f))
                .filter_map(|r| r.filter())
                .collect();
            let whole = |flt: &Expr| {
                let mut terms = Vec::new();
                and_terms(flt, &mut terms);
                terms.iter().all(|t| {
                    first.contains(t) || rest.as_ref().is_some_and(|r| has_term(r, t, params))
                })
            };
            let either;
            let one = match by[..] {
                [one] => one,
                _ => match by.iter().find(|flt| whole(flt)) {
                    Some(one) => one,
                    None => {
                        either = self.showing(&f);
                        match &either {
                            Some(either) => either,
                            None => continue,
                        }
                    }
                },
            };
            let mut terms = Vec::new();
            and_terms(one, &mut terms);
            for t in terms {
                rest = rest.and_then(|r| without_term(r, t, params));
                if !first.contains(t) {
                    first.push(t.clone());
                }
            }
        }
        *filter = match (all_of(first), rest) {
            (Some(first), Some(rest)) => {
                Some(deep_held(Expr::And(Box::new(first), Box::new(rest)))?)
            }
            (first, rest) => first.or(rest),
        };
        Ok(())
    }

    /// The rows that show `f`: the `or` of the filters of the rules
    /// granting it, `None` for every row.
    fn showing(&self, f: &str) -> Option<Expr> {
        let mut either: Option<Expr> = None;
        for r in self.rules.iter().filter(|r| Self::grants(r, f)) {
            let flt = r.filter()?;
            either = Some(match either {
                None => flt.clone(),
                Some(o) => Expr::Or(Box::new(o), Box::new(flt.clone())),
            });
        }
        either
    }

    fn unread(&self, f: &str) -> Error {
        denied(format!(
            "this token may not read `{f}` of `{}`",
            self.collection
        ))
    }

    /// A field named where it is no field's own value: granted to some row.
    fn named(&self, f: &str) -> Result<()> {
        match self.granted(base(f)) {
            true => Ok(()),
            false => Err(self.unread(base(f))),
        }
    }

    /// `f` read by `what`, which says something of every row it reaches:
    /// shown on each of them, or refused.
    fn reached(&self, f: &str, reach: &Reach, what: &str) -> Result<()> {
        self.reached_or(f, reach, what, "")
    }

    /// [`Self::reached`], its refusal saying first what to leave out.
    fn reached_or(&self, f: &str, reach: &Reach, what: &str, leave: &str) -> Result<()> {
        let f = base(f);
        if !self.granted(f) {
            return Err(self.unread(f));
        }
        if self.open(f, reach) {
            return Ok(());
        }
        let may = match self.holdable(f).next() {
            Some(_) => format!(
                "{leave}a `where` holding the filter of a rule granting `{f}` reaches rows \
                 that all show it"
            ),
            None => "the rule granting it reads another collection, and no `where` holds such \
                     a rule"
                .into(),
        };
        Err(denied(format!(
            "this token sees `{f}` of `{}` on some rows alone, and {what} would tell it of \
             the rest: {may}",
            self.collection
        )))
    }

    /// The filters that show each of `fields` where a row may not.
    fn needed(&self, fields: &[String], reach: &Reach) -> Result<Vec<Expr>> {
        let mut need: Vec<Expr> = Vec::new();
        for f in fields {
            if !self.granted(f) {
                return Err(self.unread(f));
            }
            if self.open(f, reach) {
                continue;
            }
            if let Some(s) = self.showing(f) {
                if !need.contains(&s) {
                    need.push(s);
                }
            }
        }
        Ok(need)
    }

    /// `e`, a `where`, its terms over a field some row does not show held
    /// to the rows that do: `(showing_f and term)`.
    fn guard(&self, e: Expr, reach: &Reach) -> Result<Expr> {
        Ok(match e {
            Expr::And(a, b) => Expr::And(
                Box::new(self.guard(*a, reach)?),
                Box::new(self.guard(*b, reach)?),
            ),
            Expr::Or(a, b) => Expr::Or(
                Box::new(self.guard(*a, reach)?),
                Box::new(self.guard(*b, reach)?),
            ),
            Expr::Not(a) => Expr::Not(Box::new(self.guard(*a, reach)?)),
            term => {
                let need = self.needed(&fields_of(&term), reach)?;
                need.into_iter()
                    .rev()
                    .fold(term, |t, s| Expr::And(Box::new(s), Box::new(t)))
            }
        })
    }

    /// The level a list `project` answers -- `None` for every field -- its
    /// columns `own` no field's: the names checked, and where a column may
    /// be masked, the fields the rules read appended.
    ///
    /// One whose name the list gives to a column it makes comes in a column of
    /// its own, worked out beside `computed` under a name no statement writes
    /// ([`APART`]). Looked for by its name, the made column was the rule's
    /// field: beside `notes read(title, secret) where owner = $jwt.sub`, `select
    /// 'u1' as owner, secret` answered every row's `secret`, in 0.2.0 and
    /// 1.0.0-rc.1, and `select title as owner, secret` withheld the token's own.
    /// The name is not refused: what a list calls a title is right or wrong by
    /// no field a policy happens to read.
    fn answer(
        &self,
        project: &mut Option<Vec<String>>,
        own: Vec<String>,
        computed: &mut Vec<Column>,
    ) -> Result<Level> {
        let mut masked = project.is_none();
        if let Some(list) = project.as_deref() {
            let mut made = Made::of(&own);
            for n in list {
                if made.next(n) || n == "id" {
                    continue;
                }
                self.named(n)?;
                masked = masked || !self.everywhere(base(n));
            }
        }
        if !masked {
            return Ok(Level::idle(&self.collection));
        }
        let mut added = 0;
        if let Some(list) = project.as_mut() {
            for r in &self.rules {
                let Some(f) = r.filter() else { continue };
                for name in fields_of(f) {
                    if !own.contains(&name) {
                        if !list.contains(&name) {
                            list.push(name);
                            added += 1;
                        }
                        continue;
                    }
                    let column = format!("{APART}{name}");
                    if !list.contains(&column) {
                        computed.push(Column {
                            expr: Expr::Field(name),
                            name: column.clone(),
                        });
                        list.push(column);
                        added += 1;
                    }
                }
            }
        }
        Ok(Level {
            collection: self.collection.clone(),
            added,
            own,
            idle: false,
        })
    }

    /// An `order` key: a field, or an expression, whose names are fields.
    ///
    /// Groups alone have columns to be put in order by ([`Self::folded`]). Rows
    /// not grouped are put in order by what each holds, and a key named as a
    /// column of their list reads the field of that name: taken for the column,
    /// `select id, name as salary order salary` answered the rows in the order of
    /// a field the token may not read, and `order case when salary > 20000 then 0
    /// else 1 end limit 1` told it to the unit by halving, in 1.0.0-rc.1 and
    /// before.
    fn ordered(&self, s: &Sort, reach: &Reach) -> Result<()> {
        const WHAT: &str = "an `order` by it";
        match &s.expr {
            Some(e) => (fields_of(e).iter()).try_for_each(|f| self.reached(f, reach, WHAT)),
            None => self.reached(&s.field, reach, WHAT),
        }
    }

    /// What a level's list, `group`, `having` and `order` read: an
    /// aggregate's fields shown on every row it folds, and a key's.
    ///
    /// Of the row what the engine reads of it, told by its own two functions
    /// ([`group_keys`], [`having_folds`]): a key that is a column's name is that
    /// column, and any other a row's value, `secret + 0` or a path; in a
    /// `having` a name by itself is a key's value or a column's, held where the
    /// list reads it, and one in an aggregate the rows' field. Any name the list
    /// had was passed over, wherever it stood: beside `count(*) as secret`,
    /// `having max(secret) > 30` told a withheld field to the unit by halving,
    /// and `group title, secret + 0` how many rows of a title hold one value, in
    /// 0.2.0 and 1.0.0-rc.1.
    fn folded(
        &self,
        aggregate: &[Column],
        group: &[Expr],
        having: Option<&Expr>,
        order: &[Sort],
        reach: &Reach,
    ) -> Result<()> {
        for c in aggregate {
            for f in fields_of(&c.expr) {
                self.reached(&f, reach, "an aggregate over it")?;
            }
        }
        let keys = group_keys(aggregate, group);
        for k in &keys {
            for f in fields_of(k) {
                self.reached(&f, reach, "a `group` by it")?;
            }
        }
        for fold in having.map_or(Vec::new(), |h| having_folds(h, &keys)) {
            for f in fields_of(fold) {
                self.reached(&f, reach, "a `having` over it")?;
            }
        }
        // Groups are put in order by the list's columns, what each reads held above.
        let columns = Named::new(aggregate, order.len());
        for s in order {
            let column = !group.is_empty() && s.expr.is_none();
            if !(column && columns.at(&s.field).is_some()) {
                self.ordered(s, reach)?;
            }
        }
        Ok(())
    }
}

/// A read of `sel` as a token whose rules name fields may run it: what it
/// does with a field held to the rows showing it, refused where it cannot
/// be, and what its rows must not show (`None`: nothing). `inner`: an inner
/// `get`, whose column becomes a list -- made of the rows showing it -- and
/// is answered nowhere.
pub(super) fn hold(
    scope: &Scope,
    sel: &mut Select,
    params: &[Value],
    inner: bool,
) -> Result<Option<Mask>> {
    let mut levels = Vec::new();
    let top = View::of(scope, &sel.collection);
    let reach = Reach::of(sel.filter.as_ref(), params);
    let folds = !sel.aggregate.is_empty();
    let mut own: Vec<String> = Vec::new();
    if let Some(v) = &top {
        // The columns the list makes, what each reads held below.
        own.extend(sel.marks.iter().map(|m| m.label()));
        own.extend(sel.computed.iter().map(|c| c.name.clone()));
        if let Some(list) = &sel.project {
            let mut made = Made::of(&own);
            for n in list {
                if !made.next(n) && n != "id" {
                    v.named(n)?;
                }
            }
        }
        v.folded(
            &sel.aggregate,
            &sel.group,
            sel.having.as_ref(),
            &sel.order,
            &reach,
        )?;
        for f in &mut sel.facets {
            let Some(rest) = &mut f.rest else {
                v.reached(&f.field, &reach, "a `facet` of it")?;
                continue;
            };
            // Counted over the rows its own filter finds.
            let reach = Reach::of(rest.as_ref(), params);
            let what = "a `disjunctive` facet of it, which leaves the `where`'s conditions on \
                        it out,";
            let leave = "leave `disjunctive` out, and ";
            v.reached_or(&f.field, &reach, what, leave)?;
            // And over those its `match` finds among them: held to the `where`
            // alone, `where state = 'open' match body 'red' facet state
            // disjunctive` counted the words of every state's `body`, which the
            // token is shown of the open ones.
            if let Some(m) = &sel.matcher {
                let what = "a `disjunctive` facet beside a `match` over it, which leaves the \
                            `where`'s conditions on the facet's field out,";
                v.reached_or(&m.field, &reach, what, leave)?;
            }
            if let Some(f) = rest.take() {
                *rest = Some(deep_held(v.guard(f, &reach)?)?);
            }
            v.narrow(reach, rest)?;
        }
        if let Some(m) = &mut sel.matcher {
            v.reached(&m.field, &reach, "`match` over it")?;
            // Scored over the rows found, as beside a rule that filters rows
            // ([`Scope::select`]): over every row, a score told how many of
            // those that do not show the text hold a word.
            m.within |= !v.always(base(&m.field));
        }
        if let Some(n) = &sel.near {
            v.reached(&n.field, &reach, "`near` over it")?;
        }
        if let Some(r) = &sel.rerank {
            v.reached(&r.field, &reach, "`rerank` by it")?;
        }
        for m in &sel.marks {
            v.reached(&m.field, &reach, "a highlight of it")?;
        }
        // A computed column over a field some row does not show is null
        // there, and never worked out: `case` is, lazily.
        for c in &mut sel.computed {
            if let Some(show) = all_of(v.needed(&fields_of(&c.expr), &reach)?) {
                let e = std::mem::replace(&mut c.expr, Expr::Lit(Value::Null));
                c.expr = deep_held(Expr::Call("case".into(), vec![show, e]))?;
            }
        }
        if let Some(f) = sel.filter.take() {
            sel.filter = Some(deep_held(v.guard(f, &reach)?)?);
        }
        match sel.project.as_deref() {
            // An inner `get`'s list is made of the rows that show its field. A
            // column it works out is none, whatever it is called: held as one,
            // `in (get notes select title as secret)` left out every row that
            // shows no `secret`.
            Some([f]) if inner && !own.contains(f) => {
                let show = v.needed(&[base(f).to_string()], &reach)?;
                // The rule's half first, as every rule goes before the
                // statement's own terms (`access::and`).
                if let Some(show) = all_of(show) {
                    sel.filter = Some(deep_held(match sel.filter.take() {
                        Some(f) => Expr::And(Box::new(show), Box::new(f)),
                        None => show,
                    })?);
                }
            }
            _ => {}
        }
    }
    if !inner {
        levels.push(match &top {
            Some(v) if !folds && !sel.count => {
                v.answer(&mut sel.project, own, &mut sel.computed)?
            }
            _ => Level::idle(&sel.collection),
        });
    }
    // A SQL join's `*` of each level, held to what the level shows
    // before the engine checks its names ([`Flat::shown`]).
    let mut shown: Vec<(usize, Vec<String>)> = Vec::new();
    if let Some(f) = top.as_ref().and_then(View::shown_fields) {
        shown.push((0, f));
    }
    keyed(top.as_ref(), folds, sel.lookup.as_ref(), &reach)?;
    if let Some(v) = &top {
        v.narrow(reach, &mut sel.filter)?;
    }
    let mut depth = 0;
    let mut level = sel.lookup.as_mut();
    while let Some(l) = level {
        let v = View::of(scope, &l.collection);
        let reach = Reach::of(l.filter.as_ref(), params);
        let folds = !l.aggregate.is_empty();
        if let Some(v) = &v {
            for k in &l.on {
                v.reached(k, &reach, "a `lookup` keyed by it")?;
            }
            if let Some(list) = &l.project {
                for n in list.iter().filter(|n| *n != "id") {
                    if !l.aggregate.iter().any(|c| c.name == *n) {
                        v.named(n)?;
                    }
                }
            }
            v.folded(&l.aggregate, &l.group, l.having.as_ref(), &l.order, &reach)?;
            if let Some(f) = l.filter.take() {
                l.filter = Some(deep_held(v.guard(f, &reach)?)?);
            }
        }
        if !inner {
            levels.push(match &v {
                // Its fields alone: a level works out no column.
                Some(v) if !folds => v.answer(&mut l.project, Vec::new(), &mut Vec::new())?,
                _ => Level::idle(&l.collection),
            });
        }
        depth += 1;
        if let Some(f) = v.as_ref().and_then(View::shown_fields) {
            shown.push((depth, f));
        }
        keyed(v.as_ref(), folds, l.next.as_deref(), &reach)?;
        if let Some(v) = &v {
            v.narrow(reach, &mut l.filter)?;
        }
        level = l.next.as_deref_mut();
    }
    if let Some(f) = &mut sel.flat {
        f.shown = shown;
        // The names a join writes, which the engine holds to its tables'
        // fields ([`Flat::names`]) -- a LEFT JOIN's `on` term among them
        // that the reading leaves out: one withheld is refused here, as
        // anywhere, rather than pass there as a field the table has, and
        // the engine's refusal names no other table's field.
        if let Some(n) = &mut f.names {
            let fennec_core::query::JoinNames { names, tables } = std::sync::Arc::make_mut(n);
            for (t, name, bare) in names.iter_mut() {
                if let Some(v) = tables.get(*t).and_then(|(_, c)| View::of(scope, c)) {
                    v.named(name)?;
                }
                *bare = false;
            }
        }
    }
    Ok(levels.iter().any(|l| !l.idle).then_some(Mask { levels }))
}

/// The key `next` attaches its rows to a level's by, asked of the level.
/// Which children a key attaches tells the parent's value and the child's:
/// shown on every row of either side, or refused. Over groups (`folds`) the
/// parent's names are its list's columns, checked there.
fn keyed(v: Option<&View>, folds: bool, next: Option<&Lookup>, reach: &Reach) -> Result<()> {
    match (v, next) {
        (Some(v), Some(l)) if !folds => l
            .parent
            .iter()
            .try_for_each(|p| v.reached(p, reach, "a `lookup` keyed by it")),
        _ => Ok(()),
    }
}

/// A write as a token whose rules name fields may make it: its `where`
/// held as a read's, a `set`'s values and a pick's `order` reading only
/// fields every row it reaches shows -- written into a field the token
/// reads, or failing on a value, they would tell it the rest -- and what
/// its `returning` must not show. An upsert's `else set` (`upsert`, no
/// `where`) reaches any row holding the value, so reads what every row
/// shows.
pub(super) fn write(
    scope: &Scope,
    collection: &str,
    filter: &mut Option<Expr>,
    (set, upsert): (Option<&[(String, Expr)]>, bool),
    pick: &mut Option<Box<Pick>>,
    params: &[Value],
) -> Result<Option<Mask>> {
    let Some(v) = View::of(scope, collection) else {
        return Ok(None);
    };
    // An upsert's reach is empty: it finds its rows by the value they
    // hold, whatever else they hold.
    let reach = Reach::of(filter.as_ref(), params);
    for (_, e) in set.unwrap_or_default() {
        for f in read_by(e, upsert) {
            v.reached(&f, &reach, "a `set` reading it")?;
        }
    }
    if let Some(p) = pick.as_deref() {
        for s in &p.order {
            v.ordered(s, &reach)?;
        }
    }
    if let Some(f) = filter.take() {
        *filter = Some(deep_held(v.guard(f, &reach)?)?);
    }
    v.narrow(reach, filter)?;
    let Some(Some(returning)) = pick.as_deref_mut().map(|p| &mut p.returning) else {
        return Ok(None);
    };
    let level = v.answer(returning, Vec::new(), &mut Vec::new())?;
    Ok((!level.idle).then(|| Mask {
        levels: vec![level],
    }))
}

/// The builtins a rule's filter may call, as the write hook has them.
fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::with_builtins)
}

/// A row of an answer, read as a rule's filter reads a stored one: a field
/// by its column, a path into the json one, in the field's collation.
struct Answered<'a> {
    columns: &'a [String],
    /// What each column is.
    cols: &'a [Col],
    values: &'a [Value],
    id: DocId,
    schema: Option<&'a Schema>,
}

impl Answered<'_> {
    /// The column that holds the field `name`: never one the list makes under
    /// that name, beside which the field has a column of its own
    /// ([`View::answer`]).
    #[inline]
    fn at(&self, name: &str) -> Option<usize> {
        let mut columns = self.columns.iter().zip(self.cols);
        let found = columns.position(|(c, what)| c == name && !matches!(what, Col::Made));
        let apart = |c: &String| c.strip_prefix(APART) == Some(name);
        found.or_else(|| self.columns.iter().position(apart))
    }
}

impl RowAccess for Answered<'_> {
    fn id(&self) -> DocId {
        self.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        let whole = |j: Option<usize>| j.map_or(Value::Null, |j| self.values[j].clone());
        Ok(match name.split_once('.') {
            None => whole(self.at(name)),
            Some((field, keys)) => match self.at(field) {
                Some(j) => self.values[j].at_path(keys).clone(),
                None => whole(self.at(name)),
            },
        })
    }
    fn text_order(&self, name: &str) -> fennec_core::collate::TextOrder {
        self.schema
            .map_or(fennec_core::collate::TextOrder::BYTES, |s| {
                order_of(s, name)
            })
    }
}

/// What a column of a masked level is.
#[derive(Clone, Copy)]
enum Col {
    /// One the list makes, shown as it is, and no field's.
    Made,
    Shown,
    Gone,
    /// The field at this place of the level's fields a rule may withhold.
    If(usize),
}

/// Which of `maybe` -- the fields a read rule of `v` withholds -- the row
/// `at` shows, into `shows`: those a rule admitting it lists. `true` where
/// one admitting it lists none, showing every field. A rule that would
/// show nothing more is not asked, and a filter that fails on the row
/// admits nothing. `read` is each rule's filter as the rows' schema reads it
/// ([`View::over`]). One answer for a masked row ([`Scope::shown_rows`]) and
/// a stored one ([`Scope::stored_rows`]), which must show the same.
#[inline]
fn admitted(
    v: &View,
    read: &[Option<Expr>],
    maybe: &[String],
    at: &mut dyn RowAccess,
    shows: &mut [bool],
) -> bool {
    let ctx = EvalCtx {
        params: &[],
        registry: registry(),
        clock: None,
    };
    shows.fill(false);
    for (r, read) in v.rules.iter().zip(read) {
        let more = match &r.read_fields {
            None => true,
            Some(list) => maybe
                .iter()
                .zip(shows.iter())
                .any(|(f, s)| !s && list.iter().any(|x| x == f)),
        };
        if !more {
            continue;
        }
        let admits = (read.as_ref())
            .or(r.filter())
            .is_none_or(|f| eval(f, at, &ctx).is_ok_and(|v| truthy(&v)));
        if !admits {
            continue;
        }
        match &r.read_fields {
            None => return true,
            Some(list) => {
                for (k, f) in maybe.iter().enumerate() {
                    shows[k] = shows[k] || list.iter().any(|x| x == f);
                }
            }
        }
    }
    false
}

/// A stored row, read as a rule's filter reads a row of an answer
/// ([`Answered`]): a field, or a path into a `json` one, decoded alone off
/// the stored bytes, `null` where the schema has no such field, in the
/// field's collation.
struct StoredRow<'a> {
    store: &'a fennec_core::store::Store,
    schema: &'a Schema,
    id: DocId,
}

impl RowAccess for StoredRow<'_> {
    fn id(&self) -> DocId {
        self.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        let read = match self.schema.path_of(name) {
            Ok(Some((pos, keys))) => self.store.read_path(self.id, pos, keys)?,
            _ => match self.schema.field_pos(name) {
                Some(pos) => self.store.read_field(self.id, pos)?,
                None => None,
            },
        };
        Ok(read.unwrap_or(Value::Null))
    }
    fn text_order(&self, name: &str) -> fennec_core::collate::TextOrder {
        order_of(self.schema, name)
    }
}

/// A collection's rows as a token whose read rules name fields is shown
/// them, read off the stored bytes ([`Scope::stored_rows`]): the place of
/// each field some read rule grants, in the schema's order, and whether
/// every row shows it or it is one of `maybe`, shown on a row where a rule
/// admitting the row lists it. Worked out for one schema and kept while
/// the collection holds that one, rather than at each look: what a field
/// shows by its name is the same for every row.
#[derive(Debug)]
pub struct Stored {
    collection: String,
    /// The schema the places are of, held: a change to it copies it
    /// (`Arc::make_mut`), which is then another than this one.
    schema: Option<fennec_core::schema::SchemaCell>,
    places: Vec<usize>,
    /// Each place's field: `None` shown on every row, `Some(k)` the `k`th
    /// of `maybe`.
    cols: Vec<Option<usize>>,
    maybe: Vec<String>,
}

impl Stored {
    pub fn new(collection: &str) -> Stored {
        Stored {
            collection: collection.to_string(),
            schema: None,
            places: Vec::new(),
            cols: Vec::new(),
            maybe: Vec::new(),
        }
    }

    /// The places of the fields of `schema` that `scope` is shown, each as
    /// [`Scope::mask_level`] would show its column: a field no rule grants
    /// left out, as the mask takes its column off.
    fn lay_out(&mut self, scope: &Scope, schema: &fennec_core::schema::SchemaCell) {
        self.places.clear();
        self.cols.clear();
        self.maybe.clear();
        let v = View::of(scope, &self.collection);
        for (i, f) in schema.fields.iter().enumerate() {
            let col = match &v {
                // No rule names fields: every field shows.
                None => None,
                Some(v) if !v.granted(&f.name) => continue,
                Some(v) if v.everywhere(&f.name) => None,
                Some(_) => {
                    self.maybe.push(f.name.clone());
                    Some(self.maybe.len() - 1)
                }
            };
            self.places.push(schema.place(i));
            self.cols.push(col);
        }
        self.schema = Some(std::sync::Arc::clone(schema));
    }
}

impl Scope {
    /// The fields `stmt` writes by name over a row it finds -- a `set`'s, an
    /// upsert's `else set`'s -- that a field list withholds from this token on
    /// some rows, where its `update` rules name fields or are transitions:
    /// [`Self::overwrites`] judges each as changed over a row that withholds it,
    /// whatever the row holds. Judged by the fields that differ alone, under
    /// `notes read(title)` and `notes update(title)` beside `notes read,update
    /// where owner = $jwt.sub`, `set notes {owner: 'bob'} where id = 2` was
    /// answered 200 where the note was bob's and 403 where it was not, in 0.2.0
    /// and 1.0.0-rc.1: a name a request, and nothing written to show for it.
    /// None for any other statement; a field every read rule grants is told an
    /// update rule reaching further as it was before field lists. Asked of a
    /// token whose rules name fields alone ([`Self::fielded`]).
    #[inline(never)]
    pub(super) fn guesses(&self, stmt: &Statement) -> Guesses {
        let (collection, set) = match stmt {
            Statement::Update {
                collection, set, ..
            } => (collection, set),
            Statement::Put {
                collection,
                else_set: Some(set),
                ..
            } => (collection, set),
            _ => return None,
        };
        let here = || self.rules.iter().filter(|r| r.covers(collection));
        let shown = |f: &str| always(here().filter(|r| r.ops & READ != 0), f);
        let keys = set.iter().map(|(key, _)| base(key));
        let mut hidden = keys.filter(|f| !shown(f)).peekable();
        hidden.peek()?;
        let mut named = Once::default();
        hidden.for_each(|f| named.add(f));
        let judged = |r: &Bound| r.ops & UPDATE != 0 && (r.fields.is_some() || r.transition);
        here().any(judged).then(|| named.owned().into())
    }

    /// Whether a read rule shows this token `field` of `row`, a document of the
    /// collection `schema` describes, as it stands.
    pub(super) fn shows(
        &self,
        schema: &Schema,
        row: &Document,
        field: &str,
        ctx: &EvalCtx,
    ) -> bool {
        let mut failed = Unanswered(None);
        let mut showing = (self.rules.iter())
            .filter(|r| r.ops & READ != 0 && r.covers(&schema.name) && View::grants(r, field));
        showing.any(|r| {
            r.filter()
                .is_none_or(|f| failed.admits(over(f, schema, &[], &mut Written(row, schema), ctx)))
        })
    }

    /// Whether `condition` -- a statement bound to `collection`'s writes,
    /// reading `new.<field>` and `old.<field>` -- reads a field this token
    /// is not shown on every row: one a read rule over the collection
    /// leaves out of its list, or any but `id` where no read rule reaches
    /// it. `Check::waking` then judges the token's write whether a row
    /// passed the condition or not: judged where one passed alone, its
    /// 403 against a 200 told the token the field's value
    /// (`docs/design/named-statements.md`, *A binding's authority*).
    pub(super) fn reads_unshown(&self, collection: &str, condition: &Expr) -> bool {
        fn walk(e: &Expr, unshown: &mut dyn FnMut(&str) -> bool) -> bool {
            if let Expr::Field(name) = e {
                let f = (name.strip_prefix(super::NEW))
                    .or_else(|| name.strip_prefix("old."))
                    .unwrap_or(name);
                return unshown(base(f));
            }
            let mut any = false;
            e.each_child(&mut |c| any = any || walk(c, unshown));
            any
        }
        let readers: Vec<&Bound> = (self.rules.iter())
            .filter(|r| r.ops & READ != 0 && r.covers(collection))
            .collect();
        walk(condition, &mut |f| {
            f != "id" && (readers.is_empty() || !readers.iter().all(|r| View::grants(r, f)))
        })
    }

    /// `resp` as this token is shown it: [`Self::shown_rows`] of its rows.
    pub fn shown(&self, mask: &Mask, db: &Database, resp: &mut Response) {
        if let Response::Rows(rs) = resp {
            self.shown_rows(mask, db, rs);
        }
    }

    /// Each row of `rs` with the fields of the read rules admitting it, the
    /// rest `null`; the fields no rule grants and those read for the rules
    /// alone taken off. `db` holds the schemas, for the collation a rule's
    /// comparison takes.
    pub fn shown_rows(&self, mask: &Mask, db: &Database, rs: &mut ResultSet) {
        let mut levels = mask.levels.iter();
        if let Some(l) = levels.next() {
            self.mask_level(l, db, &mut rs.columns, rs.rows.iter_mut().collect());
        }
        let mut nested = rs.nested.as_mut();
        for l in levels {
            let Some(n) = nested else { break };
            let rows = n.groups.iter_mut().flatten().collect();
            self.mask_level(l, db, &mut n.columns, rows);
            nested = n.nested.as_deref_mut();
        }
    }

    /// Each of `rows` of the collection `at` is of, read on `db` -- under
    /// the lock, or on a pin taken under it -- handed to `each` with the
    /// stored bytes of its fields as this token is shown it, in the
    /// schema's order ([`fennec_core::store::Store::field_bytes`]): every
    /// field a read rule grants, a `null`'s byte where no rule admitting
    /// the row lists it, as [`Self::shown_rows`] makes a whole row of them.
    /// No value is decoded but those a rule's filter reads, and those only
    /// where one rule shows a field another does not. What a live query's
    /// stream digests a row by, which it never sends (`sse::show`): read
    /// whole, masked and encoded again to be hashed, a row cost it about
    /// 0.4 us for each KB it shows (docs/design/access.md#field-lists).
    pub fn stored_rows(
        &self,
        at: &mut Stored,
        db: &Database,
        rows: &mut [Row],
        mut each: impl FnMut(&mut Row, &[&[u8]]),
    ) -> Result<()> {
        let c = db.collection(&at.collection)?;
        if !(at.schema.as_ref()).is_some_and(|s| std::sync::Arc::ptr_eq(s, &c.schema)) {
            at.lay_out(self, &c.schema);
        }
        let v = match at.maybe.is_empty() {
            true => None,
            false => View::of(self, &at.collection),
        };
        let read = v.as_ref().map(|v| v.over(Some(&c.schema)));
        let read = read.unwrap_or_default();
        let mut shows = vec![false; at.maybe.len()];
        let mut bytes: Vec<&[u8]> = Vec::with_capacity(at.places.len());
        for row in rows {
            bytes.clear();
            c.store.field_bytes(row.id, &at.places, &mut bytes)?;
            if let Some(v) = &v {
                let mut stored = StoredRow {
                    store: &c.store,
                    schema: &c.schema,
                    id: row.id,
                };
                if !admitted(v, &read, &at.maybe, &mut stored, &mut shows) {
                    for (b, col) in bytes.iter_mut().zip(&at.cols) {
                        if col.is_some_and(|k| !shows[k]) {
                            *b = &[fennec_core::codec::TAG_NULL];
                        }
                    }
                }
            }
            each(row, &bytes);
        }
        Ok(())
    }

    fn mask_level(
        &self,
        l: &Level,
        db: &Database,
        columns: &mut Vec<String>,
        mut rows: Vec<&mut Row>,
    ) {
        if l.idle {
            return;
        }
        let Some(v) = View::of(self, &l.collection) else {
            return;
        };
        let schema = db.collection(&l.collection).ok().map(|c| &*c.schema);
        let kept = columns.len().saturating_sub(l.added);
        // The fields a row may not show, a place each.
        let mut maybe: Vec<String> = Vec::new();
        let mut made = Made::of(&l.own);
        let cols: Vec<Col> = columns
            .iter()
            .enumerate()
            .map(|(j, c)| {
                if j >= kept {
                    return Col::Gone;
                }
                if made.next(c) {
                    return Col::Made;
                }
                if c == "id" {
                    return Col::Shown;
                }
                let b = base(c);
                if !v.granted(b) {
                    Col::Gone
                } else if v.everywhere(b) {
                    Col::Shown
                } else {
                    let k = match maybe.iter().position(|m| m == b) {
                        Some(k) => k,
                        None => {
                            maybe.push(b.to_string());
                            maybe.len() - 1
                        }
                    };
                    Col::If(k)
                }
            })
            .collect();
        if !maybe.is_empty() {
            let read = v.over(schema);
            let mut shows = vec![false; maybe.len()];
            for row in rows.iter_mut() {
                let mut at = Answered {
                    columns,
                    cols: &cols,
                    values: &row.values,
                    id: row.id,
                    schema,
                };
                if admitted(&v, &read, &maybe, &mut at, &mut shows) {
                    continue;
                }
                for (j, c) in cols.iter().enumerate() {
                    if let Col::If(k) = c {
                        if !shows[*k] {
                            row.values[j] = Value::Null;
                        }
                    }
                }
            }
        }
        if cols.iter().any(|c| matches!(c, Col::Gone)) {
            let keep = |j: usize| !matches!(cols[j], Col::Gone);
            let mut j = 0;
            columns.retain(|_| {
                j += 1;
                keep(j - 1)
            });
            for row in rows.iter_mut() {
                let mut j = 0;
                row.values.retain(|_| {
                    j += 1;
                    keep(j - 1)
                });
            }
        }
    }

    /// `schema` as this token is shown it -- by `\d`, `/collections`,
    /// `/_schema`, the MCP `schema` tool: the fields no read rule grants
    /// it taken out, and the indexes over them. `None` where it is shown
    /// whole.
    pub fn shown_schema(&self, schema: &Schema) -> Option<Schema> {
        let v = View::of(self, &schema.name)?;
        let mut out = schema.clone();
        out.fields.retain(|f| v.granted(&f.name));
        out.paths.retain(|p| v.granted(base(&p.name)));
        out.composites
            .retain(|c| c.keys.iter().all(|(k, _)| v.granted(base(k))));
        // Where a dropped field's values lie is the file's, not the
        // token's: a place among fields it is not shown.
        out.dropped.clear();
        Some(out)
    }

    /// Whether a read rule of this token over `collection` names the
    /// fields it shows, so a row it reads may hold a field it is not
    /// shown: [`View::of`]'s answer, asked with nothing built. A stream
    /// asks it, not its mask, whether to send a row written again that
    /// shows what it showed (`sse::Seen`): a list naming shown fields alone
    /// leaves no column to mask, and the row's writes are still everyone's.
    pub fn withholds(&self, collection: &str) -> bool {
        self.fielded
            && (self.rules.iter())
                .any(|r| r.ops & READ != 0 && r.covers(collection) && r.read_fields.is_some())
    }

    /// Asked of a place in `of` and a name, whether some read rule shows this
    /// token the field `name` of that collection, or the one a path reads
    /// into, in any row: the refusal of a statement naming it otherwise
    /// ([`hold`]), the same where the collection has no field of the name.
    /// Asked of names alone, for a REST request (`crate::path_refusal`), whose
    /// head holds thousands: each collection's rules are looked for once.
    pub(crate) fn shows_in<'a>(
        &'a self,
        of: &[&str],
    ) -> impl Fn(usize, &str) -> Result<()> + use<'a> {
        let views: Vec<Option<View>> = of.iter().map(|c| View::of(self, c)).collect();
        move |at, name| match &views[at] {
            Some(v) => v.named(name),
            None => Ok(()),
        }
    }

    /// A subscription's shape -- its `where` and its list -- as this token
    /// may hold it, before its read rules are ANDed in, and what the rows
    /// it is sent must not show.
    pub fn shaped(
        &self,
        collection: &str,
        filter: Option<Expr>,
        project: &mut Option<Vec<String>>,
    ) -> Result<(Option<Expr>, Option<Mask>)> {
        if !self.fielded {
            return Ok((filter, None));
        }
        let mut sel = Select {
            collection: collection.to_string(),
            filter,
            project: project.take(),
            ..Select::default()
        };
        let mask = hold(self, &mut sel, &[], false)?;
        *project = sel.project;
        Ok((sel.filter, mask))
    }
}
