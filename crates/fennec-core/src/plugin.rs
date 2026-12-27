//! Plugin system -- inspired by PostgreSQL's extension model.
//!
//! A plugin can hook into:
//!   * scalar functions (`register_fn`)  -> callable in FennecQL expressions
//!   * write hooks      (`register_hook`) -> trigger-like
//!   * write hooks                        -> e.g. a JWT policy's row check
//!
//! The core knows nothing about plugins; fennec-http checks a scoped token's
//! writes through this interface, and fennec-server guards a mirrored
//! collection with it.

use crate::collate::TextOrder;
use crate::error::{Error, Result};
#[cfg(feature = "statements")]
use crate::named::Definition;
use crate::schema::Schema;
use crate::value::{Document, Value};
use std::sync::Arc;

/// A scalar function callable from FennecQL expressions.
pub trait ScalarFn: Send + Sync {
    fn call(&self, args: &[Value]) -> Result<Value>;
    /// (min, max) argument count; a `None` max means variadic.
    fn arity(&self) -> (usize, Option<usize>) {
        (0, None)
    }
    fn doc(&self) -> &str {
        ""
    }
}

impl<F> ScalarFn for F
where
    F: Fn(&[Value]) -> Result<Value> + Send + Sync,
{
    fn call(&self, args: &[Value]) -> Result<Value> {
        self(args)
    }
}

/// Hook on the write path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOp {
    Insert,
    Update,
    Delete,
}

pub trait Hook: Send + Sync {
    fn name(&self) -> &str;
    /// Called before a write into the collection `schema` describes. The
    /// document's fields may be modified (embedding generation, for
    /// instance), never its id: the write is remembered by the id it was
    /// handed before the hooks, which its block puts back by, and one a
    /// hook changes is refused (`Error::Plugin`), the block put back -- in
    /// a native build: the browser module registers no hook and asks not.
    /// Returning `Err` aborts the write. The schema rather than the name:
    /// a filter evaluated over the document has to compare a field in its
    /// collation, as the same filter does when it reads.
    fn before_write(&self, _schema: &Schema, _op: WriteOp, _doc: &mut Document) -> Result<()> {
        Ok(())
    }
    /// Whether [`Self::before_write`] may change the document. A `put`
    /// whose documents were encoded before the write lock
    /// (`Database::prepare`) writes those bytes only where no hook may;
    /// a hook that only judges says so, and a block it judges is encoded
    /// beside the readers as well.
    fn rewrites(&self) -> bool {
        true
    }
    /// Called after [`Self::before_write`] for a write over a document the
    /// collection holds -- a `set`'s row, a `put` naming its id -- with the
    /// document as it was: what the write changes is the difference.
    /// Returning `Err` aborts the write. A scoped token's grants of some
    /// fields alone are judged here (`fennec-http`'s `access`).
    fn before_overwrite(&self, _schema: &Schema, _old: &Document, _doc: &Document) -> Result<()> {
        Ok(())
    }
    /// Called with an upsert's row as it stands -- the one holding a
    /// `@unique` value its document holds, which may be any row -- before
    /// its `else set` is worked out over it. Returning `Err` aborts the
    /// write. A `set`'s rows were found through its filter, a scoped
    /// token's rules first; this row was found by a value alone, and an
    /// expression failing over it -- `1 / (case when body >= "m" then 0
    /// else 1 end)` -- told its writer what a row it may not update holds,
    /// 400 against the 403 [`Self::before_overwrite`] gave it after. A
    /// scoped token is held to its update rules here (`fennec-http`'s
    /// `access`). Natively: the browser module registers no hook.
    fn before_upsert(&self, _schema: &Schema, _old: &Document) -> Result<()> {
        Ok(())
    }
    /// Called with a `set`'s row as it stands, where the `set` writes a path
    /// into a field (`meta.k`), before its values are worked out over it: the
    /// one write that reads what it writes over, and fails by it -- "`meta`
    /// holds int, not an object" -- which told a scoped token what a row it
    /// may not change there holds, 400 against the 403
    /// [`Self::before_overwrite`] gave it after. Returning `Err` aborts the
    /// write. An upsert's row is handed to [`Self::before_upsert`] whatever
    /// its `else set` writes. Natively, as there.
    fn before_path(&self, _schema: &Schema, _old: &Document) -> Result<()> {
        Ok(())
    }
    fn after_write(&self, _collection: &str, _op: WriteOp, _doc: &Document) -> Result<()> {
        Ok(())
    }
    /// Called for each row a write answers (`returning`): an update's as it
    /// wrote it, a delete's as it was. Returning `Err` refuses the
    /// statement, which is put back whole: a scoped token is answered the
    /// rows it may read alone, and one it wrote and may not read is no
    /// write of its, rather than one it is not told of (`fennec-http`'s
    /// `access`).
    fn answering(&self, _schema: &Schema, _op: WriteOp, _doc: &Document) -> Result<()> {
        Ok(())
    }
    /// Called once a statement's rows are written, before the first run
    /// of a statement bound to its writes, `binding`, that `rows` of them
    /// woke: each binding a row of the statement reached by its event, in
    /// name order, before any of them runs (`docs/design/named-statements.md`,
    /// *A binding's authority*). Where a policy meets a binding, the
    /// writer's own judgment still in place. `rows` is 0 for a binding a
    /// row reached and none passed its condition, which no run follows:
    /// asked so that a hook may judge a writer whatever a condition
    /// reading what the writer may not see answered. Returning `Err`
    /// refuses the write, whose block is put back, and no binding runs: a
    /// binding never skips. fennec-http's `access` refuses a scoped
    /// token's write waking one its policy's `wake` lines do not grant it,
    /// or one whose body updates or deletes in an `append-only`
    /// collection -- of a condition reading a field the token is not
    /// shown, whether a row passed it or not -- and charges its runs to
    /// `--call-rate`.
    #[cfg(feature = "statements")]
    fn waking(&self, _binding: &Definition, _rows: usize) -> Result<()> {
        Ok(())
    }
    /// Whether the hook judges whoever wrote rather than what was written
    /// -- fennec-http's `Check`, a scoped token's rules -- so that a
    /// binding's writes, its text's authority and never its writer's, pass
    /// over it once [`Self::waking`] let them run. Asked once, as the hook
    /// is registered, as a `rewrites` might be: a binding's statements run
    /// over the hooks that do not (`Registry::swap_beside`), a list swapped
    /// in and back around the runs, never a flag every write asks.
    fn writer_only(&self) -> bool {
        false
    }
}

/// A function as the registry holds it: its name, lowered, the function,
/// and its arity.
type Entry = (String, Arc<dyn ScalarFn>, (usize, Option<usize>));

/// Cloned, the functions and hooks are shared: what a pinned read
/// ([`crate::engine::Pinned`]) calls a row's functions through.
#[derive(Default, Clone)]
pub struct Registry {
    /// Name, lowered, -> function: a `Vec` searched by name rather than a
    /// map. Four are built in, a lookup through the map lowered the name
    /// into a new `String` on every call of every row, and the map's code
    /// was 0.9 KB of the browser module. Each beside its arity, asked once
    /// as it is registered: a builtin's `call` is a function pointer behind
    /// the vtable, and with `arity` asked a call as well, `lower()` over a
    /// scan took 158 -> 160 ns a row.
    functions: Vec<Entry>,
    /// A program's own function was registered in `greatest`'s place or
    /// `least`'s, `Greatest` as any case of it: the two, which the engine
    /// chooses with itself over a `nocase` field ([`chosen`]), are then
    /// called there as they are elsewhere. Of no other name: with `lower` or
    /// `now` replaced, as a test's clock is, `greatest(status, 'PAID')` chose
    /// by the bytes.
    replaced: bool,
    hooks: Vec<Arc<dyn Hook>>,
    /// The hooks a binding's writes meet: every one but those judging
    /// their writer ([`Hook::writer_only`]), swapped into `hooks`' place
    /// while a binding runs ([`Self::swap_beside`]).
    #[cfg(feature = "statements")]
    beside: Vec<Arc<dyn Hook>>,
    plugins: Vec<(String, String)>,
}

impl Registry {
    pub fn with_builtins() -> Registry {
        let mut r = Registry::default();
        builtins::install(&mut r);
        r
    }

    pub fn register_fn(&mut self, name: &str, f: Arc<dyn ScalarFn>) -> Result<()> {
        // The name as given against the lowered ones, as the map's
        // `contains_key` compared it: `Lower` replaces `lower`.
        // A point's two are the engine's own beside the registry's: a
        // filter binds them, and `@geo` answers them, as the builtins work
        // them out -- replaced, a row's answer and the index's would part.
        let taken = crate::geo::is_geo_call(name) && self.function(name).is_some();
        if taken || self.functions.iter().any(|(n, ..)| n == name) {
            return Err(Error::Exists(format!(
                "function `{name}` is already registered"
            )));
        }
        let lowered = name.to_ascii_lowercase();
        let arity = f.arity();
        match self.functions.iter_mut().find(|(n, ..)| *n == lowered) {
            Some(slot) => {
                (slot.1, slot.2) = (f, arity);
                self.replaced |= matches!(lowered.as_str(), "greatest" | "least");
            }
            None => self.functions.push((lowered, f, arity)),
        }
        Ok(())
    }

    pub fn register_hook(&mut self, h: Arc<dyn Hook>) {
        #[cfg(feature = "statements")]
        if !h.writer_only() {
            self.beside.push(Arc::clone(&h));
        }
        self.hooks.push(h);
    }

    /// The hooks a binding's writes meet put in the place of every hook,
    /// or, asked again, put back: around a binding's runs
    /// (`engine/bound.rs`), which pass over a hook judging its writer
    /// ([`Hook::writer_only`]). Two vectors swapped, so a write that wakes
    /// nothing asks nothing more of a hook than it did.
    #[cfg(feature = "statements")]
    pub(crate) fn swap_beside(&mut self) {
        std::mem::swap(&mut self.hooks, &mut self.beside);
    }

    pub fn function(&self, name: &str) -> Option<&Arc<dyn ScalarFn>> {
        self.entry(name).map(|(_, f, _)| f)
    }

    /// Whether a program put a function of its own in `greatest`'s place or
    /// `least`'s.
    pub(crate) fn replaced(&self) -> bool {
        self.replaced
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.functions
            .iter()
            .find(|(n, ..)| n.eq_ignore_ascii_case(name))
    }

    pub fn function_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.functions.iter().map(|(n, ..)| n.clone()).collect();
        v.sort();
        v
    }

    pub fn hooks(&self) -> &[Arc<dyn Hook>] {
        &self.hooks
    }

    pub fn plugins(&self) -> &[(String, String)] {
        &self.plugins
    }

    pub fn install(&mut self, p: &dyn Plugin) -> Result<()> {
        if self.plugins.iter().any(|(n, _)| n == p.name()) {
            return Err(Error::Exists(format!(
                "plugin `{}` is already installed",
                p.name()
            )));
        }
        p.init(self)?;
        self.plugins
            .push((p.name().to_string(), p.version().to_string()));
        Ok(())
    }

    pub fn call(&self, name: &str, args: &[Value]) -> Result<Value> {
        let entry = self.entry(name);
        #[cfg(feature = "statements")]
        if entry.is_none() {
            if let Some(t) = slot_read(name, args.len()) {
                return Ok(Value::Timestamp(t));
            }
        }
        run(taking(entry, name, args.len())?, args)
    }

    /// The function a call of `name` with `n` arguments runs, for a caller
    /// that finds it once and calls it over many rows ([`run`]), or what
    /// [`Self::call`] refuses of one whatever the arguments hold. Of a call
    /// that reads a row: `slot()`, no function of the table, takes nothing.
    pub(crate) fn taking(&self, name: &str, n: usize) -> Result<&Arc<dyn ScalarFn>> {
        taking(self.entry(name), name, n)
    }

    /// What [`Self::call`] refuses of a call of `name` with `n` arguments
    /// whatever they hold, asked before any row is read.
    pub(crate) fn callable(&self, name: &str, n: usize) -> Result<()> {
        let entry = self.entry(name);
        #[cfg(feature = "statements")]
        if entry.is_none() && slot_read(name, n).is_some() {
            return Ok(());
        }
        taking(entry, name, n).map(|_| ())
    }
}

/// `slot()`, where a scheduled body runs: no function of the table, so asked
/// only where a call found none -- every other call pays nothing for it, and
/// a build without named statements carries none.
#[cfg(feature = "statements")]
fn slot_read(name: &str, n: usize) -> Option<i64> {
    match n == 0 && name.eq_ignore_ascii_case("slot") {
        true => crate::engine::slot_now(),
        false => None,
    }
}

/// `entry`'s function, called by `name` with `n` arguments.
#[inline]
fn taking<'e>(entry: Option<&'e Entry>, name: &str, n: usize) -> Result<&'e Arc<dyn ScalarFn>> {
    match entry {
        Some((_, f, (lo, hi))) if n >= *lo && hi.is_none_or(|h| n <= h) => Ok(f),
        entry => Err(untaken(entry, name, n)),
    }
}

/// `f` over `args`, each long text of them read whole, whatever is made of
/// it.
#[inline]
pub(crate) fn run(f: &Arc<dyn ScalarFn>, args: &[Value]) -> Result<Value> {
    #[cfg(feature = "statements")]
    if crate::engine::is_long(args) {
        crate::engine::handed(args)?;
    }
    f.call(args)
}

/// `greatest` or `least` of `args`, whose texts compare by `by`, an order of
/// their own ([`crate::query::Expr::By`]): the largest of a `nocase` field's
/// is so by its fold, and of a collated one's by its collation. Called where
/// no program has put another in its place ([`Registry::replaced`]).
pub(crate) fn chosen(args: &[Value], larger: bool, by: TextOrder) -> Result<Value> {
    #[cfg(feature = "statements")]
    if crate::engine::is_long(args) {
        crate::engine::handed(args)?;
    }
    Ok(builtins::extreme(args, larger, by))
}

/// [`taking`]'s refusal: there is none by that name, or it takes another
/// count of arguments.
#[cold]
#[inline(never)]
fn untaken(entry: Option<&Entry>, name: &str, n: usize) -> Error {
    if let Some((_, _, (lo, hi))) = entry {
        return Error::Query(format!(
            "function `{name}` expects {lo}{} argument(s), got {n}",
            hi.map(|h| format!("-{h}")).unwrap_or("+".into()),
        ));
    }
    if !crate::FULL {
        if let Some(feature) = missing_function(name) {
            return crate::error::not_built(&format!("`{name}`"), feature);
        }
    }
    if name.eq_ignore_ascii_case(crate::query::EXPIRED) {
        return Error::Query(
            "`expired()` reads the rows past their `@ttl`, and this collection has no `@ttl`"
                .into(),
        );
    }
    // What an agent tries for text after SQL's `like`.
    let hint = match name {
        "contains" | "starts_with" | "ends_with" | "strpos" | "instr" | "position" => {
            ": text is matched by `like '%a%'`, `'a%'` or `'%a'`"
        }
        "json_extract" | "json_value" | "jsonb_extract_path_text" | "json_extract_path_text" => {
            ": a json field's member is read by a path, `meta.source`"
        }
        _ => "",
    };
    Error::Query(format!("unknown function `{name}`{hint}"))
}

/// The feature a builtin function named `name` comes with, where this build
/// was made without it (`Cargo.toml`): its call is refused naming the
/// feature rather than as a function nobody wrote. A registry's own
/// function by that name is found before this is asked.
fn missing_function(name: &str) -> Option<&'static str> {
    const GEO: &[&str] = if cfg!(feature = "geo") {
        &[]
    } else {
        &[crate::geo::DISTANCE, crate::geo::WITHIN]
    };
    const ANALYTICS: &[&str] = if cfg!(feature = "analytics") {
        &[]
    } else {
        &["bucket", "hll_estimate"]
    };
    for (feature, names) in [("geo", GEO), ("analytics", ANALYTICS)] {
        if names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Some(feature);
        }
    }
    None
}

pub trait Plugin {
    fn name(&self) -> &str;
    fn version(&self) -> &str {
        "0.1.0"
    }
    fn init(&self, reg: &mut Registry) -> Result<()>;
}

// ------------------------------------------------------------- builtins

pub mod builtins {
    use super::*;
    use crate::vector;

    /// A builtin: its function, its arity and what it does. One type for
    /// all of them, in a table: a type of its own each, made by a macro,
    /// was 17 vtables and 17 copies of `arity` and `doc`, 0.9 KB of the
    /// browser module.
    #[derive(Clone, Copy)]
    struct Builtin {
        name: &'static str,
        lo: usize,
        hi: Option<usize>,
        doc: &'static str,
        f: fn(&[Value]) -> Result<Value>,
    }

    impl ScalarFn for Builtin {
        fn call(&self, args: &[Value]) -> Result<Value> {
            (self.f)(args)
        }
        fn arity(&self) -> (usize, Option<usize>) {
            (self.lo, self.hi)
        }
        fn doc(&self) -> &str {
            self.doc
        }
    }

    const fn b(
        name: &'static str,
        lo: usize,
        hi: Option<usize>,
        doc: &'static str,
        f: fn(&[Value]) -> Result<Value>,
    ) -> Builtin {
        Builtin {
            name,
            lo,
            hi,
            doc,
            f,
        }
    }

    fn vec_arg(v: &Value) -> Result<Vec<f32>> {
        match v {
            Value::Vector(x) => Ok(x.clone()),
            Value::List(items) => Value::floats(items)
                .map_err(|_| Error::Type("vector element must be numeric".into())),
            other => Err(Error::Type(format!(
                "expected a vector, found {}",
                other.type_name()
            ))),
        }
    }

    // As PostgreSQL's: nulls are passed over, and null only when every
    // value is. One function for both, the order its one difference. They
    // choose as a comparison does (`cmp_read`), a text beside a time read
    // as the time it names, not by kind as `order` and `max` do: a
    // statement keeps a row's latest time with `set q {at: greatest(at,
    // $1)}`, `$1` an ISO text (examples/analytics's quotes), and by kind
    // the text always won, the time going back when a batch came out of
    // order. No sort meets the choice, so no total order is owed it. Two
    // texts by the order of the field they are of, which a call of no
    // `nocase` and no collated field has none of (`chosen`).
    pub(super) fn extreme(a: &[Value], larger: bool, by: TextOrder) -> Value {
        let mut best: Option<&Value> = None;
        for v in a.iter().filter(|v| !v.is_null()) {
            let o = best.map(|b| match (v, b) {
                (Value::Text(x), Value::Text(y)) => by.compare(x, y),
                _ => v.cmp_read(b),
            });
            let want = if larger {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            };
            if o.is_none_or(|o| o == want) {
                best = Some(v);
            }
        }
        best.cloned().unwrap_or(Value::Null)
    }

    /// Two vectors of one length, as the functions over a pair take them.
    fn pair(a: &[Value]) -> Result<(Vec<f32>, Vec<f32>)> {
        let (x, y) = (vec_arg(&a[0])?, vec_arg(&a[1])?);
        if x.len() != y.len() {
            return Err(Error::Type("vector dimensions do not match".into()));
        }
        Ok((x, y))
    }

    static BUILTINS: &[Builtin] = &[
        b("lower", 1, Some(1), "lowercases text", |a| {
            Ok(match &a[0] {
                // Unicode, not ASCII: see the note on `query::like_match`
                // for what the cheaper mapping was measured to cost.
                Value::Text(s) => Value::Text(crate::case::lower(s)),
                v => v.clone(),
            })
        }),
        b("upper", 1, Some(1), "uppercases text", |a| {
            Ok(match &a[0] {
                Value::Text(s) => Value::Text(crate::case::upper(s)),
                v => v.clone(),
            })
        }),
        b("len", 1, Some(1), "length of text/list/vector", |a| {
            Ok(Value::Int(match &a[0] {
                Value::Text(s) => s.chars().count() as i64,
                Value::Bytes(b) => b.len() as i64,
                Value::List(l) => l.len() as i64,
                Value::Vector(v) => v.len() as i64,
                _ => 0,
            }))
        }),
        b(
            "coalesce",
            1,
            None,
            "returns the first non-null value",
            |a| {
                Ok(a.iter()
                    .find(|v| !v.is_null())
                    .cloned()
                    .unwrap_or(Value::Null))
            },
        ),
        b(
            "cosine",
            2,
            Some(2),
            "cosine similarity between two vectors",
            |a| {
                let (x, y) = pair(a)?;
                let (nx, ny) = (vector::normalized(&x), vector::normalized(&y));
                Ok(Value::Float(vector::dot(&nx, &ny) as f64))
            },
        ),
        b(
            "l2",
            2,
            Some(2),
            "euclidean distance between two vectors",
            |a| {
                let (x, y) = pair(a)?;
                Ok(Value::Float(vector::l2_sq(&x, &y).sqrt() as f64))
            },
        ),
        b("dot", 2, Some(2), "inner product", |a| {
            let (x, y) = pair(a)?;
            Ok(Value::Float(vector::dot(&x, &y) as f64))
        }),
        b("now", 0, Some(0), "current time (UTC)", |_a| {
            Ok(Value::Timestamp(crate::time::now_ms()?))
        }),
        b(
            "timestamp",
            1,
            Some(1),
            "converts text or epoch milliseconds into a timestamp",
            |a| a[0].clone().coerce(&crate::value::DataType::Timestamp),
        ),
        #[cfg(feature = "analytics")]
        b(
            "bucket",
            2,
            Some(3),
            "the start of the interval a timestamp falls in: bucket(at, 15m), or by a zone's \
             clock, bucket(at, 1d, 'Europe/Istanbul')",
            |a| {
                let iv = crate::query::Interval::of(&a[1])?;
                match a.get(2) {
                    None => iv.truncate(&a[0]),
                    Some(z) => {
                        let z = crate::tz::cached(z)?;
                        iv.truncate_in(&a[0], Some(&z))
                    }
                }
            },
        ),
        b("greatest", 1, None, "the largest of its values", |a| {
            Ok(extreme(a, true, TextOrder::BYTES))
        }),
        b("least", 1, None, "the smallest of its values", |a| {
            Ok(extreme(a, false, TextOrder::BYTES))
        }),
        #[cfg(feature = "analytics")]
        b(
            "hll_estimate",
            1,
            Some(1),
            "the distinct count a sketch from hll_accumulate or hll_combine holds",
            |a| {
                Ok(match &a[0] {
                    Value::Null => Value::Null,
                    Value::Bytes(b) => {
                        Value::Int(crate::hll::Sketch::from_bytes(b)?.estimate() as i64)
                    }
                    other => {
                        return Err(Error::Type(format!(
                            "`hll_estimate` takes a sketch, the bytes `hll_accumulate` makes; \
                             found {}",
                            other.type_name()
                        )))
                    }
                })
            },
        ),
        #[cfg(feature = "geo")]
        b(
            "distance",
            2,
            Some(2),
            "the metres between two points [lon, lat], as Redis's GEODIST",
            crate::geo::distance_fn,
        ),
        #[cfg(feature = "geo")]
        b(
            "within",
            2,
            Some(2),
            "whether a point lies in a box [west, south, east, north]",
            crate::geo::within_fn,
        ),
        b("norm", 1, Some(1), "vector length (L2 norm)", |a| {
            Ok(Value::Float(vector::norm(&vec_arg(&a[0])?) as f64))
        }),
        b(
            "normalize",
            1,
            Some(1),
            "scales a vector to unit length",
            |a| Ok(Value::Vector(vector::normalized(&vec_arg(&a[0])?))),
        ),
    ];

    pub fn install(r: &mut Registry) {
        for f in BUILTINS {
            let _ = r.register_fn(f.name, Arc::new(*f));
        }
    }
}
