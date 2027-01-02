//! The bulk load pipeline: rows first, indexes second.
//!
//! The order matters. If a vector field is opened with an index, every `put`
//! updates the HNSW graph; when the index is built afterwards the write path
//! is a pure append and the graph is built in one go, in parallel. The same
//! workflow is the recommended order for SQLite and PostgreSQL too (see the
//! README, "Comparison with SQLite and PostgreSQL").

use crate::map::{self, Plan, Target};
use crate::{Options, Source, Summary, BATCH_BYTES};
use fennec_core::collate::TextOrder;
use fennec_core::error::{Error, Result};
use fennec_core::plugin::Registry;
use fennec_core::prelude::*;
use fennec_core::query::{eval, truthy, EvalCtx, RowAccess};
use fennec_core::value::{DataType, VecPrec};
use std::sync::{PoisonError, RwLock};
use std::time::Instant;

/// Reads the source, derives the schema and loads it.
pub fn run(src: &mut dyn Source, db: &mut Database, opts: &Options) -> Result<Summary> {
    run_with_progress(src, db, opts, &mut |_| {})
}

/// [`run`], but reports the rows written so far after every batch. Progress
/// output is the caller's job; this module prints nothing.
///
/// A load wakes no statement bound to the collection's writes
/// (`Database::unbound`): its derived rows are a backfill its operator runs
/// as a statement, and a follower's copy's are its source's.
pub fn run_with_progress(
    src: &mut dyn Source,
    db: &mut Database,
    opts: &Options,
    progress: &mut dyn FnMut(u64),
) -> Result<Summary> {
    db.unbound(|db| load(src, &mut Whole(db), opts, progress))
}

/// [`run_with_progress`] into a database behind its lock, which is taken for
/// each statement -- a batch of rows, an index, the checkpoint -- and let go
/// between them: `fennec-server --follow`'s copy, which held the server's
/// write lock from its dial to its last row, and every request of the
/// server with it, for as long as the source took to send the table --
/// for good, a server sending a byte a little under every 30 s. Nothing
/// that waits on the source runs under the lock now; readers of the
/// collection see its rows as each batch lands.
pub fn run_locked(
    src: &mut dyn Source,
    db: &RwLock<Database>,
    opts: &Options,
    progress: &mut dyn FnMut(u64),
) -> Result<Summary> {
    load(src, &mut Locked(db), opts, progress)
}

/// Where a load's statements land.
trait Land {
    /// One statement, waking no statement bound to the collection's writes
    /// (`Database::unbound`).
    fn land(&mut self, stmt: &Statement) -> Result<()>;
    /// The checkpoint that ends a load.
    fn settle(&mut self) -> Result<()>;
}

/// A database the load holds whole: the file `fennec import` writes, which
/// nothing else has open.
struct Whole<'a>(&'a mut Database);

impl Land for Whole<'_> {
    fn land(&mut self, stmt: &Statement) -> Result<()> {
        self.0.execute(stmt).map(|_| ())
    }
    fn settle(&mut self) -> Result<()> {
        self.0.checkpoint()
    }
}

/// A database behind its lock, taken a statement at a time.
struct Locked<'a>(&'a RwLock<Database>);

impl Locked<'_> {
    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Database> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Land for Locked<'_> {
    fn land(&mut self, stmt: &Statement) -> Result<()> {
        self.write().unbound(|db| db.execute(stmt)).map(|_| ())
    }
    fn settle(&mut self) -> Result<()> {
        self.write().checkpoint()
    }
}

fn load(
    src: &mut dyn Source,
    db: &mut dyn Land,
    opts: &Options,
    progress: &mut dyn FnMut(u64),
) -> Result<Summary> {
    let (columns, plan) = map::plan_of(src, opts)?;
    let t0 = Instant::now();

    db.land(&Statement::CreateCollection {
        schema: plan.schema.clone(),
        if_not_exists: false,
    })?;

    // Target types are resolved before the row loop: the conversion of a
    // BLOB column marked with `--vector` is decided here.
    let types: Vec<Option<DataType>> = plan
        .targets
        .iter()
        .map(|t| match t {
            Target::Id => None,
            Target::Field(name) => plan.schema.field(name).map(|f| f.ty.clone()),
        })
        .collect();

    // The filter is evaluated with its own registry: borrowing the target
    // database would prevent writing in the same loop. The price is that
    // only builtins, not plugin functions, can be used inside `--where`.
    let registry = Registry::with_builtins();
    let ctx = EvalCtx {
        params: &[],
        registry: &registry,
        clock: None,
    };

    let mut rows: u64 = 0;
    let mut skipped: u64 = 0;
    let mut seen: u64 = 0;
    let mut batch: Vec<Vec<(String, Expr)>> = Vec::with_capacity(opts.batch);
    // What the batch's rows hold: put at `opts.batch` rows or at
    // `BATCH_BYTES`, whichever comes first. A row's bytes are counted once,
    // from sizes known before its values are looked at: its fields' pairs
    // and names, once a plan, and what its source read (`next_counted`), with
    // what `adapt` makes of a number as text added where it makes it. A
    // row holds nothing past its count but the allocator's rounding -- a
    // SQLite row's texts and blobs are its record's bytes, or what decoding
    // made of them, counted as made; its defaults' copies their length,
    // summed once a table; a number nothing past its size until its field
    // makes it text -- so a batch holds under `BATCH_BYTES` and the row that
    // reached it, as it did with each value counted, at a row's cost rather
    // than a value's.
    let mut held: usize = 0;
    let fields = fields_bytes(&plan);
    // What the refusal of an id met twice names: the column the ids come
    // from, and whether a row had none in it.
    let ids = plan.targets.iter().position(|t| *t == Target::Id);
    let ids = ids.map_or("id", |i| columns[i].name.as_str());
    let or_none = match opts.follows {
        true => "",
        false => ", or give --id none",
    };
    let mut unnumbered = false;
    while let Some((values, read)) = src.next_counted()? {
        if opts.limit.is_some_and(|n| rows >= n) {
            break;
        }
        seen += 1;
        let mut bytes = fields + read;
        let mut doc = built(&plan, &types, values, seen, &mut bytes)?;
        if let Some(f) = &plan.filter {
            if !keep(f, &mut doc, &plan.schema, &ctx, seen)? {
                skipped += 1;
                continue;
            }
        }
        held += bytes;
        unnumbered |= doc.len() < plan.targets.len();
        batch.push(doc);
        rows += 1;
        if batch.len() >= opts.batch || held >= BATCH_BYTES {
            flush(db, &opts.into, &mut batch, rows)
                .map_err(|e| repeated(e, ids, unnumbered, or_none))?;
            held = 0;
            progress(rows);
        }
    }
    if !batch.is_empty() {
        flush(db, &opts.into, &mut batch, rows)
            .map_err(|e| repeated(e, ids, unnumbered, or_none))?;
        progress(rows);
    }

    for (field, kind) in &plan.indexes {
        db.land(&Statement::CreateIndex {
            collection: opts.into.clone(),
            field: field.clone(),
            kind: kind.clone(),
            if_not_exists: false,
        })?;
    }
    for c in &opts.composites {
        db.land(&Statement::CreateComposite {
            collection: opts.into.clone(),
            index: c.clone(),
            if_not_exists: false,
        })?;
    }

    // The checkpoint writes the HNSW graph into the file too: the next open
    // does not rebuild the index.
    db.settle()?;

    Ok(Summary {
        rows,
        skipped,
        elapsed: t0.elapsed(),
        warnings: plan.warnings,
    })
}

/// Turns a row into a `put` body, adding to `grown` the bytes [`adapt`]
/// made of a number as a text field's or a blob field's value: the one
/// value a document holds more of than its source read. A text read into
/// a `json` field stays the text it was (the engine keeps it so), and
/// bytes made a vector are as many bytes; a number made text is up to 20
/// bytes as an integer and 327 as a float, which Rust writes digit by
/// digit (`-5e-324` is `-0.` and 324 decimals), so it is counted where
/// `adapt` allocates it, by the capacity it got, rather than as the most
/// a field could make on every row.
pub(crate) fn built(
    plan: &Plan,
    types: &[Option<DataType>],
    values: Vec<Value>,
    row_no: u64,
    grown: &mut usize,
) -> Result<Vec<(String, Expr)>> {
    if values.len() != plan.targets.len() {
        return Err(Error::Corrupt(format!(
            "row {row_no} has {} values, {} columns were expected",
            values.len(),
            plan.targets.len()
        )));
    }
    let mut doc = Vec::with_capacity(values.len());
    for ((target, ty), value) in plan.targets.iter().zip(types).zip(values) {
        match target {
            // A NULL id: let fennecdb assign its own id to this document.
            Target::Id if value.is_null() => {}
            Target::Id => doc.push(("id".to_string(), Expr::Lit(value))),
            Target::Field(name) => {
                let v = match ty {
                    // The position is exact here: known before entering the batch.
                    Some(ty) => adapt(value, ty, grown).map_err(|e| match e {
                        Error::Type(m) => Error::Type(format!("row {row_no}, field `{name}`: {m}")),
                        other => other,
                    })?,
                    None => value,
                };
                doc.push((name.clone(), Expr::Lit(v)));
            }
        }
    }
    Ok(doc)
}

/// What a document being put holds, in bytes, beside its values' own
/// ([`values_bytes`]): a pair a field and its name, the same for every row
/// of the plan -- a document leaving out a `NULL` id holds a pair less,
/// which this counts, never fewer. The allocator's rounding aside, never
/// less than the bytes themselves, which [`BATCH_BYTES`] bounds: a field
/// nobody wrote a value for holds its pair and its name, and a row of a
/// source's 32 767 columns, its record one byte, is some 3 MB.
pub(crate) fn fields_bytes(plan: &Plan) -> usize {
    plan.targets
        .iter()
        .map(|t| {
            std::mem::size_of::<(String, Expr)>()
                + match t {
                    Target::Id => "id".len(),
                    Target::Field(name) => name.len(),
                }
        })
        .sum()
}

/// The bytes a row's values hold past their own `size_of`, counted value
/// by value: [`Source::next_counted`](crate::Source::next_counted)'s
/// default, a PostgreSQL row's and a change's of `--follow`, whose cells'
/// text a `jsonb`, an array or a vector may make more of.
pub(crate) fn values_bytes(values: &[Value]) -> usize {
    values.iter().map(value_bytes).sum()
}

/// The bytes a value holds past its own `size_of`. A text's and a blob's,
/// the most of a row's, are read in line; any other a call away
/// ([`nested_bytes`]).
#[inline]
fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Text(s) => s.capacity(),
        Value::Bytes(b) => b.capacity(),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Timestamp(_) => 0,
        v => nested_bytes(v),
    }
}

/// [`value_bytes`] of a vector, a list or an object. A list or an object is
/// counted by its members, which nest no deeper than every reader of a
/// value lets them (`value::MAX_JSON_DEPTH`).
#[cold]
#[inline(never)]
fn nested_bytes(v: &Value) -> usize {
    use std::mem::size_of;
    match v {
        Value::Vector(x) => x.capacity() * size_of::<f32>(),
        Value::Sparse(_, x) => x.capacity() * size_of::<(u32, f32)>(),
        Value::List(items) => {
            items.capacity() * size_of::<Value>() + items.iter().map(value_bytes).sum::<usize>()
        }
        Value::Object(members) => {
            members.capacity() * size_of::<(String, Value)>()
                + members
                    .iter()
                    .map(|(k, x)| k.capacity() + value_bytes(x))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

/// Applies the filter to one row of the plan's `schema`.
pub(crate) fn keep(
    filter: &Expr,
    doc: &mut [(String, Expr)],
    schema: &Schema,
    ctx: &EvalCtx,
    row_no: u64,
) -> Result<bool> {
    let mut row = ImportedRow { doc, schema };
    let v = eval(filter, &mut row, ctx).map_err(|e| match e {
        Error::NotFound(m) => Error::NotFound(format!(
            "{m} -- `--where` uses the field names of the target schema"
        )),
        Error::Type(m) => Error::Type(format!("filter on row {row_no}: {m}")),
        other => other,
    })?;
    Ok(truthy(&v))
}

/// Field access over a document that has not been written yet, each value read
/// as its field will hold it, by the `put`'s own reading ([`Value::coerce`]),
/// and compared as its field compares: a condition keeps the rows a `get`
/// finds by the same one. Read as the source gave it, a `datetime` was the
/// text or the number it was, so that `created > 1640995200000` kept every row
/// of texts and `created > '2022-01-01'` none of numbers; `price / 2` divided
/// an integer a `float` column held whole; and a `nocase` text kept its case.
struct ImportedRow<'a> {
    doc: &'a mut [(String, Expr)],
    schema: &'a Schema,
}

impl RowAccess for ImportedRow<'_> {
    fn id(&self) -> DocId {
        // The id from the source when there is one; otherwise fennecdb has not assigned it yet.
        self.doc
            .iter()
            .find(|(n, _)| n == "id")
            .and_then(|(_, e)| match e {
                Expr::Lit(Value::Int(n)) if *n > 0 => Some(*n as DocId),
                _ => None,
            })
            .unwrap_or(0)
    }

    fn field(&mut self, name: &str) -> Result<Value> {
        let held = self.doc.iter_mut().find(|(n, _)| n == name);
        let (Some((_, Expr::Lit(v))), Some(f)) = (held, self.schema.field(name)) else {
            return Err(Error::NotFound(format!("field `{name}`")));
        };
        // What its field cannot hold -- a text naming no time, PostgreSQL's
        // `infinity` -- is read as it came: the condition may leave its row
        // out, and where it does not, the `put` refuses it.
        let Ok(read) = v.clone().coerce(&f.ty) else {
            return Ok(v.clone());
        };
        // A time's text is read once: by the condition's next name for it and
        // by the `put` it is the time.
        if let Value::Timestamp(_) = read {
            *v = read.clone();
        }
        Ok(read)
    }

    fn text_order(&self, name: &str) -> TextOrder {
        (self.schema.field(name)).map_or(TextOrder::BYTES, |f| f.text_order())
    }
}

/// Fits a source value to the target type.
///
/// `Value::coerce` is strict in order to protect the schema: it does not go
/// from text to number or from integer to bool. In an import those
/// conversions are unavoidable -- SQLite columns can change type from row to
/// row, and everything is text in PostgreSQL COPY output. This is the only
/// place that binds a loosely typed source to the schema; everything else is
/// left to `coerce`.
///
/// A number made text, the one value it makes larger than it was read
/// ([`built`]), adds its capacity to `grown`.
fn adapt(v: Value, ty: &DataType, grown: &mut usize) -> Result<Value> {
    let mismatch = |want: &str, got: &Value| {
        Error::Type(format!("expected {want}, could not parse `{}`", show(got)))
    };
    Ok(match (ty, v) {
        // Raw bytes marked with `--vector`: an f32 little-endian array.
        (DataType::Vector(n, prec), Value::Bytes(b)) => {
            if b.len() != n * 4 {
                return Err(Error::Type(format!(
                    "vector<{n}> expects {} bytes, found {}",
                    n * 4,
                    b.len()
                )));
            }
            finite(
                b.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| f32::from_le_bytes(*c))
                    .collect(),
                *prec,
            )?
        }
        // List and vector values are checked before they enter the index too:
        // a PostgreSQL `float8[]` or `real[]` read as a list holds `NaN`
        // and `Infinity` as its floats do, and went into a vector field
        // unchecked, the `put` making the list a vector -- and a `float8[]`
        // `1e39`, a float, whose `f32` is an infinity. The `put` refuses
        // each as well (`value::held`); refused here, the row is named.
        (DataType::Vector(_, prec), Value::Vector(v)) => finite(v, *prec)?,
        (DataType::Vector(_, prec), Value::List(items)) => {
            for (i, x) in items.iter().enumerate() {
                let x = match x {
                    Value::Float(f) => *f,
                    Value::Int(n) => *n as f64,
                    _ => continue,
                };
                if !fennec_core::value::held(&[x as f32], *prec) {
                    return Err(not_finite(i, x, *prec));
                }
            }
            Value::List(items)
        }
        // BOOLEAN is a 0/1 integer in SQLite; `t`/`f` in PostgreSQL text.
        (DataType::Bool, Value::Int(n)) => Value::Bool(n != 0),
        (DataType::Bool, Value::Text(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "t" | "true" | "1" | "yes" | "on" => Value::Bool(true),
            "f" | "false" | "0" | "no" | "off" => Value::Bool(false),
            _ => return Err(mismatch("bool", &Value::Text(s))),
        },
        (DataType::Int, Value::Text(s)) => match s.trim().parse::<i64>() {
            Ok(n) => Value::Int(n),
            Err(_) => return Err(mismatch("int", &Value::Text(s))),
        },
        // `NaN` and the infinities are a float column's values, as
        // PostgreSQL holds them (and `parse` reads `nan` and `inf` in any
        // case): a `float` keeps them, ordered as PostgreSQL orders them. A
        // decimal past a float's range -- a `numeric`'s 1e400 -- is refused
        // naming it, where it read as an infinity or 0 (`num::read_f64`).
        (DataType::Float, Value::Text(s)) => match fennec_core::num::read_f64(s.trim()) {
            Ok(f) => Value::Float(f),
            Err(why) => match (why.range(), s.trim().parse::<f64>()) {
                (Some(range), _) => {
                    let shown = fennec_core::num::shown(s.trim());
                    return Err(Error::Type(format!("number `{shown}` {range}")));
                }
                (None, Ok(f)) if !f.is_finite() => Value::Float(f),
                _ => return Err(mismatch("float", &Value::Text(s))),
            },
        },
        // A numeric value landing in a text column: in SQLite the type
        // belongs to the value rather than the column, so this is ordinary.
        (DataType::Text, Value::Int(n)) => Value::Text(made(n.to_string(), grown)),
        (DataType::Text, Value::Float(f)) => Value::Text(made(f.to_string(), grown)),
        (DataType::Bytes, Value::Int(n)) => Value::Bytes(made(n.to_string(), grown).into_bytes()),
        (DataType::Bytes, Value::Float(f)) => Value::Bytes(made(f.to_string(), grown).into_bytes()),
        (_, v) => v,
    })
}

/// A number's text, its bytes added to `grown` where it is allocated.
fn made(s: String, grown: &mut usize) -> String {
    *grown += s.capacity();
    s
}

/// Rejects a vector carrying a component its field does not hold
/// (`value::held`): a `NaN`, an infinity, or in a `vector<N, f16>` one past
/// 65 504.
///
/// A NaN makes every distance from it meaningless, and JSON writes it as
/// `null`. Rather than feeding corrupt data into the index, it is better to
/// stop and say which row it was.
fn finite(v: Vec<f32>, prec: VecPrec) -> Result<Value> {
    if !fennec_core::value::held(&v, prec) {
        let held = |x: &f32| fennec_core::value::held(std::slice::from_ref(x), prec);
        let i = v.iter().position(|x| !held(x)).unwrap_or(0);
        return Err(not_finite(i, v[i] as f64, prec));
    }
    Ok(Value::Vector(v))
}

/// The refusal of component `i`, `x`: a `NaN` or an infinity as random
/// bytes read as `f32`s make them, or a number past what the field holds
/// in the engine's words (`value::component`).
fn not_finite(i: usize, x: f64, prec: VecPrec) -> Error {
    Error::Type(match x.is_finite() {
        false => format!(
            "component {i} of the vector is not finite ({x}); is the source column really an f32 array?"
        ),
        true => format!(
            "component {i} of the vector, {x}: {}",
            fennec_core::value::component(prec)
        ),
    })
}

/// Shows the value briefly in error text; long strings and byte blobs are truncated.
fn show(v: &Value) -> String {
    let s = match v {
        Value::Text(s) => s.clone(),
        Value::Bytes(b) => format!("{} bytes", b.len()),
        other => format!("{other:?}"),
    };
    if s.chars().count() > 40 {
        format!("{}...", s.chars().take(40).collect::<String>())
    } else {
        s
    }
}

/// A batch landed as an insert: the load made its collection, so a row
/// holding an id already is another row of the source, never the caller's.
/// Put, the second of two was written over the first -- a key of `(tenant,
/// id)` is a common table's -- while the count said that every row came.
fn flush(
    db: &mut dyn Land,
    collection: &str,
    batch: &mut Vec<Vec<(String, Expr)>>,
    rows_done: u64,
) -> Result<()> {
    let n = batch.len() as u64;
    let docs = std::mem::take(batch);
    db.land(&Statement::Put {
        collection: collection.to_string(),
        docs,
        insert: true,
        if_absent: false,
        docs_param: None,
        else_set: None,
        require: None,
        pick: None,
    })
    .map_err(|e| locate(e, rows_done - n + 1, rows_done))
}

/// The engine does not say which document it tripped on. Since the sources
/// are loosely typed (a SQLite column can change type from row to row), at
/// least the batch has to be reported.
fn locate(e: Error, first: u64, last: u64) -> Error {
    let at = if first == last {
        format!(" (row {first})")
    } else {
        format!(" (rows {first}-{last})")
    };
    match e {
        Error::Type(m) => Error::Type(m + &at),
        Error::Query(m) => Error::Query(m + &at),
        // The id and the collection holding it: what an insert and a put do,
        // which the engine adds, is a statement's to choose.
        Error::Duplicate(m) => {
            let held = m.rsplit_once(": insert").map_or(&*m, |(held, _)| held);
            Error::Duplicate(format!("{held}{at}"))
        }
        other => other,
    }
}

/// The refusal of an id met twice in the source's words: the `column` the
/// ids come from, and what to give instead. Where a row had none
/// (`unnumbered`), it may be that row's, which took the next free id, and a
/// row after it the source gave that one.
fn repeated(e: Error, column: &str, unnumbered: bool, or_none: &str) -> Error {
    match e {
        Error::Duplicate(m) => Error::Duplicate(match unnumbered {
            false => format!(
                "`{column}` repeats in the source: {m}. Name a column that does not with \
                 --id{or_none}"
            ),
            true => format!(
                "`{column}` repeats in the source, or is null in a row that took the next \
                 free id: {m}. Name a column that does neither with --id{or_none}"
            ),
        }),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, IdSource, Rows};
    use fennec_core::schema::VectorIndexSpec;
    use fennec_core::value::VecPrec;

    /// A batch is put at `--batch` rows or once its rows hold `BATCH_BYTES`,
    /// whichever comes first: rows of 1 MiB go 16 a batch under
    /// the default of 2 000, and 5 a batch under `--batch 5`.
    #[test]
    fn a_batch_is_put_at_its_rows_or_its_bytes() {
        let puts = |batch: usize| {
            let rows: Vec<Vec<Value>> = (0..20)
                .map(|i| {
                    vec![Value::Text(
                        char::from(b'a' + i as u8).to_string().repeat(1 << 20),
                    )]
                })
                .collect();
            let mut src = Rows::new(vec![Column::new("t", DataType::Text, "text")], rows);
            let mut opts = Options::new("c");
            opts.batch = batch;
            let mut db = Database::new();
            let mut at = Vec::new();
            run_with_progress(&mut src, &mut db, &opts, &mut |n| at.push(n)).unwrap();
            at
        };
        assert_eq!(puts(crate::DEFAULT_BATCH), [16, 20]);
        assert_eq!(puts(5), [5, 10, 15, 20]);
        // What a row holds: a pair and a name a field, once a plan, what
        // its source read -- by default each value's bytes past its own
        // size -- and a number its field makes text, as it is made.
        let columns = [
            Column::new("t", DataType::Text, "text"),
            Column::new("vec", DataType::Json, "json"),
            Column::new("n", DataType::Text, "text"),
        ];
        let plan = crate::map::plan(&columns, &Options::new("c")).unwrap();
        assert_eq!(
            plan.targets,
            [
                Target::Field("t".into()),
                Target::Field("vec".into()),
                Target::Field("n".into())
            ]
        );
        let types: Vec<Option<DataType>> = columns.iter().map(|c| c.ty.clone()).collect();
        let pairs = 3 * std::mem::size_of::<(String, Expr)>() + 1 + 3 + 1;
        assert_eq!(fields_bytes(&plan), pairs);
        let row = vec![
            Value::Text("x".repeat(100)),
            Value::List(vec![Value::Text("ab".into()), Value::Int(1)]),
            Value::Float(-5e-324),
        ];
        let (row, read) = Rows::new(columns.to_vec(), vec![row])
            .next_counted()
            .unwrap()
            .unwrap();
        let list = 2 * std::mem::size_of::<Value>() + 2;
        assert_eq!(read, 100 + list);
        let mut grown = 0;
        let doc = built(&plan, &types, row, 1, &mut grown).unwrap();
        assert_eq!(doc.len(), 3);
        // Rust writes the float's every digit: `-0.` and 324 decimals.
        let Expr::Lit(Value::Text(n)) = &doc[2].1 else {
            panic!("{doc:?}")
        };
        assert_eq!((n.len(), grown), (327, n.capacity()));
        // The text and the list stay what they were read as: the document
        // holds what was counted.
        let kept: Vec<Value> = doc[..2]
            .iter()
            .map(|(_, e)| match e {
                Expr::Lit(v) => v.clone(),
                _ => Value::Null,
            })
            .collect();
        assert_eq!(values_bytes(&kept), read);
    }

    /// A text bound for a `float` -- SQLite's, a PostgreSQL cell -- past a
    /// float's range is refused naming it, where it read as an infinity or
    /// 0; the infinities and `NaN` spelled as words are kept.
    #[test]
    fn a_text_past_a_float_s_range_is_refused() {
        let float = |s: &str| adapt(Value::Text(s.into()), &DataType::Float, &mut 0);
        let e = float(" 1e400 ").unwrap_err().to_string();
        assert!(e.contains("number `1e400` is past a float's range"), "{e}");
        let e = float("1e-400").unwrap_err().to_string();
        assert!(e.contains("a float is 0 or at least 5e-324"), "{e}");
        assert_eq!(float("-inf").unwrap(), Value::Float(f64::NEG_INFINITY));
        assert_eq!(float("Infinity").unwrap(), Value::Float(f64::INFINITY));
        assert!(matches!(float("nan").unwrap(), Value::Float(f) if f.is_nan()));
        assert_eq!(float("2.5").unwrap(), Value::Float(2.5));
        let e = float("2.5x").unwrap_err().to_string();
        assert!(e.contains("expected float"), "{e}");
    }

    /// Document count in a collection. `Collection` gives stats, not a counter.
    fn count(db: &Database, name: &str) -> usize {
        db.stats()
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .documents
    }

    fn source(rows: Vec<Vec<Value>>) -> Rows {
        Rows::new(
            vec![
                Column::new("id", DataType::Int, "INTEGER"),
                Column::new("title", DataType::Text, "TEXT"),
                Column::new("embed", DataType::Vector(2, VecPrec::F32), "BLOB"),
            ],
            rows,
        )
    }

    fn rows(n: i64) -> Vec<Vec<Value>> {
        (1..=n)
            .map(|i| {
                vec![
                    Value::Int(i),
                    Value::Text(format!("document {i}")),
                    Value::Vector(vec![i as f32, 0.0]),
                ]
            })
            .collect()
    }

    /// A load wakes no statement bound to its collection, which a database
    /// may hold for a collection it makes -- a binding another database
    /// defined, its record (kind 13, op 3) written by hand here: a load's
    /// derived rows are a backfill its operator runs.
    #[test]
    fn a_load_wakes_no_statement_bound_to_its_collection() {
        use fennec_core::codec::{encode_str, put_uvarint};
        let mut body = vec![3u8];
        put_uvarint(&mut body, 0);
        put_uvarint(&mut body, 1);
        put_uvarint(&mut body, fennec_core::named::GRAMMAR_EPOCH as u64);
        body.extend_from_slice(&1u64.to_le_bytes());
        encode_str(&mut body, "tally");
        put_uvarint(&mut body, 0);
        encode_str(&mut body, "docs");
        body.push(1);
        encode_str(&mut body, "create statement tally after insert docs ...");
        let mut file = Database::new().snapshot();
        file.push(13);
        put_uvarint(&mut file, 0);
        put_uvarint(&mut file, body.len() as u64);
        file.extend_from_slice(&body);
        let mut db = Database::new();
        db.load(&file).unwrap();
        let mut src = source(rows(3));
        run(&mut src, &mut db, &Options::new("docs")).unwrap();
        assert_eq!(db.collection("docs").unwrap().bound, 1, "bound as made");
        assert_eq!(count(&db, "docs"), 3);
    }

    #[test]
    fn loads_rows_and_preserves_source_ids() {
        let mut src = source(rows(5));
        let mut db = Database::new();
        let s = run(&mut src, &mut db, &Options::new("m")).unwrap();
        assert_eq!(s.rows, 5);

        let out = db
            .execute(&Statement::Select(Select {
                collection: "m".into(),
                project: Some(vec!["id".into(), "title".into()]),
                ..Default::default()
            }))
            .unwrap();
        let Response::Rows(rs) = out else { panic!() };
        assert_eq!(rs.rows.len(), 5);
        let mut ids: Vec<i64> = rs
            .rows
            .iter()
            .map(|r| match &r.values[0] {
                Value::Int(n) => *n,
                other => panic!("{other:?}"),
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2, 3, 4, 5], "the source ids must be preserved");
    }

    /// No row may be lost at a batch boundary: the last partial batch is written too.
    #[test]
    fn partial_final_batch_is_written() {
        for n in [1, 99, 100, 101, 250] {
            let mut src = source(rows(n));
            let mut db = Database::new();
            let mut o = Options::new("m");
            o.batch = 100;
            let s = run(&mut src, &mut db, &o).unwrap();
            assert_eq!(s.rows, n as u64, "n={n}");
            assert_eq!(count(&db, "m"), n as usize, "n={n}");
        }
    }

    /// An id met twice stops the load, in the batch it is in or a later
    /// one, naming the column, the id, the collection and what to give
    /// instead: put, the second row was written over the first -- a key of
    /// `(tenant, id)` is a common table's -- and the count said that every
    /// row came. A row with no id takes the next free one, which a row after
    /// it may hold: refused too, and said.
    #[test]
    fn an_id_met_twice_stops_the_load() {
        let table = |ids: &[Option<i64>]| {
            let cols = vec![
                Column::new("n", DataType::Int, "INTEGER"),
                Column::new("id", DataType::Int, "INTEGER"),
            ];
            let row = |(at, id): (usize, &Option<i64>)| {
                vec![Value::Int(at as i64), id.map_or(Value::Null, Value::Int)]
            };
            Rows::new(cols, ids.iter().enumerate().map(row).collect())
        };
        let load = |ids: &[Option<i64>], batch: usize, id: IdSource| {
            let mut db = Database::new();
            let mut o = Options::new("m");
            (o.batch, o.id) = (batch, id);
            run(&mut table(ids), &mut db, &o)
                .map(|s| (s.rows as usize, count(&db, "m")))
                .map_err(|e| e.to_string())
        };
        let twice = [Some(1), Some(2), Some(1), Some(3)];
        for (batch, rows) in [(100, "rows 1-4"), (2, "rows 3-4"), (1, "row 3")] {
            assert_eq!(
                load(&twice, batch, IdSource::Auto).unwrap_err(),
                format!(
                    "duplicate: `id` repeats in the source: `m` holds a document 1 already \
                     ({rows}). Name a column that does not with --id, or give --id none"
                )
            );
        }
        let null = [Some(1), None, Some(2)];
        assert_eq!(
            load(&null, 100, IdSource::Auto).unwrap_err(),
            "duplicate: `id` repeats in the source, or is null in a row that took the next \
             free id: `m` holds a document 2 already (rows 1-3). Name a column that does \
             neither with --id, or give --id none"
        );
        // A null no row's id meets, another column's ids and none at all.
        assert_eq!(
            load(&[Some(1), None, Some(3)], 1, IdSource::Auto),
            Ok((3, 3))
        );
        assert_eq!(load(&twice[..2], 1, IdSource::Auto), Ok((2, 2)));
        for ids in [&twice[..], &null[..]] {
            assert_eq!(
                load(ids, 2, IdSource::Generated),
                Ok((ids.len(), ids.len()))
            );
        }
        // A follower finds a row again by its key: it takes no `--id none`.
        let db = std::sync::RwLock::new(Database::new());
        let mut o = Options::new("m");
        o.follows = true;
        let copied = run_locked(&mut table(&twice), &db, &o, &mut |_| {});
        let e = copied.unwrap_err().to_string();
        assert!(e.ends_with("Name a column that does not with --id"), "{e}");
    }

    fn where_expr(src: &str) -> Expr {
        let Statement::Select(sel) = fennec_ql::parse_one(&format!("get t where {src}")).unwrap()
        else {
            panic!()
        };
        sel.filter.unwrap()
    }

    #[test]
    fn filter_skips_rows_before_writing() {
        let mut src = source(rows(10));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.filter = Some(where_expr("title = \"document 3\""));
        let s = run(&mut src, &mut db, &o).unwrap();
        assert_eq!(s.rows, 1);
        assert_eq!(s.skipped, 9);
        assert_eq!(count(&db, "m"), 1);
    }

    /// The filter must be able to see the document id as well.
    #[test]
    fn filter_can_use_the_document_id() {
        let mut src = source(rows(10));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.filter = Some(where_expr("id > 7"));
        let s = run(&mut src, &mut db, &o).unwrap();
        assert_eq!(s.rows, 3, "8, 9, 10");
        assert_eq!(s.skipped, 7);
    }

    /// `--limit` counts *after* the filter: the user wants that many documents.
    #[test]
    fn limit_counts_rows_that_survive_the_filter() {
        let mut src = source(rows(100));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.filter = Some(where_expr("id > 50"));
        o.limit = Some(5);
        let s = run(&mut src, &mut db, &o).unwrap();
        assert_eq!(s.rows, 5);
        assert_eq!(count(&db, "m"), 5);
    }

    /// Asking about a field that does not exist must not silently drop every row.
    #[test]
    fn filter_on_unknown_field_is_an_error() {
        let mut src = source(rows(3));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.filter = Some(where_expr("no_such = 1"));
        let e = run(&mut src, &mut db, &o).unwrap_err().to_string();
        assert!(e.contains("no_such"), "{e}");
        assert!(e.contains("field names of the target schema"), "{e}");
    }

    /// Nor one comparing a column with a value of another kind, which holds
    /// for every row or for none: refused with the plan, `--dry-run`'s too,
    /// before the collection is made.
    #[test]
    fn a_filter_comparing_a_column_with_another_kind_is_an_error() {
        let mut o = Options::new("m");
        for (text, why) in [
            (
                "title < 5",
                "`title` is text, and 5 is int: `<` between them holds for every row or for none",
            ),
            (
                "id > '7'",
                "`id` is int, and '7' is text: `>` between them holds for every row or for none",
            ),
            (
                "id = '7'",
                "`id` is int, and '7' is text: `=` between them holds for every row or for none",
            ),
            (
                "not title in [5]",
                "`title` is text, and 5 is int: `=` between them holds for every row or for none",
            ),
        ] {
            o.filter = Some(where_expr(text));
            let mut db = Database::new();
            let e = run(&mut source(rows(3)), &mut db, &o).unwrap_err();
            assert_eq!(e, Error::Query(why.into()), "{text}");
            assert!(db.collection("m").is_err(), "{text}: nothing is made");
        }
        o.filter = Some(where_expr("id > 1 and title < 'e'"));
        let mut db = Database::new();
        assert_eq!(run(&mut source(rows(3)), &mut db, &o).unwrap().rows, 2);
    }

    /// Builtin functions must be usable in a filter.
    #[test]
    fn builtin_functions_work_in_filters() {
        let mut src = source(rows(3));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.filter = Some(where_expr("upper(title) = \"DOCUMENT 2\""));
        let s = run(&mut src, &mut db, &o).unwrap();
        assert_eq!(s.rows, 1);
        assert_eq!(s.skipped, 2);
    }

    #[test]
    fn limit_stops_early() {
        let mut src = source(rows(50));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.limit = Some(7);
        assert_eq!(run(&mut src, &mut db, &o).unwrap().rows, 7);
    }

    #[test]
    fn index_is_built_after_load() {
        let mut src = source(rows(20));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.indexes.push((
            "embed".into(),
            IndexKind::Vector(VectorIndexSpec::default()),
        ));
        run(&mut src, &mut db, &o).unwrap();

        let stats = db.stats();
        let vi = &stats[0].vector_indexes;
        assert_eq!(vi.len(), 1, "the vector index was not built");
        assert_eq!(vi[0].field, "embed");
        assert_eq!(vi[0].count, 20);
    }

    /// `--index owner,at desc@sorted`: an index over several fields, built
    /// once the rows are in; one over a part no order has refused before
    /// anything is written.
    #[test]
    fn an_index_over_several_fields_is_built_after_load() {
        let table = || {
            Rows::new(
                vec![
                    Column::new("id", DataType::Int, "INTEGER"),
                    Column::new("owner", DataType::Int, "INTEGER"),
                    Column::new("at", DataType::Int, "INTEGER"),
                    Column::new("embed", DataType::Vector(2, VecPrec::F32), "BLOB"),
                ],
                (1..=30)
                    .map(|i| {
                        vec![
                            Value::Int(i),
                            Value::Int(i % 3),
                            Value::Int(i),
                            Value::Vector(vec![1.0, 0.0]),
                        ]
                    })
                    .collect(),
            )
        };
        let mut o = Options::new("m");
        let c = crate::args::parse_composite("owner,embed@sorted")
            .unwrap()
            .unwrap();
        o.composites.push(c);
        let e = run(&mut table(), &mut Database::new(), &o).unwrap_err();
        assert!(e.to_string().contains("orders bool, int"), "{e}");
        assert!(o.composites.pop().is_some());
        o.composites.push(
            crate::args::parse_composite("owner, at desc@sorted")
                .unwrap()
                .unwrap(),
        );
        let mut db = Database::new();
        run(&mut table(), &mut db, &o).unwrap();
        let q =
            fennec_ql::parse_one("explain get m where owner = 1 order at desc limit 2").unwrap();
        let Ok(Response::Rows(plan)) = db.query(&q, &[]) else {
            panic!()
        };
        assert!(
            format!("{:?}", plan.rows[0].values).contains("walked the index on (owner, at desc)"),
            "{plan:?}"
        );
    }

    /// An unparseable value has to say which row it was on; in a 2000-row
    /// batch an error without a position is useless.
    #[test]
    fn unparseable_value_reports_row_window() {
        let cols = vec![Column::new("score", DataType::Int, "INTEGER")];
        let mut src = Rows::new(
            cols,
            vec![
                vec![Value::Int(1)],
                vec![Value::Int(2)],
                vec![Value::Text("abc".into())],
            ],
        );
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.batch = 10;
        let e = run(&mut src, &mut db, &o).unwrap_err().to_string();
        assert!(e.contains("expected int"), "{e}");
        assert!(e.contains("row 3, field `score`"), "{e}");
    }

    /// In SQLite the type belongs to the value rather than the column: a
    /// TEXT column can hold a number and an INTEGER column the text of one.
    /// These are not errors but ordinary cases that have to be converted.
    #[test]
    fn loose_source_types_are_reconciled() {
        let cols = vec![
            Column::new("score", DataType::Int, "INTEGER"),
            Column::new("name", DataType::Text, "TEXT"),
            Column::new("active", DataType::Bool, "BOOLEAN"),
            Column::new("ratio", DataType::Float, "REAL"),
        ];
        let mut src = Rows::new(
            cols,
            vec![vec![
                Value::Text(" 42 ".into()),
                Value::Int(7),
                Value::Int(1),
                Value::Text("2.5".into()),
            ]],
        );
        let mut db = Database::new();
        run(&mut src, &mut db, &Options::new("m")).unwrap();

        let Response::Rows(rs) = db
            .execute(&Statement::Select(Select {
                collection: "m".into(),
                project: Some(vec![
                    "score".into(),
                    "name".into(),
                    "active".into(),
                    "ratio".into(),
                ]),
                ..Default::default()
            }))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            rs.rows[0].values,
            vec![
                Value::Int(42),
                Value::Text("7".into()),
                Value::Bool(true),
                Value::Float(2.5),
            ]
        );
    }

    /// A BLOB marked with `--vector` is parsed as f32 little-endian -- the
    /// same encoding fennec-bench writes into SQLite.
    /// fennec-bench'in SQLite'a yazdigi kodlamanin aynisi.
    #[test]
    fn blob_becomes_vector_under_vector_flag() {
        let v: Vec<f32> = vec![1.5, -2.0, 0.25];
        let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
        let mut src = Rows::new(
            vec![Column::new("embed", DataType::Bytes, "BLOB")],
            vec![vec![Value::Bytes(bytes)]],
        );
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.vectors.push(("embed".into(), 3));
        run(&mut src, &mut db, &o).unwrap();

        let Response::Rows(rs) = db
            .execute(&Statement::Select(Select {
                collection: "m".into(),
                project: Some(vec!["embed".into()]),
                ..Default::default()
            }))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(rs.rows[0].values[0], Value::Vector(v));
    }

    /// Random bytes can produce a NaN when read as f32. If a NaN enters a
    /// vector index, HNSW's sorting panics; the import has to stop first.
    #[test]
    fn non_finite_vector_is_refused() {
        // 0x7FC00000 = NaN
        let bytes = vec![0x00, 0x00, 0xC0, 0x7F, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut src = Rows::new(
            vec![Column::new("embed", DataType::Bytes, "BLOB")],
            vec![vec![Value::Bytes(bytes)]],
        );
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.vectors.push(("embed".into(), 3));
        o.indexes.push((
            "embed".into(),
            IndexKind::Vector(VectorIndexSpec::default()),
        ));
        let e = run(&mut src, &mut db, &o).unwrap_err().to_string();
        assert!(e.contains("not finite"), "{e}");
        assert!(e.contains("row 1, field `embed`"), "{e}");
    }

    /// A PostgreSQL `float8[]` arrives as a list, and a `NaN` or an
    /// infinity in it was put into a vector field unchecked, the `put`
    /// making the list a vector; a `float` column and a `[float]` one keep
    /// theirs, as PostgreSQL does.
    #[test]
    fn non_finite_list_for_a_vector_is_refused() {
        let list = |x: f64| Value::List(vec![Value::Float(1.0), Value::Float(x), Value::Int(2)]);
        for (x, shown) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            let mut src = Rows::new(
                vec![
                    Column::new(
                        "embed",
                        DataType::List(Box::new(DataType::Float)),
                        "_float8",
                    ),
                    Column::new("xs", DataType::List(Box::new(DataType::Float)), "_float8"),
                    Column::new("x", DataType::Float, "float8"),
                ],
                vec![
                    vec![list(0.5), list(x), Value::Text(shown.into())],
                    vec![list(x), list(x), Value::Float(x)],
                ],
            );
            let mut db = Database::new();
            let mut o = Options::new("m");
            o.vectors.push(("embed".into(), 3));
            let e = run(&mut src, &mut db, &o).unwrap_err().to_string();
            assert!(e.contains("component 1 of the vector is not finite"), "{e}");
            assert!(e.contains("row 2, field `embed`"), "{e}");
            // Without the vector, the row before it went in whole.
            let mut src = Rows::new(
                vec![
                    Column::new("xs", DataType::List(Box::new(DataType::Float)), "_float8"),
                    Column::new("x", DataType::Float, "float8"),
                ],
                vec![vec![list(x), Value::Text(shown.into())]],
            );
            let mut db = Database::new();
            run(&mut src, &mut db, &Options::new("m")).unwrap();
            let Response::Rows(rs) = db
                .execute(&Statement::Select(Select {
                    collection: "m".into(),
                    project: Some(vec!["xs".into(), "x".into()]),
                    ..Default::default()
                }))
                .unwrap()
            else {
                panic!()
            };
            let same = |v: &Value| matches!(v, Value::Float(f) if f.to_bits() == x.to_bits());
            assert!(same(&rs.rows[0].values[1]), "{:?}", rs.rows[0]);
            match &rs.rows[0].values[0] {
                Value::List(items) => assert!(same(&items[1]), "{items:?}"),
                v => panic!("{v:?}"),
            }
        }
    }

    /// A `float8[]` holds numbers past an `f32`'s range, `1e39`, whose `f32`
    /// is an infinity: the import stops naming the row, the field and the
    /// component, in the engine's words, as it does at a `NaN`; a
    /// `vector<N, f16>` stops at one past 65 504, a BLOB's `f32`s too. The
    /// largest `f32` goes in.
    #[test]
    fn a_component_past_what_the_field_holds_stops_the_import() {
        let list = |x: f64| Value::List(vec![Value::Float(0.5), Value::Float(x), Value::Int(2)]);
        let source = |embed: Value, ty: &str| {
            Rows::new(
                vec![Column::new(
                    "embed",
                    DataType::List(Box::new(DataType::Float)),
                    ty,
                )],
                vec![vec![list(0.25)], vec![embed]],
            )
        };
        for x in [1e39, -3.4028236e38] {
            let mut db = Database::new();
            let mut o = Options::new("m");
            o.vectors.push(("embed".into(), 3));
            let e = run(&mut source(list(x), "_float8"), &mut db, &o)
                .unwrap_err()
                .to_string();
            let says = format!(
                "row 2, field `embed`: component 1 of the vector, {x}: a vector's component is a \
                 number at most 3.4028235e38 either side of 0"
            );
            assert!(e.contains(&says), "{e}");
        }
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.vectors.push(("embed".into(), 3));
        run(&mut source(list(3.4028235e38), "_float8"), &mut db, &o).unwrap();
        // An `f16` field holds 65 504 at most, from a list or a BLOB.
        let half = |rows: Vec<Vec<Value>>, ty: DataType| {
            let mut src = Rows::new(vec![Column::new("embed", ty, "BLOB")], rows);
            let mut db = Database::new();
            let mut o = Options::new("m");
            o.casts
                .push(("embed".into(), DataType::Vector(3, VecPrec::F16)));
            run(&mut src, &mut db, &o).map_err(|e| e.to_string())
        };
        let blob = |x: f32| {
            let v = [0.5f32, x, 2.0];
            Value::Bytes(v.iter().flat_map(|f| f.to_le_bytes()).collect())
        };
        let says = "row 1, field `embed`: component 1 of the vector, 70000: an f16 vector's \
                    component is a number at most 65504 either side of 0";
        let e = half(vec![vec![blob(70000.0)]], DataType::Bytes).unwrap_err();
        assert!(e.contains(says), "{e}");
        let float = DataType::List(Box::new(DataType::Float));
        let e = half(vec![vec![list(70000.0)]], float.clone()).unwrap_err();
        assert!(e.contains(says), "{e}");
        half(vec![vec![blob(65504.0)], vec![list(-65504.0)]], float).unwrap();
    }

    /// A wrongly sized BLOB must not be truncated silently.
    #[test]
    fn wrong_sized_blob_is_rejected() {
        let mut src = Rows::new(
            vec![Column::new("embed", DataType::Bytes, "BLOB")],
            vec![vec![Value::Bytes(vec![0; 10])]],
        );
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.vectors.push(("embed".into(), 3));
        let e = run(&mut src, &mut db, &o).unwrap_err().to_string();
        assert!(e.contains("expects 12 bytes"), "{e}");
        assert!(e.contains("row 1, field `embed`"), "{e}");
    }

    #[test]
    fn generated_ids_when_source_id_suppressed() {
        let mut src = source(rows(3));
        let mut db = Database::new();
        let mut o = Options::new("m");
        o.id = IdSource::Generated;
        run(&mut src, &mut db, &o).unwrap();
        // id now stands as an ordinary field.
        assert!(db
            .collection("m")
            .unwrap()
            .schema
            .field("source_id")
            .is_some());
    }

    #[test]
    fn null_id_falls_back_to_generated() {
        let mut r = rows(2);
        r[0][0] = Value::Null;
        let mut src = source(r);
        let mut db = Database::new();
        run(&mut src, &mut db, &Options::new("m")).unwrap();
        assert_eq!(count(&db, "m"), 2);
    }

    #[test]
    fn empty_source_creates_empty_collection() {
        let mut src = source(vec![]);
        let mut db = Database::new();
        let s = run(&mut src, &mut db, &Options::new("m")).unwrap();
        assert_eq!(s.rows, 0);
        assert_eq!(count(&db, "m"), 0);
    }
}
