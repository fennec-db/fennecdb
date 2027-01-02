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
//! other side goes on: `n = $1 or t = $1` is an answer ([`At::Either`]). A side
//! made of the statement's own values alone is worked out first, and what it
//! leaves is what is asked ([`Came`]): `$1 = '' or at >= $1` is a filter left
//! out.
//!
//! What answers one of several values -- a `coalesce`, a `case`, a `greatest`, a
//! `least` -- is asked by each ([`Asked::arms`]): of two kinds, it was compared,
//! put in order and chosen by the one of them a row happened on.
//!
//! What any row refuses, whatever it holds, is refused here too, before one is
//! read: a name a `where` compares that no field has, a function nobody knows.

use super::{Database, NoRow};
use crate::declared::cat;
use crate::error::{Error, Result};
#[cfg(feature = "statements")]
use crate::query::RowAccess;
use crate::query::{eval, truthy, Again, EvalCtx, Statement, AGGREGATES, EXPIRED};
use crate::query::{ArithOp, CmpOp, Column, Expr, Facet, JoinNames, Lookup, Named, Select, Sort};
use crate::schema::{split_path, Field, Schema};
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
        self.kinds_named(stmt, params, &placed, None, false)
            .map(drop)
    }

    /// [`Self::kinds_held`], and whether it is by the kinds of its parameters
    /// alone, whatever values of them they are.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub(super) fn kinds_told(&self, stmt: &Statement, params: &[Value]) -> Result<bool> {
        self.kinds_named(stmt, params, &placed, None, false)
            .map(|met| met & HANDED == 0)
    }

    /// [`Self::kinds_held`], each parameter called what `named` calls it: a
    /// definition's are its arguments and its claims, `declared` the type of
    /// each as it is defined ([`Asked::declared`]), `once` where no run of it is
    /// asked after. What the walk met.
    pub(super) fn kinds_named(
        &self,
        stmt: &Statement,
        params: &[Value],
        named: &dyn Fn(usize) -> String,
        declared: Option<Declared>,
        once: bool,
    ) -> Result<u8> {
        let of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        let asked = Asked {
            ctx: Some(&ctx),
            once,
            ..Asked::of(&of, params, named, declared)
        };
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
        let ctx = EvalCtx {
            params: &[],
            registry: &self.registry,
            clock: self.clock,
        };
        let asked = Asked {
            ctx: Some(&ctx),
            ..Asked::of(&of, &[], &placed, None)
        };
        asked.condition(&Over { rows, ..row }, e);
        asked.told().map(drop)
    }
}

/// [`Database::kinds_held`] of a condition a definition holds beside its
/// body and asks of no row: its `check`, of its parameters and its claims,
/// or its hook's, of the event, which is json. Each value is of the type
/// `declared`. As it is defined it is asked by those, each term of its `and` by
/// itself, for a run holds each; at a run, over the `row` it is asked of -- the
/// event, or none -- each comparison where the condition comes to it
/// ([`Asked::come`]), a text beside a time naming one or none by what `ctx`
/// holds.
#[cfg(feature = "statements")]
pub(super) fn condition_held(
    e: &Expr,
    row: Option<&mut dyn RowAccess>,
    ctx: &EvalCtx,
    named: &dyn Fn(usize) -> String,
    declared: Declared,
) -> Result<()> {
    let asked = Asked {
        ctx: Some(ctx),
        ..Asked::of(&|_| None, ctx.params, named, Some(declared))
    };
    let Some(row) = row else {
        let mut terms = Vec::new();
        e.conjuncts(&mut terms);
        for e in terms {
            asked.condition(&Over::row(""), e);
        }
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
    asked.condition(&Over::row(""), e);
    asked.told().map(drop)
}

/// Whether [`condition_held`] may refuse `e` at a run of its definition:
/// where its types do already, a definition stored before they were asked,
/// or where a text a run hands it stands beside a time. Of any other its
/// types answer for every run.
#[cfg(feature = "statements")]
pub(super) fn condition_asks(e: &Expr, declared: Declared) -> bool {
    let asked = Asked::of(&|_| None, &[], &placed, Some(declared));
    asked.condition(&Over::row(""), e);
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
    asked.condition(&Over::row(&schema.name), filter);
    asked.told().map(drop)
}

/// Whether `stmt` compares anything read off a row, or calls a function that
/// may be nobody's, and so has what [`Database::kinds_held`] asks, whatever its
/// parameters hold: what a caller asks it for, and keeps the statement for as it
/// was sent where it is about to change it.
pub fn compares_kinds(stmt: &Statement) -> bool {
    let asked = Asked::of(&|_| None, &[], &placed, None);
    asked.statement(stmt);
    asked.told().map_or(true, |met| met & ROW != 0)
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
/// Every kind a value is of.
const EVERY: Kinds = WRITTEN | TIME | BYTES;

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

/// Beside the kinds an expression may be of: that it answers one of several
/// values, its arms, and they are not all of one kind ([`Asked::arms`]).
const ARMS: Kinds = 1 << 14;
/// And that one of them may be of any and another is not, whose kind it hides
/// from a call around it, which asks each: `coalesce(coalesce(j.n, n), '0')` is
/// `coalesce(j.n, n, '0')`.
const HIDES: Kinds = 1 << 15;

/// What tells the rows of an expression's values apart, a group's keys and what
/// counts them distinct, and puts none in order.
const APART: [&str; 4] = [
    "group",
    "distinct",
    "approx_count_distinct",
    "hll_accumulate",
];

/// The most values a statement's arms are asked with ([`Asked::spent`]): asked
/// once each, as nearly every statement's are, some megabytes of text.
const MAX_WORK: usize = 1 << 20;

/// What each function answers: one kind whatever it is given, or its
/// arguments' ([`FIRST`] and those after it). One not here may answer any, and
/// is asked nothing but whether there is one ([`Asked::called`]). Those called
/// most are first: each is looked for from there.
const ANSWERS: [(&str, u16); 33] = [
    ("count", NUMBER as u16),
    ("sum", NUMBER as u16),
    ("max", FIRST as u16),
    ("min", FIRST as u16),
    ("coalesce", HELD as u16),
    ("lower", FIRST as u16),
    ("avg", NUMBER as u16),
    ("len", NUMBER as u16),
    // `count(distinct f)`'s argument, as the parser makes it.
    ("distinct", FIRST as u16),
    ("approx_count_distinct", NUMBER as u16),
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
    ("first", FIRST as u16),
    ("last", FIRST as u16),
    ("upper", FIRST as u16),
    ("bucket", CLOCK as u16),
    ("greatest", EACH as u16),
    ("least", EACH as u16),
    ("case", THENS as u16),
];

/// What [`ANSWERS`] says of the function `name`, 0 for one it has not.
fn answered(name: &str) -> Kinds {
    let mut rows = ANSWERS.iter();
    rows.find(|(n, _)| *n == name)
        .map_or(0, |(_, k)| Kinds::from(*k))
}

/// Whether `e` answers one of the values it holds: a `coalesce`, a `case`, a
/// `greatest` or a `least`, or a function that answers what one of them does.
fn armed(e: &Expr) -> bool {
    let Expr::Call(name, args) = e else {
        return false;
    };
    match answered(name) {
        FIRST => args.first().is_some_and(armed),
        of => matches!(of, HELD | EACH | THENS),
    }
}

/// One of the values an expression answers, as [`Asked::arms`] finds them.
struct Arm<'a, 't> {
    e: &'a Expr,
    /// Its kinds: of one alone, or nothing is asked of it ([`Arm::says`]).
    of: Kinds,
    /// What a field or a definition's parameter is declared as.
    ty: Option<&'t DataType>,
    /// What it holds, where it is a value written or handed over.
    v: Option<&'a Value>,
    /// Whether it is of the statement's own values, and no row's.
    own: bool,
}

impl Arm<'_, '_> {
    /// Whether it is of one kind: a json field's may be of any, and a null's is
    /// none.
    fn says(&self) -> bool {
        (self.of & EVERY).is_power_of_two()
    }

    /// The kind an order puts it by (`Value::cmp_value`), where a time is a
    /// number and bytes a text.
    fn rank(&self) -> Kinds {
        match self.of & EVERY {
            TIME => NUMBER,
            BYTES => TEXT,
            of => of,
        }
    }
}

/// Whether `name` is a function of the engine's that answers by what it is
/// given alone, or by the statement's one time. None of an aggregate, which
/// answers by its group, of `expired()`, which reads the row's time, and of
/// one an embedder registered, a random draw for all that is known of it.
pub(crate) fn answers_alike(name: &str) -> bool {
    !AGGREGATES.contains(&name) && name != EXPIRED && ANSWERS.iter().any(|(n, _)| *n == name)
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
    /// Whether what is defined is asked now and at no run of it: a binding's
    /// body, whose rows are.
    once: bool,
    /// What a statement's own values are worked out by ([`Asked::come`]), and
    /// the functions there are: none where no database is at hand.
    ctx: Option<&'a EvalCtx<'a>>,
    /// At a run of a condition, whether a part of it holds: what stands before
    /// a comparison in an `or`, an `and` or a `case` decides whether it is
    /// asked, as [`eval`] works it out ([`Asked::come`]).
    #[cfg(feature = "statements")]
    holds: Option<Holds<'a>>,
    /// Whether the rows are a source's ([`kinds_held_over`]).
    source: bool,
    /// The names of the SQL join that is walked ([`Asked::unheld`]).
    join: Cell<Option<&'a JoinNames>>,
    /// What the walk met: [`ROW`] and those after it.
    met: Cell<u8>,
    /// How many values it worked out the kinds of ([`Asked::spent`]).
    work: Cell<usize>,
    /// Whether it met a call that answers one of several values: until it does,
    /// nothing is asked by its arms.
    met_arms: Cell<bool>,
    /// The first refusal, which the walk goes on past: carried up through each
    /// of its calls, it was a third of their code in the browser module.
    no: Cell<Option<Error>>,
    /// And the first of what is an error at any row that comes to it, which a
    /// side after it that decides takes back no more than it does at the run.
    fails: Cell<Option<Error>>,
    /// The sides last found to be of two kinds, for a refusal to say: what is
    /// read off a row, and what stands beside it, none where nothing could.
    odd: Cell<Option<(&'a Expr, Option<&'a Expr>)>>,
    /// And the value that is of the other, one a list holds among them.
    value: Cell<Option<&'a Value>>,
}

/// Something read off a row was compared, or a function called that may be
/// nobody's ([`compares_kinds`]).
const ROW: u8 = 1;
/// A comparison whose answer hangs on what a value handed over holds, not on
/// its kind alone: a text beside a time, a list beside bytes or a vector, and
/// what stands beside a side worked out of the statement's own values. And one
/// that hangs on an index, `expired()`.
const HANDED: u8 = 2;
/// A definition's parameter that is json, which its type tells no kind of.
const OPEN: u8 = 4;
/// A text beside a time that names none ([`Asked::named_time`]).
const SOON: u8 = 8;
/// A side made of the statement's own values was worked out, and a comparison
/// its types decide was let by beside another: met both, by other values the
/// second may stand by itself, and its answer hangs on them ([`Asked::told`]).
const WORKED: u8 = 16;
const PASSED: u8 = 32;
/// [`Asked::no`] and [`Asked::fails`] hold a refusal.
const REFUSED: u8 = 64;
const FAILS: u8 = 128;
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

/// What a condition comes to, by what it is made of: a statement's to one of the
/// four, a definition's to each that a call may make of it.
#[derive(Clone, Copy)]
struct Came<'a> {
    to: u8,
    /// The first comparison it finds nothing by, where it may come to [`NONE`].
    odd: Option<&'a Expr>,
}
/// Every row, and no row, by the statement's own values.
const YES: u8 = 1;
const NO: u8 = 2;
/// What each row says.
const ROWS: u8 = 4;
/// No row, by a comparison its types decide, let by where it stands.
const NONE: u8 = 8;

impl Came<'_> {
    const ROWS: Came<'static> = Came::of(ROWS);

    const fn of(to: u8) -> Came<'static> {
        Came { to, odd: None }
    }
}

/// What an `or`, or an `and`, comes to by what its sides `a` and `b` do. The two
/// that decide nothing beside each other and what leaves them: an `or` goes on by
/// its rows, and an `and` finds none by either side.
fn joined(a: u8, b: u8, or: bool) -> u8 {
    let (decides, leaves) = if or { (YES, NO) } else { (NO, YES) };
    let mut to = (a | b) & decides | a & b & leaves;
    let (more, less) = if or { (ROWS, NONE) } else { (NONE, ROWS) };
    for (of, beside) in [(more, more | less | leaves), (less, less | leaves)] {
        if a & of != 0 && b & beside != 0 || b & of != 0 && a & beside != 0 {
            to |= of;
        }
    }
    to
}

/// What the `not` of one that comes `to` does.
fn turned(to: u8) -> u8 {
    to & ROWS | (to & YES) << 1 | (to & NO) >> 1
}

/// Whether `e` is made of its statement's own values alone. A side that begins
/// with a field, as nearly each does, is told by it.
fn own(e: &Expr) -> bool {
    match e {
        Expr::Cmp(_, a, _) | Expr::In(a, _) | Expr::InParam(a, _) | Expr::IsNull(a)
            if matches!(**a, Expr::Field(_)) =>
        {
            false
        }
        e => e.same_every_row(),
    }
}

/// What an expression's names are read as.
struct Over<'o, 'a> {
    /// The collection whose fields they are.
    collection: &'o str,
    /// Its schema, looked up by its name once a field is asked for.
    schema: Cell<Option<Option<&'a Schema>>>,
    /// What a `having` names before its rows' fields.
    list: Option<Listed<'o, 'a>>,
    /// The columns a `get` of rows works out, whose names an `order` reads for
    /// them (`Select::order_by_items`): for a refusal to say.
    shown: &'a [Column],
    /// What a field's name may stand after: `new.` in an upsert's values,
    /// `old.` too in a binding's condition.
    rows: &'o [&'o str],
    /// Whether it is a `where` that is read, whose names no one else holds to its
    /// fields before a row is ([`Asked::unheld`]).
    picks: Cell<bool>,
    /// Whether it is a `lookup` level's rows.
    below: bool,
}

/// The columns of a `having`'s list by their names, the kinds of each and what it is
/// worked out of, and the `row`s whose fields they read and its aggregates fold.
struct Listed<'o, 'a> {
    named: &'o Named<'o>,
    columns: &'o [(Kinds, &'a Expr)],
    /// The groups' keys, for one written again.
    again: Again,
    row: &'o Over<'o, 'a>,
}

impl<'o, 'a> Over<'o, 'a> {
    fn row(collection: &'o str) -> Over<'o, 'a> {
        Over {
            collection,
            schema: Cell::new(None),
            list: None,
            shown: &[],
            rows: &[],
            picks: Cell::new(false),
            below: false,
        }
    }

    /// The column `name` is, of the list a `having` names.
    fn column(&self, name: &str) -> Option<(Kinds, &'a Expr)> {
        let list = self.list.as_ref()?;
        list.columns.get(list.named.at(name)?).copied()
    }

    /// What the names in `e` are read as: an aggregate folds the rows' fields,
    /// `having max(n) > 5` that of `n`, whatever the list calls `n`, and a key
    /// written again is worked out of them.
    #[inline]
    fn within(&self, e: &Expr) -> &Over<'o, 'a> {
        match (&self.list, e) {
            (Some(list), Expr::Call(name, _)) if AGGREGATES.contains(&&**name) => list.row,
            (Some(list), e) if list.again.key(e).is_some() => list.row,
            _ => self,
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
            once: false,
            ctx: None,
            #[cfg(feature = "statements")]
            holds: None,
            source: false,
            join: Cell::new(None),
            met: Cell::new(0),
            work: Cell::new(0),
            met_arms: Cell::new(false),
            no: Cell::new(None),
            fails: Cell::new(None),
            odd: Cell::new(None),
            value: Cell::new(None),
        }
    }

    /// What the walk refused, or what it met.
    fn told(self) -> Result<u8> {
        let met = self.met.get();
        match self.no.into_inner().or(self.fails.into_inner()) {
            Some(e) => Err(e),
            None if met & (WORKED | PASSED) == WORKED | PASSED => Ok(met | HANDED),
            None => Ok(met),
        }
    }

    fn met(&self, what: u8) {
        self.met.set(self.met.get() | what);
    }

    /// Counts `n` more of the values the walk works out the kinds of.
    fn count(&self, n: usize) {
        self.work.set(self.work.get().saturating_add(n));
    }

    /// Whether they are too many to ask one more by its arms, refused then: what
    /// stands in a `greatest` is worked out for each it stands in, and a `case` of
    /// a thousand times is compared with each a list holds, under the database's
    /// lock.
    fn spent(&self) -> bool {
        let spent = self.work.get() > MAX_WORK;
        if spent {
            self.say(REFUSED, || {
                Error::Query(format!(
                    "too many values to compare in `coalesce`, `case`, `greatest` and `least`: at \
                     most {MAX_WORK}"
                ))
            });
        }
        spent
    }

    /// Refuses the statement by what `why` says, of its `kind`, [`REFUSED`] or
    /// [`FAILS`], where nothing did before: one that is taken back leaves an
    /// error at the row that came after it, and that one all after it.
    fn say(&self, kind: u8, why: impl FnOnce() -> Error) {
        if self.met.get() & (kind | FAILS) == 0 {
            let to = if kind == FAILS { &self.fails } else { &self.no };
            to.set(Some(why()));
            self.met(kind);
        }
    }

    /// Takes back what of `kinds` was refused since the walk had met `was`, as of
    /// a comparison no run comes to by these values, or by others handed over.
    fn forget(&self, was: u8, kinds: u8) {
        let met = self.met.get();
        let gone = met & !was & kinds;
        if gone == 0 {
            return;
        }
        self.met.set(met & !gone | HANDED);
        if gone & REFUSED != 0 {
            self.no.set(None);
        }
        if gone & FAILS != 0 {
            self.fails.set(None);
        }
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
            self.picks(&row, f);
        }
        for (_, e) in set {
            self.expr(&row, e, At::Alone);
        }
        if let Some(p) = pick {
            self.keys(&row, &p.order);
        }
    }

    /// A `where` over `row`.
    fn picks(&self, row: &Over<'_, 'a>, f: &'a Expr) {
        row.picks.set(true);
        self.condition(row, f);
        row.picks.set(false);
    }

    /// `e`, which chooses rows, or whether a statement runs.
    fn condition(&self, over: &Over<'_, 'a>, e: &'a Expr) {
        self.expr(over, e, At::Alone);
        self.test(over, e);
    }

    /// The keys of an `order` of rows, whose fields a name in one is, whatever a
    /// list calls something. A name alone that is a column's was read for what the
    /// column is worked out of.
    fn keys(&self, over: &Over<'_, 'a>, order: &'a [Sort]) {
        for e in order.iter().filter_map(|s| s.expr.as_ref()) {
            self.expr(over, e, At::Alone);
            if self.met_arms.get() {
                self.ranks(over, e, "order");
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
            pairs: _,
            flat,
        } = s;
        // An inner `get` a join is read as is over a table of its own.
        let names = flat.as_ref().and_then(|f| f.names.as_deref());
        let outer = self.join.get();
        self.join.set(names.or(outer));
        // A list that aggregates or a plain one, never both.
        let list = match aggregate.is_empty() {
            true => computed,
            false => aggregate,
        };
        let mut above = Over {
            shown: computed,
            ..Over::row(collection)
        };
        self.level(&above, filter, list, group, having, order);
        for Facet {
            rest,
            field: _,
            top: _,
            ranges: _,
            disjunctive: _,
        } in facets
        {
            if let Some(Some(e)) = rest {
                self.condition(&Over::row(collection), e);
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
            on,
            parent,
            project: _,
            limit: _,
            offset: _,
            required: _,
        }) = level
        {
            let row = Over {
                below: true,
                ..Over::row(collection)
            };
            self.level(&row, filter, aggregate, group, having, order);
            // A join's rows, each table's found by the one's before it.
            if flat.is_some() {
                for (key, found) in on.iter().zip(parent) {
                    self.paired((&row, key), (&above, found));
                }
            }
            above = row;
            level = next.as_deref();
        }
        self.join.set(outer);
    }

    /// What a select and a `lookup` level both hold, by the fields of its
    /// own collection.
    fn level(
        &self,
        row: &Over<'_, 'a>,
        filter: &'a Option<Expr>,
        list: &'a [Column],
        group: &'a [Expr],
        having: &'a Option<Expr>,
        order: &'a [Sort],
    ) {
        if let Some(f) = filter {
            self.picks(row, f);
        }
        for c in list {
            self.expr(row, &c.expr, At::Alone);
        }
        for g in group {
            self.expr(row, g, At::Alone);
        }
        if group.is_empty() {
            self.keys(row, order);
        }
        if having.is_some() || !group.is_empty() && self.met_arms.get() {
            self.columns(row, list, group, having, order);
        }
    }

    /// What names the columns of `list`: its groups' keys, an `order` over groups,
    /// which names nothing else, and a `having`, beside its keys' fields and, within
    /// an aggregate, the rows'.
    #[inline(never)]
    fn columns(
        &self,
        row: &Over<'_, 'a>,
        list: &'a [Column],
        group: &'a [Expr],
        having: &'a Option<Expr>,
        order: &'a [Sort],
    ) {
        let named = Named::new(list, list.len());
        // As the rows are grouped by it (`query::group_keys`).
        let key = |g: &'a Expr| match g {
            Expr::Field(n) => named.at(n).and_then(|i| list.get(i)).map_or(g, |c| &c.expr),
            _ => g,
        };
        if self.met_arms.get() {
            for g in group {
                self.ranks(row, key(g), "group");
            }
            for s in order {
                if let Some(c) = named.at(&s.field).and_then(|i| list.get(i)) {
                    self.ranks(row, &c.expr, "order");
                }
            }
        }
        let Some(h) = having else { return };
        // Each once, however often it is named.
        let mut columns = Vec::with_capacity(list.len());
        for c in list {
            columns.push((self.kinds(row, &c.expr), &c.expr));
        }
        // A key that is a field is read before a column of its name: `select k as g,
        // max(n) as k .. group g having k > 1`.
        for k in group.iter().map(key) {
            let Expr::Field(f) = k else { continue };
            match named.at(f).and_then(|i| columns.get_mut(i)) {
                Some(c) if !std::ptr::eq(c.1, k) => *c = (self.kinds(row, k), k),
                _ => {}
            }
        }
        let keys: Vec<&Expr> = group.iter().map(key).collect();
        let over = Over {
            list: Some(Listed {
                named: &named,
                columns: &columns,
                again: Again::of(&keys, h),
                row,
            }),
            schema: row.schema.clone(),
            below: row.below,
            ..Over::row(row.collection)
        };
        self.condition(&over, h);
    }

    /// `e`, or a part of it, asked where it stands, and what it comes to.
    ///
    /// A leaf is passed over where it stands: a `set` by its id holds
    /// nothing else, and a call each was a third of what it is asked. The
    /// rest stays out of line, or this is the recursion and a leaf its call.
    #[inline]
    fn expr(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> Came<'a> {
        match e {
            Expr::Field(_) | Expr::Lit(_) | Expr::Param(_) => Came::ROWS,
            e => self.under(over, e, at),
        }
    }

    /// [`Self::expr`] of what others hang on -- a side of an `and` or an `or`,
    /// what a `not` is of, what a `case` chooses by -- worked out where it is made
    /// of the statement's own values. What an `and`, an `or` or a `not` comes to,
    /// its own sides have said.
    fn side(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> Came<'a> {
        let came = self.expr(over, e, at);
        match e {
            Expr::And(..) | Expr::Or(..) | Expr::Not(..) => came,
            _ if came.to == NONE => came,
            e => {
                self.test(over, e);
                Came::of(self.come(e))
            }
        }
    }

    /// `e`, a condition or a side of one, by the kinds of its arms where it is a
    /// value alone: `coalesce(done, 'false')` held for the row of a null, whose
    /// text is not empty. A comparison is passed over where it stands, as
    /// [`Self::expr`] passes a leaf over.
    #[inline(always)]
    fn test(&self, over: &Over<'_, 'a>, e: &'a Expr) {
        if self.met_arms.get() && matches!(e, Expr::Call(..) | Expr::Field(_)) {
            self.tested(over, e);
        }
    }

    #[inline(never)]
    fn tested(&self, over: &Over<'_, 'a>, e: &'a Expr) {
        let column = over.list.is_some() && matches!(e, Expr::Field(_));
        if (armed(e) || column) && self.several(over, e) {
            self.settle(over, e, (e, 0), (e, 0));
        }
    }

    /// `e`, which `by` puts rows in order by, takes the first of, or tells apart
    /// ([`APART`]).
    fn ranks(&self, over: &Over<'_, 'a>, e: &'a Expr, by: &str) {
        if armed(e) && self.several(over, e) {
            self.ranked(over, e, by);
        }
    }

    /// Whether the arms of `e`, which stands beside nothing, are of several
    /// kinds, a time and a number being one there.
    fn several(&self, over: &Over<'_, 'a>, e: &Expr) -> bool {
        self.met(ROW);
        if self.spent() {
            return false;
        }
        let of = self.kinds(over, e);
        of & ARMS != 0 && of & EVERY & !(NUMBER | TIME) != 0
    }

    /// Refuses `e` where two of its arms are of kinds an order puts apart, one
    /// before the other whatever they hold: the row never seen came after every
    /// other under `order by coalesce(seen, '1970-01-01')`, a text after every
    /// time. A row's is one of the two where there is one ([`Self::apart`]).
    ///
    /// And where a group or a `distinct` would tell one moment from itself, a time
    /// from a text that names one: `group by coalesce(at, '2026-01-05T00:00:00Z')`
    /// answered two rows whose keys are written alike. A text that names none is
    /// a label, and a group of its own.
    #[cold]
    #[inline(never)]
    fn ranked(&self, over: &Over<'_, 'a>, e: &'a Expr, by: &str) {
        let mut arms = Vec::new();
        self.arms(over, e, &mut arms);
        let mut say = arms.iter().filter(|a| a.says());
        let apart = APART.contains(&by);
        let one = say.clone().find(|a| match apart {
            true => a.of & EVERY == TIME,
            false => !a.own,
        });
        let Some(one) = one.or_else(|| say.clone().find(|_| !apart)) else {
            return;
        };
        let other = say.find(|a| match apart {
            true => a.own && a.of & EVERY == TEXT && self.read(a).is_some(),
            false => a.rank() != one.rank(),
        });
        if let Some(other) = other {
            self.mixed(over, e, one, other, Some(by));
        }
    }

    /// The time `a` says, where what it holds is known here: a text that names
    /// one, or a whole number of milliseconds. Of one handed over, each asks.
    fn read(&self, a: &Arm) -> Option<Value> {
        if matches!(a.e, Expr::Param(_)) && a.of & TEXT != 0 {
            self.met(HANDED);
        }
        a.v?.clone().coerce(&DataType::Timestamp).ok()
    }

    /// Whether what a `greatest` or a `least` chooses among may each be compared
    /// with the others, as it compares them.
    fn chosen(&self, over: &Over<'_, 'a>, e: &'a Expr) -> bool {
        if !self.several(over, e) {
            return true;
        }
        let mut arms = Vec::new();
        self.arms(over, e, &mut arms);
        self.apart(&arms, true, false).is_none()
    }

    /// Each comparison held to sides that may decide it by what they hold,
    /// and refused where their types do, alike for every row, but where it
    /// finds nothing beside another in an `or`.
    #[inline(never)]
    fn under(&self, over: &Over<'_, 'a>, e: &'a Expr, at: At) -> Came<'a> {
        let over = over.within(e);
        let came = match e {
            Expr::Cmp(_, a, b) if self.plain(over, a, b) => return Came::ROWS,
            Expr::And(a, b) => return self.both(over, a, b, false, at),
            Expr::Or(a, b) => return self.both(over, a, b, true, at),
            Expr::Not(a) => {
                return Came::of(turned(self.side(over, a, At::Not).to));
            }
            e if self.may(over, e, at) => Came::ROWS,
            e => self.stands(over, e, at),
        };
        // What a function is handed, or a sum is of, stands by itself, and so
        // do the conditions of a `case` and its values: one that finds nothing
        // goes on by the `else`, whatever that says.
        let below = match e {
            Expr::Call(..) | Expr::Arith(..) if at != At::Not => At::Alone,
            _ => At::Not,
        };
        match e {
            Expr::Call(name, args) if name == "case" => self.case(over, args, below),
            e => e.each_child(&mut |c| {
                self.expr(over, c, below);
            }),
        }
        came
    }

    /// `odd`, a comparison its types decide, where it stands: let by as one that
    /// finds nothing, or refused. What a type is true of for every row, a `!=` or
    /// an order, is refused beside another in an `or` too, and so is `like`, an
    /// error at the first row it meets.
    fn stands(&self, over: &Over<'_, 'a>, odd: &'a Expr, at: At) -> Came<'a> {
        let finds = match odd {
            Expr::Cmp(op, ..) => *op == CmpOp::Eq,
            Expr::Call(..) => false,
            _ => true,
        };
        if at == At::Either && finds {
            self.met(PASSED);
            let (to, odd) = (NONE, Some(odd));
            return Came { to, odd };
        }
        self.refuse(over, odd);
        Came::ROWS
    }

    /// The two sides of an `or`, or of an `and`. What one made of the statement's
    /// own values decides, or in a definition may, the other is not asked for,
    /// and what it leaves stands where the whole does: `$1 = '' or at >= $1`
    /// handed `''` is every row, and handed another text `at >= $1` alone. One
    /// that finds nothing by either side is refused by its first.
    fn both(&self, over: &Over<'_, 'a>, a: &'a Expr, b: &'a Expr, or: bool, at: At) -> Came<'a> {
        let side = if or && at == At::Alone {
            At::Either
        } else {
            at
        };
        let was = self.met.get();
        let first = self.side(over, a, side);
        let between = self.met.get();
        let then = self.side(over, b, side);
        // Each row decides both, as with nearly every two.
        if first.to | then.to == ROWS {
            return Came::ROWS;
        }
        let decides = if or { YES } else { NO };
        if first.to & decides != 0 {
            self.forget(between, REFUSED | FAILS);
        }
        // The first is worked out before it, so an error there stays, and so does
        // what a definition compares of its own values, asked by their types.
        if then.to & decides != 0 && !(self.defines() && own(a)) {
            self.forget(was, REFUSED);
        }
        let to = joined(first.to, then.to, or);
        match first.odd.or(then.odd) {
            Some(odd) if to == NONE => self.stands(over, odd, at),
            odd => Came { to, odd },
        }
    }

    /// A `case`: its conditions and its values in turn, and its `else`. A
    /// condition made of the statement's own values chooses for every row, and
    /// what it passes over, or in a definition may, is not asked for.
    fn case(&self, over: &Over<'_, 'a>, args: &'a [Expr], at: At) {
        let mut args = args.iter();
        let mut chosen = false;
        while let Some(when) = args.next() {
            let was = self.met.get();
            let then = args.next();
            // With no `then` it is the `else`, a value as they are.
            let to = match then {
                Some(_) => self.side(over, when, at).to,
                None => self.expr(over, when, at).to,
            };
            if chosen {
                self.forget(was, REFUSED | FAILS);
            }
            let Some(then) = then else {
                return;
            };
            let was = self.met.get();
            self.expr(over, then, at);
            if chosen || to & NO != 0 {
                self.forget(was, REFUSED | FAILS);
            }
            chosen |= to & YES != 0;
        }
    }

    /// What `e` comes to where it is made of the statement's own values alone,
    /// worked out as [`eval`] works it out of a row: what is an error then is the
    /// run's to say. At a run of a condition any part of it is worked out.
    fn come(&self, e: &Expr) -> u8 {
        let is = |is: bool| if is { YES } else { NO };
        #[cfg(feature = "statements")]
        if let Some(holds) = self.holds {
            return holds(e).map_or(ROWS, is);
        }
        if !own(e) {
            return ROWS;
        }
        self.met(WORKED);
        // By what a call of a definition hands it, or the time it runs at.
        let later = self.defines() && (e.max_param() > 0 || e.calls_now());
        let ctx = self.ctx.filter(|_| !later);
        match ctx.and_then(|ctx| eval(e, &mut NoRow, ctx).ok()) {
            Some(v) => is(truthy(&v)),
            None if self.defines() && !self.once => YES | NO,
            None => ROWS,
        }
    }

    /// [`Asked::come`] of a condition, by its sides where it has them, which
    /// were asked where it stands.
    fn comes(&self, e: &Expr) -> u8 {
        match e {
            Expr::And(a, b) => joined(self.comes(a), self.comes(b), false),
            Expr::Or(a, b) => joined(self.comes(a), self.comes(b), true),
            Expr::Not(a) => turned(self.comes(a)),
            e => self.come(e),
        }
    }

    /// Whether `a` is a field and `b` a value of its own kind, as in nearly
    /// every comparison, let by for less than half of what the rest take.
    fn plain(&self, over: &Over<'_, 'a>, a: &Expr, b: &Expr) -> bool {
        let (Expr::Field(name), Some(v)) = (a, self.given(b)) else {
            return false;
        };
        self.met(ROW);
        let of = match over.list {
            None => self.field(over, name).map_or(0, of_type),
            Some(_) => self.kinds(over, a),
        };
        of & of_value(v) & PLAIN != 0 && of & ARMS == 0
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
                let equal = matches!(op, CmpOp::Eq | CmpOp::Ne);
                // A statement's own two values are one answer whatever a row holds.
                return self.given(a).is_some() && self.given(b).is_some()
                    || self.compared(over, e, (a, self.kinds(over, a)), b, equal);
            }
            Expr::Like(..) => return self.texts(over, e),
            Expr::Call(name, args) => {
                if name == "like" || name == "ilike" {
                    return self.texts(over, e);
                }
                let by = answered(name);
                if by >= HELD {
                    self.met_arms.set(true);
                }
                if by == 0 || name == EXPIRED {
                    self.called(over, name, args.len());
                }
                // What these put rows in order by, `first(e by k)` by its `k`, or
                // tell apart, before what they are handed is walked.
                if let (true, Some(k @ Expr::Call(..))) = (by <= FIRST, args.last()) {
                    let ranks = match &**name {
                        "max" | "min" => true,
                        "first" | "last" => args.len() == 2,
                        name => APART.contains(&name),
                    };
                    if ranks {
                        self.ranks(over, k, name);
                    }
                }
                return by != EACH || self.chosen(over, e);
            }
            Expr::InSelect(a, sel) => {
                self.select(sel);
                // In a `having` it is answered nowhere, and refused as that:
                // asked of a column of its left side's name, it was told of two
                // ints that nothing joins them.
                if over.list.is_some() {
                    return true;
                }
                self.met(ROW);
                let inner = Over::row(&sel.collection);
                let (of, its) = (self.kinds(over, a), self.answers(&inner, sel));
                if let (true, Expr::Field(f), Some([key])) =
                    (sel.pairs, &**a, sel.project.as_deref())
                {
                    self.paired((&inner, key), (over, f));
                }
                let Some((of, its)) = self.settled(over, e, (a, of), (e, its)) else {
                    return true;
                };
                return match self.given(a) {
                    Some(_) => self.beside(e, its, a, 0, true),
                    None => self.beside(a, of, e, its, true),
                };
            }
            Expr::In(a, items) => {
                // Its kinds once, however many it lists.
                let mut of = self.kinds(over, a);
                let own = self.given(a).is_some();
                if !own {
                    self.met(ROW);
                    match self.settled(over, e, (a, of), (e, 0)) {
                        Some((k, _)) => of = k,
                        None => return true,
                    }
                }
                for i in items {
                    let same = |v: &Value| own || of & of_value(v) & PLAIN != 0;
                    let same = self.given(i).is_some_and(same);
                    if (same || self.compared(over, e, (a, of), i, true)) == one {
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
                let Some((of, _)) = self.settled(over, e, (a, of), (e, 0)) else {
                    return true;
                };
                return list & (LIST | VECTOR) == 0 || self.beside(a, of, e, its, true);
            }
            Expr::InParam(a, i) => (&**a, self.params.get(*i)),
            Expr::Has(a, b) => match self.given(a) {
                Some(list) => (&**b, Some(list)),
                None => {
                    self.met(ROW);
                    let (of, its) = (self.kinds(over, a), self.kinds(over, b));
                    let Some((of, its)) = self.settled(over, e, (a, of), (b, its)) else {
                        return true;
                    };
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
        let Some((of, _)) = self.settled(over, e, (what, of), (e, 0)) else {
            return true;
        };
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

    /// Refuses a call of a function nobody knows, `name` one [`ANSWERS`] has not,
    /// or of `expired()` where no row expires, as the first row of a collection
    /// that is there refuses it.
    fn called(&self, over: &Over<'_, 'a>, name: &str, n: usize) {
        let expired = name == EXPIRED;
        self.met(ROW);
        let expires = |s: &Schema| s.fields.iter().any(|f| f.index.ttl().is_some());
        let here = match self.schema(over) {
            Some(schema) if expired && expires(schema) => {
                // Asked each time: the number a verdict is kept by is of the
                // types alone (`Names::typed`), and an index comes and goes.
                self.met(HANDED);
                return;
            }
            Some(_) => true,
            // Beside a body, of no collection.
            None => over.collection.is_empty(),
        };
        if let (Some(ctx), true) = (self.ctx, here) {
            if let Err(why) = ctx.registry.callable(name, n) {
                self.say(FAILS, || why);
            }
        }
    }

    /// Refuses `name`, which a `where` compares and its rows hold no field for, in
    /// the words its first row does, or a definition's. Not of a table of a SQL
    /// join, whose names the engine holds to its tables' fields before a row is
    /// read (`Database::join_names`), in words that tell a token no other table's.
    #[cold]
    #[inline(never)]
    fn unheld(&self, over: &Over<'_, 'a>, name: &str) {
        let (true, Some(schema)) = (over.picks.get(), self.schema(over)) else {
            return;
        };
        let Err(why) = super::source_or_err(schema, name, "") else {
            return;
        };
        let joined = |n: &JoinNames| n.tables.iter().any(|(_, c)| c == over.collection);
        if matches!(why, Error::NotFound(_)) && self.join.get().is_some_and(joined) {
            return;
        }
        self.say(FAILS, || match self.defines() {
            true => Error::Query(format!("`{}` holds no field `{name}`", over.collection)),
            false if over.below => super::in_level(why, over.collection),
            false => why,
        });
    }

    /// The one column an inner `get` answers: a field by its own name, whatever
    /// name it is given and whether it is a group's key, or what is worked out by
    /// the name of its column and what of. None for a `highlight`.
    fn column<'e>(&self, sel: &'e Select) -> Option<(&'e str, Option<&'e Expr>)> {
        let (name, made) = match (&sel.aggregate[..], sel.project.as_deref()) {
            ([c], _) => (&*c.name, Some(&c.expr)),
            (_, Some([name])) if sel.marks.is_empty() => {
                let made = sel.computed.iter().find(|c| c.name == *name);
                (&**name, made.map(|c| &c.expr))
            }
            _ => return None,
        };
        Some(match made {
            Some(Expr::Field(field)) => (field, None),
            made => (name, made),
        })
    }

    /// The type of that column of `inner`, where it is a field's or its `id`.
    fn typed(&self, inner: &Over<'_, 'a>, sel: &Select) -> Option<&'a DataType> {
        match self.column(sel)? {
            (name, None) => self.of_field(inner, name),
            _ => None,
        }
    }

    /// And its kinds: any where nothing tells, as of a path, and of a collection
    /// that is not there.
    fn answers(&self, inner: &Over<'_, 'a>, sel: &Select) -> Kinds {
        match self.column(sel) {
            Some((name, None)) => self.of_field(inner, name).map_or(ANY, of_type),
            Some((_, Some(e))) if self.schema(inner).is_some() => self.kinds(inner, e),
            _ => ANY,
        }
    }

    /// The type of `name`, a field of `inner` as it stands or its `id`.
    fn of_field(&self, inner: &Over<'_, 'a>, name: &str) -> Option<&'a DataType> {
        let schema = self.schema(inner)?;
        match name {
            "id" => Some(&DataType::Int),
            name => schema.field(name).map(|f| &f.ty),
        }
    }

    /// Notes what a refusal says: `side` can be nothing of what stands
    /// beside it, `other`, or is nothing its comparison takes.
    #[cold]
    #[inline(never)]
    fn odd(&self, side: &'a Expr, other: Option<&'a Expr>) -> bool {
        self.odd.set(Some((side, other)));
        false
    }

    /// Whether `a`, of the kinds `of`, beside `b` under `e` hangs on what a row
    /// holds: by order, or `equal`, by `=` and `!=`.
    fn compared(
        &self,
        over: &Over<'_, 'a>,
        e: &'a Expr,
        (a, of): (&'a Expr, Kinds),
        b: &'a Expr,
        equal: bool,
    ) -> bool {
        self.met(ROW);
        let its = self.kinds(over, b);
        match self.settled(over, e, (a, of), (b, its)) {
            Some((of, its)) => self.sides((a, of), (b, its), equal),
            None => true,
        }
    }

    /// The kinds of `a` and of `b`, which stand beside each other under `e`, by
    /// their arms where either has several ([`Asked::settle`]): `of` and `its`
    /// of nearly every two. `e` stands for what its left side is looked for in.
    #[inline]
    fn settled(
        &self,
        over: &Over<'_, 'a>,
        e: &'a Expr,
        (a, of): (&'a Expr, Kinds),
        (b, its): (&'a Expr, Kinds),
    ) -> Option<(Kinds, Kinds)> {
        match (of | its) & ARMS {
            0 => Some((of, its)),
            _ => self.settle(over, e, (a, of), (b, its)),
        }
    }

    /// [`Asked::beside`] of two whichever of them is the value.
    fn sides(&self, (a, of): (&'a Expr, Kinds), (b, its): (&'a Expr, Kinds), equal: bool) -> bool {
        // A declared parameter is told beside the field, as a value is.
        let handed = |e: &Expr| matches!(e, Expr::Lit(_) | Expr::Param(_));
        match self.given(a).is_some() || handed(a) && !handed(b) {
            true => self.beside(b, its, a, of, equal),
            false => self.beside(a, of, b, its, equal),
        }
    }

    /// The values `e` answers one of, however deep it holds them, as the run
    /// comes to them by the statement's own: a `coalesce`'s to the first that is
    /// never null, a `case`'s by its conditions, each of a `greatest`'s. What is
    /// of no arms is one itself.
    fn arms<'x>(&self, over: &Over<'_, 'a>, e: &'a Expr, out: &mut Vec<Arm<'a, 'x>>)
    where
        'a: 'x,
        't: 'x,
    {
        let over = over.within(e);
        match e {
            Expr::Field(name) => {
                if let (Some((_, e)), Some(list)) = (over.column(name), &over.list) {
                    return self.arms(list.row, e, out);
                }
            }
            Expr::Call(name, args) => match answered(name) {
                FIRST => {
                    args.iter().take(1).for_each(|a| self.arms(over, a, out));
                    return;
                }
                EACH => {
                    args.iter().for_each(|a| self.arms(over, a, out));
                    return;
                }
                HELD => {
                    for a in args {
                        self.arms(over, a, out);
                        if self.ends(a) {
                            break;
                        }
                    }
                    return;
                }
                THENS => return self.chooses(over, args, out),
                _ => {}
            },
            _ => {}
        }
        self.count(1);
        let of = self.kinds(over, e);
        out.push(Arm {
            e,
            of,
            ty: match e {
                Expr::Field(name) => self.field(over, name).filter(|ty| of_type(ty) == of),
                Expr::Param(i) => self.declared(*i),
                _ => None,
            },
            v: self.given(e),
            // A binding's places are its row's.
            own: own(e) && !(self.defines() && self.once && e.max_param() > 0),
        });
    }

    /// Whether `e` is a value, and no null, by which a `coalesce` asks nothing
    /// after it. A parameter of a definition is handed one, which each call is
    /// asked, and a place of a row a binding reads may hold none.
    fn ends(&self, e: &Expr) -> bool {
        match (e, self.value(e)) {
            (Expr::Param(i), _) if self.defines() && self.params.get(*i).is_none() => {
                self.met(if self.once { 0 } else { HANDED });
                !self.once
            }
            (_, v) => v.is_some_and(|v| !v.is_null()),
        }
    }

    /// What the values of `e`'s left side are looked for in: each a list holds,
    /// and what an inner `get` answers.
    fn listed<'x>(&self, over: &Over<'_, 'a>, e: &'a Expr, out: &mut Vec<Arm<'a, 'x>>)
    where
        'a: 'x,
        't: 'x,
    {
        let list = match e {
            Expr::In(_, items) => return items.iter().for_each(|i| self.arms(over, i, out)),
            Expr::InSelect(_, sel) => {
                let inner = Over::row(&sel.collection);
                return match self.column(sel) {
                    Some((_, Some(c))) => self.arms(&inner, c, out),
                    _ => out.push(Arm {
                        e,
                        of: self.answers(&inner, sel),
                        ty: self.typed(&inner, sel),
                        v: None,
                        own: false,
                    }),
                };
            }
            Expr::InParam(_, i) => {
                self.met(HANDED);
                self.params.get(*i)
            }
            Expr::Has(a, _) => self.given(a),
            _ => None,
        };
        if let Some(Value::List(l)) = list {
            for v in l {
                out.push(Arm {
                    e,
                    of: of_value(v),
                    ty: None,
                    v: Some(v),
                    own: true,
                });
            }
        }
    }

    /// The values of a `case` among [`Asked::arms`]: by a condition made of the
    /// statement's own values the one it chooses. What one made of a definition's
    /// chooses each call is asked, and may here be anything.
    fn chooses<'x>(&self, over: &Over<'_, 'a>, args: &'a [Expr], out: &mut Vec<Arm<'a, 'x>>)
    where
        'a: 'x,
        't: 'x,
    {
        let mut args = args.iter();
        while let Some(when) = args.next() {
            let Some(then) = args.next() else {
                return self.arms(over, when, out);
            };
            let to = self.comes(when);
            if to == ROWS {
                self.arms(over, then, out);
                continue;
            }
            self.met(HANDED);
            match to {
                NO => continue,
                YES => self.arms(over, then, out),
                _ => out.push(Arm {
                    e: then,
                    of: ANY,
                    ty: None,
                    v: None,
                    own: false,
                }),
            }
            return;
        }
    }

    /// The kinds of `a` and of `b`, which stand beside each other under `e` and
    /// answer one of their arms each, by those: a text of the statement's own
    /// beside a time is the time it names. None where `e` is refused, said here,
    /// for what a row answers it by is the kind of the arm it has.
    #[cold]
    #[inline(never)]
    fn settle(
        &self,
        over: &Over<'_, 'a>,
        e: &'a Expr,
        (a, of): (&'a Expr, Kinds),
        (b, its): (&'a Expr, Kinds),
    ) -> Option<(Kinds, Kinds)> {
        // A time and a number are one kind beside either, whichever a row has.
        if !std::ptr::eq(b, e) && (of | its) & EVERY & !(NUMBER | TIME) == 0 {
            return Some((of & !ARMS, its & !ARMS));
        }
        if self.spent() {
            return None;
        }
        let (mut one, mut two) = (Vec::new(), Vec::new());
        self.arms(over, a, &mut one);
        match std::ptr::eq(b, e) {
            _ if std::ptr::eq(a, b) => {}
            true => self.listed(over, b, &mut two),
            false => self.arms(over, b, &mut two),
        }
        let op = match e {
            Expr::Cmp(op, ..) => *op,
            _ => CmpOp::Eq,
        };
        for (side, arms, others) in [(a, &one, &two), (b, &two, &one)] {
            let left = std::ptr::eq(side, a);
            // The values of a list are no arms of one another.
            if std::ptr::eq(b, e) && !left && !matches!(e, Expr::InSelect(..)) {
                break;
            }
            let pair = self.apart(arms, false, true);
            if let Some((x, y)) = pair.or_else(|| self.misread(arms, others, (op, left))) {
                // `e` alone is a test.
                let by = (!std::ptr::eq(a, e)).then(|| self.op(e));
                self.mixed(over, side, x, y, by);
                return None;
            }
        }
        let of = |arms: &[Arm]| {
            let time = arms.iter().any(|a| a.of & EVERY == TIME);
            arms.iter().fold(0, |of, a| {
                let named = time && a.own && a.of & EVERY == TEXT;
                of | if named { TIME } else { a.of & !ARMS }
            })
        };
        Some((of(&one), of(&two)))
    }

    /// Two of `arms` that are never equal, or with `equal` not set, never put in
    /// order by what they hold, where `all` are asked or one is the statement's
    /// own: a row's among them where one is, whose kind the others are to be of.
    /// One of each kind stands for the others of it.
    fn apart<'v, 'x>(
        &self,
        arms: &'v [Arm<'a, 'x>],
        all: bool,
        equal: bool,
    ) -> Option<(&'v Arm<'a, 'x>, &'v Arm<'a, 'x>)> {
        let mut two = None;
        for kind in 0..CALLED.len() {
            let mut of = arms.iter().filter(|a| a.says() && a.of >> kind & 1 == 1);
            let row = of.clone().find(|a| !a.own);
            let Some(a) = row.or_else(|| of.next()) else {
                continue;
            };
            for b in arms.iter().filter(|b| b.says() && b.of >> kind & 1 == 0) {
                let own = a.own && b.own;
                let asked = !own || two.is_none();
                if asked && (all || a.own || b.own) && !self.sides((a.e, a.of), (b.e, b.of), equal)
                {
                    two = Some((a, b));
                    if !own {
                        return two;
                    }
                }
            }
        }
        two
    }

    /// The time of `arms`, and one of the statement's own beside it that one of
    /// `others` is compared with, `by` an operator, as it is written otherwise than
    /// as the time it says: `'1970-01-01'` is no `'1970-01-01T00:00:00Z'`, and above
    /// every number. Or a row's number of milliseconds, beside a text.
    fn misread<'v, 'x>(
        &self,
        arms: &'v [Arm<'a, 'x>],
        others: &[Arm<'a, 'x>],
        by: (CmpOp, bool),
    ) -> Option<(&'v Arm<'a, 'x>, &'v Arm<'a, 'x>)> {
        let time = arms.iter().find(|a| a.of & EVERY == TIME)?;
        let mut not = arms.iter().filter(|a| match a.of & EVERY {
            TIME => false,
            NUMBER => true,
            _ => a.own && a.says(),
        });
        let other = not.find(|a| {
            // None of `0.5`, which is a number beside a text whatever it says.
            let read = self.read(a);
            self.count(others.len());
            self.spent() || (others.iter()).any(|o| self.unlike(a, read.as_ref(), o, by))
        })?;
        Some((time, other))
    }

    /// Whether `a`, of no time, is compared with `o` otherwise than the time it says
    /// is, `time` where it is known here: whether `op` holds of the one and not of
    /// the other, `a` on the `left` of it. By no more than that: the row never seen
    /// is after no epoch, `coalesce(at, 0) > $1`, whichever way both are read.
    fn unlike(&self, a: &Arm, time: Option<&Value>, o: &Arm, (op, left): (CmpOp, bool)) -> bool {
        // `has` looks for one of a list's.
        let its = EVERY
            & if o.of & LIST == 0 {
                o.of
            } else {
                items_of(o.of)
            };
        let equal = matches!(op, CmpOp::Eq | CmpOp::Ne);
        // A source's time may be a text that names none, as `created != ''` has it.
        let names_none = |x: &Arm| x.v.is_some() && self.read(x).is_none();
        if self.unread(TIME) && equal && (names_none(a) || names_none(o)) {
            return false;
        }
        // A row's number is below every text, whatever time either says.
        if !a.own {
            return its == TEXT;
        }
        // Two numbers are compared alike whatever they are, and so are a text and
        // a time.
        let handed = [a.e, o.e].iter().any(|e| matches!(e, Expr::Param(_)));
        if handed && its != TIME && (a.of | its) & TEXT != 0 {
            self.met(HANDED);
        }
        if let (Some(v), Some(time), Some(o)) = (a.v, time, o.v) {
            // A `>=` holds where a `<` does not.
            let holds = |v: &Value| {
                let is = if left { v.cmp_read(o) } else { o.cmp_read(v) };
                match op {
                    _ if equal => is.is_eq(),
                    CmpOp::Lt | CmpOp::Ge => is.is_lt(),
                    _ => is.is_gt(),
                }
            };
            return holds(v) != holds(time);
        }
        // Each call is asked by what it hands over, and two texts go by their
        // letters, a row's in any spelling.
        !(handed && self.defines())
            && its.is_power_of_two()
            && (!meet(a.of, its, false) || a.of & its & TEXT != 0)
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
            let of = self.settled(over, e, (c, of), (c, 0));
            let of = of.map_or(0, |k| k.0);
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

    /// The schema of the collection `over` reads, none where there is none.
    fn schema(&self, over: &Over<'_, 'a>) -> Option<&'a Schema> {
        over.schema.get().unwrap_or_else(|| {
            let schema = (self.of)(over.collection);
            over.schema.set(Some(schema));
            schema
        })
    }

    /// The type `name` is declared with, a path's field's where it is json.
    fn field(&self, over: &Over<'_, 'a>, name: &str) -> Option<&'a DataType> {
        let name = (over.rows.iter())
            .find_map(|r| name.strip_prefix(r))
            .unwrap_or(name);
        if name == "id" {
            return Some(&DataType::Int);
        }
        let schema = self.schema(over)?;
        let json = || (schema.field(split_path(name)?.0)).filter(|f| f.ty == DataType::Json);
        schema.field(name).or_else(json).map(|f| &f.ty)
    }

    /// The kinds the values `e` answers may be of, a null's none: all where
    /// nothing tells, and none where it answers nothing but a null or an
    /// error, which is the run's to say. Beside them [`ARMS`], where those it
    /// answers one of are not all of one. A leaf is read where it stands, as
    /// [`Self::expr`] passes one over.
    #[inline]
    fn kinds(&self, over: &Over<'_, 'a>, e: &Expr) -> Kinds {
        match e {
            Expr::Field(name) => {
                if let Some((of, _)) = over.column(name) {
                    return of;
                }
                match self.field(over, name) {
                    Some(ty) => of_type(ty),
                    None => {
                        self.unheld(over, name);
                        ANY
                    }
                }
            }
            Expr::Param(i) if self.defines() => self.declares(*i),
            Expr::Lit(_) | Expr::Param(_) => self.value(e).map_or(ANY, of_value),
            e => self.made(over, e),
        }
    }

    /// [`Self::kinds`] of what is worked out of others.
    fn made(&self, over: &Over<'_, 'a>, e: &Expr) -> Kinds {
        let over = over.within(e);
        match e {
            Expr::Arith(op, a, b) => {
                self.count(1);
                worked(*op, self.kinds(over, a), self.kinds(over, b))
            }
            Expr::Call(name, args) => {
                self.count(args.len());
                let answers = match answered(name) {
                    0 => ANY,
                    of => of,
                };
                if answers & OWN < FIRST {
                    return answers;
                }
                // Its arms' kinds, and those of the arms that say theirs.
                let (mut of, mut say) = (0, 0);
                for (i, a) in args.iter().enumerate() {
                    let one = match answers {
                        FIRST | CLOCK => i == 0,
                        THENS => i % 2 == 1 || i + 1 == args.len(),
                        _ => true,
                    };
                    if one {
                        // Of any length: two of them may be of two.
                        let its = self.kinds(over, a) & ((1 << LONG) - 1);
                        of |= its;
                        if (its & EVERY).is_power_of_two() {
                            say |= its & EVERY;
                        }
                    }
                    if answers == HELD && self.given(a).is_some_and(|v| !v.is_null()) {
                        break;
                    }
                }
                match answers {
                    CLOCK if of != ANY => of & (NUMBER | TIME),
                    FIRST => of,
                    _ if say & say.wrapping_sub(1) != 0 || of & HIDES != 0 => of | ARMS,
                    _ if say != 0 && say != of & EVERY => of | HIDES,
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
        let kind = match e {
            Expr::Call(name, _) if answered(name) != EACH => FAILS,
            _ => REFUSED,
        };
        self.say(kind, || {
            let met = self.met.get();
            let why = self.refused(over, e);
            self.met.set(met);
            why
        });
    }

    /// What compares under `e`, as a refusal calls it.
    fn op(&self, e: &'a Expr) -> &'a str {
        match e {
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
        }
    }

    /// Refuses `e`, which answers its arm `a` in one row and `b` in another, of
    /// two kinds, where what `by` names, or a condition, takes them by those.
    fn mixed(
        &self,
        over: &Over<'_, 'a>,
        e: &'a Expr,
        a: &Arm<'a, '_>,
        b: &Arm<'a, '_>,
        by: Option<&str>,
    ) {
        // The row's first, and by it what to write.
        let (a, b) = if a.own && !b.own { (b, a) } else { (a, b) };
        self.say(REFUSED, || {
            let mut out = String::new();
            // A value stands as it is written, a definition's parameter too.
            let code = |arm: &Arm<'a, '_>| arm.v.is_none() && !matches!(arm.e, Expr::Param(_));
            for (arm, then) in [(a, ", and "), (b, ": ")] {
                self.quoted(arm.e, code(arm), &mut out);
                out.push_str(" is ");
                called(arm.of, arm.ty, arm.v, &mut out);
                out.push_str(then);
            }
            self.quoted(e, true, &mut out);
            out.push_str(" is the one or the other, and ");
            match by {
                None => out.push_str("a condition"),
                Some(by) => {
                    out.push('`');
                    out.push_str(by);
                    out.push('`');
                }
            }
            out.push_str(" goes by their kinds, not by what they hold; ");
            // A time beside what is written as another: the time it says, or one.
            let (other, kind) = match (a.of & EVERY, b.of & EVERY) {
                (_, TIME) => (a, TIME),
                (kind, _) => (b, kind),
            };
            let reads = |v: &Value| v.clone().coerce(&DataType::Timestamp).is_ok();
            let says = other.of & (TEXT | NUMBER) != 0
                && other.v.is_none_or(reads)
                && !matches!(other.ty, Some(DataType::Float));
            if kind == TIME && says {
                out.push_str("write `timestamp(");
                self.said(other.e, &mut out);
                out.push_str(")`");
            } else if let (LIST, Some(Value::Vector(_))) = (kind, other.v) {
                // As one is read wherever it is written, and handed over.
                out.push_str("leave ");
                self.quoted(other.e, code(other), &mut out);
                out.push_str(" out, a list of numbers beside it being a vector");
            } else {
                out.push_str("write ");
                called(kind, None, None, &mut out);
                out.push_str(" in place of ");
                self.quoted(other.e, code(other), &mut out);
            }
            // The field itself is no key while a column has its name.
            if let (Some("order"), Expr::Field(f)) = (by, a.e) {
                if Named::new(over.shown, 1).at(f).is_some() {
                    out.push_str(", or name the column otherwise and order by ");
                    self.quoted(a.e, true, &mut out);
                }
            }
            Error::Query(out)
        });
    }

    /// Refuses a key of SQL's join or of its `exists`, the text field `f` of `a` and
    /// `g` of `b`, where one folds its case and the other does not, or by another
    /// language: which rows match would go by the one looked in. A `lookup` and an
    /// `in (get ..)` say which that is, and a json path declares no fold.
    fn paired(&self, (a, f): (&Over<'_, 'a>, &str), (b, g): (&Over<'_, 'a>, &str)) {
        // No text, and nearly each key SQL pairs has one.
        if f == "id" || g == "id" {
            return;
        }
        self.met(ROW);
        let field = |over: &Over<'_, 'a>, f: &str| {
            let field = self.schema(over)?.field(f)?;
            (field.ty == DataType::Text).then_some(field)
        };
        let Some((one, two)) = field(a, f).and_then(|one| Some((one, field(b, g)?))) else {
            return;
        };
        if one.case_fold() == two.case_fold() {
            return;
        }
        self.say(REFUSED, || {
            let told = |over: &Over<'_, 'a>, f: &Field| {
                let (by, coll) = f.collate.map_or(("", ""), |c| (" collate ", c.name()));
                let nocase = if f.nocase { " nocase" } else { "" };
                cat(&[
                    "`",
                    over.collection,
                    ".",
                    &f.name,
                    "` is text",
                    by,
                    coll,
                    nocase,
                ])
            };
            let why = ": which of their rows a join pairs would go by the one it looks in; \
                       declare the two alike";
            Error::Query(cat(&[&told(a, one), ", and ", &told(b, two), why]))
        });
    }

    /// The comparison `e`, refused by the kinds of its two sides: of an `in`,
    /// and of a list, by the first value that is of another.
    fn refused(&self, over: &Over<'_, 'a>, e: &'a Expr) -> Error {
        // What is odd of it, noted anew: another was met since.
        self.met.set(0);
        self.value.set(None);
        self.may(over, e, At::Not);
        let mut out = String::new();
        let op = self.op(e);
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
        // What a `greatest` takes is no row's more than another's.
        if matches!(e, Expr::Call(..)) {
            return true;
        }
        let (a, b) = (self.kinds(over, a) & EVERY, self.kinds(over, b) & EVERY);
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
    fn kind(&self, over: &Over<'_, 'a>, e: &'a Expr, out: &mut String) {
        let of = match e {
            Expr::InSelect(_, sel) => self.answers(&Over::row(&sel.collection), sel),
            e => {
                let of = self.kinds(over, e);
                (self.settled(over, e, (e, of), (e, 0))).map_or(of, |k| k.0)
            }
        };
        // A list's column by what it is worked out of, whatever has its name.
        let is = match e {
            Expr::Field(name) => over.column(name).map_or(e, |(_, is)| is),
            e => e,
        };
        let ty = match is {
            Expr::Field(name) => self.field(over, name).filter(|ty| of_type(ty) == of),
            Expr::Param(i) | Expr::InParam(_, i) => self.declared(*i),
            Expr::InSelect(_, sel) => self.typed(&Over::row(&sel.collection), sel),
            _ => None,
        };
        let value = match e {
            Expr::InParam(_, i) => self.params.get(*i),
            e => self.value(e),
        };
        called(of, ty, value, out);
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
            Expr::InSelect(_, sel) => {
                out.push_str(&sel.collection);
                out.push('.');
                out.push_str(self.column(sel).map_or("...", |(name, _)| name));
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

/// What is declared `ty`, or holds `v`, or is else of the kinds `of`, is said
/// to be.
fn called(of: Kinds, ty: Option<&DataType>, v: Option<&Value>, out: &mut String) {
    match (ty, v) {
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
    let (l, r) = (l & !(ARMS | HIDES), r & !(ARMS | HIDES));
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

    /// A verdict is kept where the kinds handed over decide it, whatever they hold:
    /// of a number beside what stands for a time, `coalesce(at, 0) > $1`, as of a
    /// field and a number. It was asked at each request, 4 600 instructions of a
    /// `get` by its cursor's 39 900. Beside a text it goes by what either says.
    #[test]
    fn a_number_beside_what_stands_for_a_time_is_asked_once() {
        let mut db = Database::new();
        let fields = vec![
            Field::new("at", DataType::Timestamp),
            Field::new("n", DataType::Int),
        ];
        let made = Statement::CreateCollection {
            schema: Schema::new("w", fields).unwrap(),
            if_not_exists: false,
        };
        db.execute(&made).unwrap();
        let of = |f: &str, by: Expr| Expr::Call(f.into(), vec![Expr::Field("at".into()), by]);
        let lit = |t: &str| Expr::Lit(Value::Text(t.into()));
        let (zero, epoch) = (Expr::Lit(Value::Int(0)), lit("1970-01-01"));
        let (int, time) = (Value::Int(-5), Value::Timestamp(5));
        let text = Value::Text("2026-01-05".into());
        for (side, handed, once) in [
            (of("coalesce", zero.clone()), &int, true),
            (of("coalesce", zero.clone()), &time, true),
            (of("coalesce", zero), &text, false),
            (of("coalesce", epoch.clone()), &time, true),
            (of("coalesce", epoch.clone()), &int, false),
            (of("coalesce", epoch), &text, false),
            (of("coalesce", Expr::Param(0)), &int, true),
            (of("coalesce", Expr::Param(0)), &text, false),
            (of("greatest", Expr::Param(0)), &int, true),
            (of("greatest", Expr::Param(0)), &text, false),
            (of("coalesce", Expr::Field("n".into())), &int, true),
        ] {
            let (a, b) = (Box::new(side.clone()), Box::new(Expr::Param(0)));
            let get = Statement::Select(Select {
                collection: "w".into(),
                filter: Some(Expr::Cmp(CmpOp::Gt, a, b)),
                ..Select::default()
            });
            let told = db.kinds_told(&get, std::slice::from_ref(handed));
            assert_eq!(told, Ok(once), "{side:?} > {handed:?}");
        }
    }
}
