//! A schema declared in code: the description every SDK's declarations
//! compile to, and the plan that brings a database to it.
//!
//! An app that makes its own database declares its collections in its own
//! language -- `fennecTable(...)` in TypeScript, and the other SDKs in theirs
//! -- and each declaration compiles to one JSON description, written down
//! here, so that the comparison with the database and what it leads to is
//! written once rather than once a language:
//!
//! ```text
//! {"format": 1,
//!  "collections": [
//!    {"name": "todos", "fields": [
//!      {"name": "title", "type": "text", "required": true, "collate": "tr",
//!       "index": {"kind": "text", "prefix": 6}},
//!      {"name": "email", "type": "text", "nocase": true, "index": {"kind": "unique"}},
//!      {"name": "meta", "type": "json",
//!       "paths": [{"path": "lang", "index": {"kind": "hash"}}]}],
//!     "indexes": [{"kind": "sorted",
//!                  "keys": [{"field": "owner"}, {"field": "at", "desc": true}]}]}],
//!  "migrations": ["alter collection todos rename field name to title",
//!                 {"rebuild": {"collection": "todos", "field": "done"}}]}
//! ```
//!
//! A description holds what a declaration says and no more: an option left
//! out takes the engine's default, so the defaults live here and in the
//! parser alone, not in every SDK. [`describe`] writes a database's schema
//! the same way, every option spelled out.
//!
//! [`plan`] compares a database's schemas with a description. What only
//! adds -- a collection, a field, an index on a field or a path that has
//! none -- comes back as the statements that make it; what would lose data
//! or could mean two things -- a field the code lacks (dropped, or renamed?),
//! a type, a collation, `nocase` or a `required` changed, an index changed
//! or taken off -- comes back as a refusal saying what differs and how to resolve it.
//! The resolution is a migration: FennecQL, run once and recorded in
//! `_migrations` by whoever applies the plan (`fennec-abi`), since running a
//! statement takes the parser, which this crate does not have.

use std::borrow::Borrow;

use crate::collate::Collation;
use crate::error::{Error, Result};
use crate::json;
use crate::schema::{
    split_path, ttl_text, Composite, Field, IndexKind, Metric, Quant, Schema, TextIndexSpec,
    VectorIndexSpec, MAX_DIM, MAX_M,
};
use crate::value::{DataType, Value, VecPrec};

/// The description's format. A description says which it is written in, and
/// one of another is refused rather than read as this one.
pub const FORMAT: i64 = 1;

/// Where the migrations applied are recorded, one row each: its number,
/// its text and when it was applied.
pub const MIGRATIONS: &str = "_migrations";

/// The collection [`MIGRATIONS`] names, as it is made.
pub const MIGRATIONS_DDL: &str =
    "create collection if not exists _migrations (n int @unique, text text, at timestamp)";

/// A server's `Idempotency-Key`s, each with the answer kept for it
/// (`fennec_http::idempotent`).
pub const IDEMPOTENCY: &str = "_idempotency";
/// `/_changes`' consumers' cursors (`fennec_http::cdc`).
pub const CONSUMERS: &str = "_consumers";
/// `--follow`'s record of which collection follows which slot
/// (`fennec_import::follow`).
pub const FOLLOW: &str = "_follow";
/// A webhook consumer's keys, a row an event taken (F4,
/// `engine::HOOK_EVENTS`).
pub const HOOK_EVENTS: &str = "_hook_events";
/// A synced replica's shapes, queue and optimistic rows
/// (`fennec_abi::sync`), in the replica's own file.
pub const SYNC_SHAPES: &str = "_sync_shapes";
pub const SYNC_QUEUE: &str = "_sync_queue";
pub const SYNC_TEMPS: &str = "_sync_temps";
/// The parts of a seed sent in parts, held aside until its last lands
/// them in one block (`fennec_abi::sync`).
pub const SYNC_SEED: &str = "_sync_seed";
/// The history each shape's cursor is of, as its last seed named it: a
/// stream resumed names it, and is seeded again where the server no longer
/// holds the cursor on it (`fennec_abi::sync`). Written by a seed alone,
/// never by a change, which a field of `_sync_shapes` would have cost.
pub const SYNC_HISTORY: &str = "_sync_history";
/// Whose a synced replica is: the account of the first token it held, a
/// start or a token of another refused (`fennec_abi::sync::account`).
pub const SYNC_ACCOUNT: &str = "_sync_account";
/// What each shape's collection was made of, and whether the server's schema
/// was looked at since its last seed, which says nothing of one
/// (`fennec_abi::sync`).
pub const SYNC_SCHEMA: &str = "_sync_schema";

/// The collections the database's own code makes, writes and reads, named
/// once here for every crate that keeps one. Every name starting with `_`
/// is the database's ([`own`]), these and any added later, so a surface
/// holding them out asks [`own`] and never this list: it is what the tests
/// walk and the docs name, and a new one goes here beside its constant.
pub const OWN: [&str; 12] = [
    MIGRATIONS,
    IDEMPOTENCY,
    CONSUMERS,
    FOLLOW,
    HOOK_EVENTS,
    SYNC_SHAPES,
    SYNC_QUEUE,
    SYNC_TEMPS,
    SYNC_SEED,
    SYNC_HISTORY,
    SYNC_ACCOUNT,
    SYNC_SCHEMA,
];

/// A description read: the collections declared, and the migrations.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub collections: Vec<Schema>,
    /// The named statements the FennecQL text declares, each after the
    /// collections it names (`fennec_ql::schema_into`), planned by
    /// [`plan_of`] against the database's.
    #[cfg(feature = "statements")]
    pub statements: Vec<crate::named::Definition>,
    /// The collections as FennecQL text (`"fennecql"`), for the caller that
    /// has the parser to read them into `collections`
    /// (`fennec_ql::schema_text`).
    pub text: Option<String>,
    pub migrations: Vec<Migration>,
    /// The statements bound to a collection's writes that a description's
    /// JSON lists beside it (`"bindings"`, as `GET /_schema` writes them to
    /// the server's token): the collection, the statement's name, the
    /// events it is listed with, where it is, and its text, for the caller
    /// that has the parser to read into `statements`
    /// (`fennec_ql::bound_into`), each held to the collection it is listed
    /// beside and to the events listed: the text's are the binding's, and
    /// a description claiming others is refused.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub bound: Vec<(String, String, Option<String>, String)>,
    /// The scheduled statements a description's JSON lists after its
    /// collections (`"schedules"`, as `GET /_schema` writes them to the
    /// server's token): each statement's name, the schedule it is listed
    /// with, where it is, and its text, for the caller that has the parser
    /// to read into `statements` (`fennec_ql::bound_into`), held to the
    /// schedule listed as the text writes it. What `GET /_schema` says of
    /// its runs beside them -- `next`, `last`, `held` -- is the server's
    /// to tell, and no plan reads it.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub scheduled: Vec<(String, Option<String>, String)>,
    /// The webhook consumers a description's JSON lists after its
    /// collections (`"hooks"`, as `GET /_schema` writes them to the
    /// server's token): each statement's name, the hook it is listed with,
    /// where it is, and its text, read back as the scheduled ones are and
    /// held to the hook its text takes. Whether the server holds a secret
    /// for it (`armed`) is the server's to tell, and no plan reads it.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub hooked: Vec<(String, Option<String>, String)>,
    /// The bound, scheduled and hooked statements a description's JSON lists
    /// `broken`, as `GET /_schema` lists one whose dependency the schema
    /// lost: read back as their definitions held to no dependency
    /// (`fennec_ql::bound_into`), so the server's own description plans
    /// nothing for them, and the plan compares them as it does any other.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    pub broken: Vec<String>,
}

/// One migration: run once, in order, and recorded.
#[derive(Debug, Clone, PartialEq)]
pub enum Migration {
    /// FennecQL statements, run as written.
    Text(String),
    /// A field made again as the description declares it -- its type,
    /// collation, `nocase` and index -- and its values copied over: what
    /// resolves a changed index, collation or `nocase`, which no statement
    /// changes in place.
    Rebuild { collection: String, field: String },
}

/// How [`plan`] reads a difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The code owns the schema: what it adds is applied, and the database
    /// holds nothing it does not declare.
    Apply,
    /// The database's owner is elsewhere -- a server a replica follows, or
    /// one a client reaches without the right to change it: nothing is
    /// applied, everything the code declares must be there as declared, and
    /// what the database holds beyond it is its owner's business.
    Follow,
}

/// What a database needs to hold what the code declares.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// FennecQL that adds what is missing, in order; empty under
    /// [`Mode::Follow`].
    pub statements: Vec<String>,
    /// What cannot be applied as it stands, each with its resolution.
    pub refusals: Vec<Refusal>,
}

/// A difference the plan does not apply.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    /// What kind: `field_not_declared`, `statement_contract_changed`,
    /// `type_changed`, `required_changed`, `required_added`,
    /// `collate_changed`, `nocase_changed`, `index_changed`,
    /// `index_removed`, and under
    /// [`Mode::Follow`] `collection_missing`, `field_missing`,
    /// `index_missing`, `statement_missing`, `statement_changed`.
    pub kind: &'static str,
    /// The collection, or the named statement a `statement_*` kind is of.
    pub collection: String,
    /// The field, or the path into a json field (`meta.lang`); `None` for
    /// the collection itself.
    pub field: Option<String>,
    /// What differs.
    pub message: String,
    /// How to resolve it.
    pub fix: String,
}

// ------------------------------------------------------------------ reading
//
// Written for the browser module's size: every refusal goes through one
// `bad`, a place and a reason, and text is joined by `cat` rather than
// `format!` -- each `format!` is its own code -- and nothing here slices a
// `str` in a way that can panic, which brings a `char`'s formatting back
// (`make size-report`).

/// Reads a description.
pub fn parse(src: &str) -> Result<Declared> {
    let top = json::parse_json(src)?;
    let top = object(&top, "the description")?;
    // A server's `schedules` and `hooks` natively; the browser module,
    // which runs none and reads a description as `fennecql`, takes no such
    // member.
    #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
    let members: &[&str] = &["format", "collections", "fennecql", "migrations"];
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    let members: &[&str] = &[
        "format",
        "collections",
        "fennecql",
        "migrations",
        "schedules",
        "hooks",
    ];
    only(top, members, "the description")?;
    if !matches!(member(top, "format"), Some(Value::Int(FORMAT))) {
        return Err(bad(
            "the description",
            "is not in format 1, the one this build reads",
        ));
    }
    let text = match member(top, "fennecql") {
        None => None,
        Some(Value::Text(t)) if member(top, "collections").is_none() => Some(t.clone()),
        Some(_) => {
            return Err(bad(
                "the description",
                "holds its collections once: `collections` or `fennecql`",
            ))
        }
    };
    // The browser module reads a schema as FennecQL alone: it carries the
    // parser already, where reading the collections' JSON was 8 KB of it.
    #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
    let collections = match member(top, "collections") {
        Some(_) => {
            return Err(bad(
                "the description",
                "reaches the browser module as `fennecql`",
            ))
        }
        None => Vec::new(),
    };
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    let mut broken = Vec::new();
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    let (collections, bound) = collections(
        list(member(top, "collections"), "collections")?,
        &mut broken,
    )?;
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    let scheduled = listed(
        list(member(top, "schedules"), "schedules")?,
        &SCHEDULED,
        &mut broken,
    )?;
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    let hooked = listed(list(member(top, "hooks"), "hooks")?, &HOOKED, &mut broken)?;
    let mut migrations = Vec::new();
    for m in list(member(top, "migrations"), "migrations")? {
        migrations.push(match m {
            Value::Text(t) if !blank(t) => Migration::Text(t.clone()),
            Value::Object(o) if only(o, &["rebuild"], "a migration").is_ok() => {
                let r = object(member(o, "rebuild").unwrap_or(&Value::Null), "a rebuild")?;
                only(r, &["collection", "field"], "a rebuild")?;
                Migration::Rebuild {
                    collection: name(r, "collection", "a rebuild")?,
                    field: name(r, "field", "a rebuild")?,
                }
            }
            _ => {
                return Err(bad(
                    "a migration",
                    "is FennecQL text or {\"rebuild\": {collection, field}}",
                ))
            }
        });
    }
    Ok(Declared {
        #[cfg(feature = "statements")]
        statements: Vec::new(),
        collections,
        text,
        migrations,
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        bound,
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        scheduled,
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        hooked,
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        broken,
    })
}

/// What a scheduled statement is listed with: its name, its schedule, its
/// text, `broken`, and what the server tells of its runs (`next`, `last`,
/// `held`), which no plan reads.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
const SCHEDULED: [&str; 7] = ["name", "schedule", "text", "broken", "next", "last", "held"];

/// What a webhook consumer is listed with: its name, its hook, its text,
/// `broken`, and whether the server holds a secret for it (`armed`), which
/// no plan reads.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
const HOOKED: [&str; 5] = ["name", "hook", "text", "broken", "armed"];

/// A description's scheduled statements ([`Declared::scheduled`]) or its
/// webhook consumers ([`Declared::hooked`]), each listed with `members` --
/// its name, then what it is listed with (`schedule`, `hook`), then its
/// text: each a name, what it is listed with where it is, and its text.
/// One reader for both lists: a copy each was the plan's size twice.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
fn listed(
    all: &[Value],
    members: &[&str],
    broken: &mut Vec<String>,
) -> Result<Vec<(String, Option<String>, String)>> {
    let what = match members[1] {
        "hook" => "a webhook consumer",
        _ => "a scheduled statement",
    };
    let mut out = Vec::new();
    for s in all {
        let s = object(s, what)?;
        only(s, members, what)?;
        let n = name(s, "name", what)?;
        listed_broken(s, &n, broken)?;
        let schedule = match member(s, members[1]) {
            None => None,
            Some(Value::Text(t)) => Some(t.clone()),
            Some(_) => {
                return Err(bad(
                    &n,
                    &cat(&["is listed with a `", members[1], "` that is not a text"]),
                ))
            }
        };
        let Some(Value::Text(text)) = member(s, "text") else {
            return Err(bad(
                &n,
                "is listed with its `text`, the definition as written",
            ));
        };
        #[cfg(target_arch = "wasm32")]
        crate::engine::one_more(&mut out)?;
        out.push((n, schedule, text.clone()));
    }
    Ok(out)
}

/// A description's bound statements, read from its collections
/// ([`Declared::bound`]).
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
type Bound = Vec<(String, String, Option<String>, String)>;

/// A bound, scheduled or hooked statement listed `broken`, with why, noted in
/// `broken` ([`Declared::broken`]).
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
fn listed_broken(o: &[(String, Value)], n: &str, broken: &mut Vec<String>) -> Result<()> {
    match member(o, "broken") {
        None => {}
        Some(Value::Text(_)) => broken.push(n.to_string()),
        Some(_) => return Err(bad(n, "is listed `broken` with what is not a text")),
    }
    Ok(())
}

#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
fn collections(all: &[Value], broken: &mut Vec<String>) -> Result<(Vec<Schema>, Bound)> {
    let mut out: Vec<Schema> = Vec::new();
    let mut bound = Vec::new();
    for c in all {
        // A schema is several times its JSON, which was asked as it was read.
        #[cfg(target_arch = "wasm32")]
        crate::engine::one_more(&mut out)?;
        let s = collection(c)?;
        if out.iter().any(|o| o.name == s.name) {
            return Err(bad(&s.name, "is declared twice"));
        }
        let o = object(c, "a collection")?;
        for b in list(member(o, "bindings"), "bindings")? {
            let b = object(b, "a binding")?;
            only(b, &["name", "events", "text", "broken"], "a binding")?;
            let n = name(b, "name", "a binding")?;
            listed_broken(b, &n, broken)?;
            let events = match member(b, "events") {
                None => None,
                Some(Value::Text(e)) => Some(e.clone()),
                Some(_) => return Err(bad(&n, "is listed with `events` that are not a text")),
            };
            let Some(Value::Text(text)) = member(b, "text") else {
                return Err(bad(
                    &n,
                    "is listed with its `text`, the definition as written",
                ));
            };
            #[cfg(target_arch = "wasm32")]
            crate::engine::one_more(&mut bound)?;
            bound.push((s.name.clone(), n, events, text.clone()));
        }
        out.push(s);
    }
    Ok((out, bound))
}

fn blank(t: &str) -> bool {
    t.bytes().all(|b| b.is_ascii_whitespace())
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn collection(v: &Value) -> Result<Schema> {
    let o = object(v, "a collection")?;
    only(
        o,
        &["name", "fields", "indexes", "bindings"],
        "a collection",
    )?;
    let cname = name(o, "name", "a collection")?;
    let mut fields = Vec::new();
    let mut paths = Vec::new();
    let declared = list(member(o, "fields"), "fields")?;
    if declared.is_empty() {
        return Err(bad(&cname, "declares no field"));
    }
    for f in declared {
        let (field, its) = field(&cname, f)?;
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        crate::engine::one_more(&mut fields)?;
        fields.push(field);
        paths.extend(its);
    }
    let mut schema = Schema::new(cname.clone(), fields)?;
    for p in paths {
        let at = cat(&[&cname, ".", &p.name]);
        schema.path_of(&p.name)?;
        if schema.path(&p.name).is_some() {
            return Err(bad(&at, "is declared twice"));
        }
        p.index.check(&p.name, &p.ty)?;
        schema.add_path(p);
    }
    for ix in list(member(o, "indexes"), "indexes")? {
        schema.add_composite(composite(ix, &cname)?)?;
    }
    Ok(schema)
}

/// An index over several fields: `{"kind": "sorted" | "unique", "keys":
/// [{"field": "owner"}, {"field": "at", "desc": true}]}`.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn composite(v: &Value, at: &str) -> Result<Composite> {
    let o = object(v, "an index")?;
    only(o, &["kind", "keys"], at)?;
    let unique = match member(o, "kind") {
        Some(Value::Text(k)) if k == "sorted" || k == "unique" => k == "unique",
        _ => {
            return Err(bad(
                at,
                "has an index over several fields of no kind there is: sorted or unique",
            ))
        }
    };
    let mut keys = Vec::new();
    for k in list(member(o, "keys"), "keys")? {
        let ko = object(k, "a key")?;
        only(ko, &["field", "desc"], at)?;
        let field = match member(ko, "field") {
            Some(Value::Text(f)) if split_path(f).map_or(is_name(f), |(h, _)| is_name(h)) => {
                f.clone()
            }
            _ => return Err(bad(at, "has an index key that names no field")),
        };
        keys.push((field, flag(ko, "desc", at)?));
    }
    Ok(Composite { keys, unique })
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn field(collection: &str, v: &Value) -> Result<(Field, Vec<Field>)> {
    let o = object(v, "a field")?;
    only(
        o,
        &[
            "name", "type", "required", "collate", "nocase", "index", "also", "paths",
        ],
        "a field",
    )?;
    let fname = name(o, "name", "a field")?;
    let at = cat(&[collection, ".", &fname]);
    let ty = match member(o, "type") {
        Some(Value::Text(t)) => type_named(t).ok_or_else(|| {
            // Past the lists a value read back may nest, or a dimension past
            // its range at any depth of them, named with the limit as the
            // parser and `Schema::new` name it, rather than as a type there
            // is not.
            const _: () = assert!(crate::codec::MAX_DEPTH == 64 && MAX_DIM == 1_000_000_000);
            if t.bytes().take_while(|&b| b == b'[').count() > crate::codec::MAX_DEPTH {
                bad(&at, "has a list type nesting more than 64 levels deep")
            } else if past_dimension(t) {
                bad(&at, "has a vector's dimension that is not 1 to 1000000000")
            } else {
                bad(&at, "has a type there is not")
            }
        })?,
        _ => return Err(bad(&at, "has no `type`")),
    };
    let mut f = Field::new(fname.clone(), ty);
    if flag(o, "required", &at)? {
        f = f.required();
    }
    match member(o, "collate") {
        None | Some(Value::Null) => {}
        Some(Value::Text(c)) if c == "tr" || c == "und" => {
            f = f.collated(Collation::named(c).unwrap_or(Collation::Root))
        }
        Some(_) => return Err(bad(&at, "has a collation there is not: tr or und")),
    }
    if flag(o, "nocase", &at)? {
        f = f.nocase();
    }
    if let Some(ix) = member(o, "index").filter(|v| !matches!(v, Value::Null)) {
        f = f.indexed(index(ix, &at)?);
    }
    // The `@text` beside its own, held to the rule a statement is.
    if let Some(ix) = member(o, "also").filter(|v| !matches!(v, Value::Null)) {
        f.add_index(index(ix, &at)?)?;
    }
    let mut paths = Vec::new();
    for p in list(member(o, "paths"), "paths")? {
        let po = object(p, "a path")?;
        only(po, &["path", "index"], "a path")?;
        let whole = match member(po, "path") {
            Some(Value::Text(k)) if !k.is_empty() => cat(&[&fname, ".", k]),
            _ => return Err(bad(&at, "has a path that names no key")),
        };
        let kind = index(member(po, "index").unwrap_or(&Value::Null), &at)?;
        paths.push(Field::new(whole, DataType::Json).indexed(kind));
    }
    Ok((f, paths))
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn index(v: &Value, at: &str) -> Result<IndexKind> {
    let o = object(v, "an index")?;
    let keys: &[&str] = match member(o, "kind") {
        Some(Value::Text(k)) => match k.as_str() {
            "hash" | "unique" | "sorted" | "inverted" | "geo" => &["kind"],
            "ttl" => &["kind", "ms"],
            "text" => &[
                "kind",
                "k1",
                "b",
                "prefix",
                "prefix_min",
                "chars",
                "accents",
            ],
            "hnsw" => &[
                "kind",
                "metric",
                "m",
                "ef_construction",
                "ef_search",
                "quant",
            ],
            _ => &[],
        },
        _ => &[],
    };
    let Some(Value::Text(kind)) = member(o, "kind").filter(|_| !keys.is_empty()) else {
        return Err(bad(
            at,
            "has an index of no kind there is: hash, unique, sorted, ttl, text, hnsw, inverted or geo",
        ));
    };
    only(o, keys, at)?;
    Ok(match kind.as_str() {
        "hash" => IndexKind::HASH,
        "unique" => IndexKind::UNIQUE,
        "sorted" => IndexKind::SORTED,
        "inverted" => IndexKind::Inverted,
        "geo" => IndexKind::Geo,
        "ttl" => match whole(o, "ms", at)? {
            Some(ms) if ms > 0 => IndexKind::Sorted {
                ttl: Some(ms as u64),
            },
            _ => {
                return Err(bad(
                    at,
                    "has a ttl that is not `ms`, milliseconds past zero",
                ))
            }
        },
        "text" => {
            let mut spec = TextIndexSpec::default();
            // As the parser bounds them: `b` a share, 0 to 1, and each kept
            // to hundredths, a finer one refused and never rounded.
            for (key, pct, most) in [("k1", &mut spec.k1_pct, 100.0), ("b", &mut spec.b_pct, 1.0)] {
                if let Some(v) = member(o, key) {
                    let x = v.as_f64().filter(|x| (0.0..=most).contains(x));
                    *pct = (x.unwrap_or(0.0) * 100.0).round() as u16;
                    if x != Some(*pct as f64 / 100.0) {
                        return Err(bad(
                            at,
                            "has a k1 that is not 0 to 100, or a b that is not 0 to 1, in hundredths",
                        ));
                    }
                }
            }
            for (key, n) in [
                ("prefix", &mut spec.prefix_max),
                ("prefix_min", &mut spec.prefix_min),
            ] {
                match whole(o, key, at)? {
                    None => {}
                    Some(x) if x <= 64 => *n = x as u8,
                    Some(_) => return Err(bad(at, "has a prefix that is not 0 to 64")),
                }
            }
            // As the parser refuses them: a setting shown and not there.
            // `prefix: 0` is off, and says so.
            if spec.prefix_max < spec.prefix_min
                && (spec.prefix_max != 0
                    || member(o, "prefix").is_none() && member(o, "prefix_min").is_some())
            {
                return Err(bad(
                    at,
                    "has a prefix that indexes none: it is at least `prefix_min`, 3 unless given",
                ));
            }
            // Without prefixes the shortest one means nothing, and the
            // index as written leaves it out: kept, the declaration would
            // never equal the index it made.
            if spec.prefix_max == 0 {
                spec.prefix_min = TextIndexSpec::default().prefix_min;
            }
            spec.chars = flag(o, "chars", at)?;
            spec.accents = flag(o, "accents", at)?;
            IndexKind::Text(spec)
        }
        _ => {
            let mut spec = VectorIndexSpec::default();
            match member(o, "metric") {
                None => {}
                Some(Value::Text(m)) if Metric::parse(m).is_some_and(|p| p.name() == m) => {
                    spec.metric = Metric::parse(m).unwrap_or(Metric::Cosine)
                }
                Some(_) => return Err(bad(at, "has a metric there is not: cosine, l2 or dot")),
            }
            // As the parser bounds them, refused past them, so the
            // declaration equals the index and the `@hnsw(..)` its plan
            // writes reads back as it: clamped, `m: 1` declared an index of
            // 2, and on a 32-bit build `as usize` kept the low bits.
            for (key, slot, lo, hi) in [
                ("m", &mut spec.m, 2, MAX_M as u64),
                // pgvector's floor, as the parser's and SQL's `with (..)`.
                (
                    "ef_construction",
                    &mut spec.ef_construction,
                    4,
                    u32::MAX as u64,
                ),
                ("ef_search", &mut spec.ef_search, 1, u32::MAX as u64),
            ] {
                match whole(o, key, at)? {
                    None => {}
                    Some(n) if (lo..=hi).contains(&(n as u64)) => *slot = n as usize,
                    Some(_) => {
                        let range = format!("` that is not {lo} to {hi}");
                        return Err(bad(at, &cat(&["has an `", key, &range])));
                    }
                }
            }
            match member(o, "quant") {
                None => {}
                Some(Value::Text(q)) if Quant::parse(q).is_some() => {
                    spec.quant = Quant::parse(q).unwrap_or(Quant::None)
                }
                Some(_) => return Err(bad(at, "has a quant there is not: none, int8 or bit")),
            }
            IndexKind::Vector(spec.resolved())
        }
    })
}

/// A type as the description spells it: as `DataType::name` writes it. Its
/// lists' brackets are peeled a pair at a time, as many as a value read back
/// may nest (`codec::MAX_DEPTH`): recursed into, a description's type of a
/// million brackets, 2 MB of a request's 64 MiB, took a connection's 8 MiB
/// stack down, and the server with it.
pub fn type_named(s: &str) -> Option<DataType> {
    let mut s = s;
    let mut lists = 0;
    while let Some(inner) = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        if lists == crate::codec::MAX_DEPTH {
            return None;
        }
        lists += 1;
        s = inner;
    }
    let mut ty = scalar_named(s)?;
    for _ in 0..lists {
        ty = DataType::List(Box::new(ty));
    }
    Some(ty)
}

/// Whether `t` spells a vector's or a sparse vector's type as [`type_named`]
/// reads one, inside its lists, but for a dimension whose digits name no
/// number from 1 to `MAX_DIM`: the one reason `type_named` refused it,
/// which the refusal names with the range.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn past_dimension(t: &str) -> bool {
    let mut s = t;
    while let Some(inner) = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        s = inner;
    }
    let digits = match s.strip_prefix("vector<") {
        Some(r) => r.strip_suffix(", f16>").or_else(|| r.strip_suffix('>')),
        None => s.strip_prefix("sparse<").and_then(|r| r.strip_suffix('>')),
    };
    // Leading zeros aside, as `dimension` reads them: `00000000003` is 3,
    // refused for its eleven digits, a spelling no type has.
    let within = |d: &str| {
        dimension(d.trim_start_matches('0').as_bytes())
            .is_some_and(|n| (1..=MAX_DIM as u32).contains(&n))
    };
    digits.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) && !within(d))
}

/// [`type_named`] past its lists' brackets.
fn scalar_named(s: &str) -> Option<DataType> {
    let b = s.as_bytes();
    // Up to ten digits read whole (`dimension`), and held to `MAX_DIM`.
    let dim = |head: &[u8], tail: &[u8]| -> Option<usize> {
        let rest = b.strip_prefix(head)?.strip_suffix(tail)?;
        if rest.is_empty() || rest.len() > 10 || !rest.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let n = dimension(rest)?;
        (1..=MAX_DIM as u32).contains(&n).then_some(n as usize)
    };
    if let Some(n) = dim(b"vector<", b", f16>") {
        return Some(DataType::Vector(n, VecPrec::F16));
    }
    if let Some(n) = dim(b"vector<", b">") {
        return Some(DataType::Vector(n, VecPrec::F32));
    }
    if let Some(n) = dim(b"sparse<", b">") {
        return Some(DataType::Sparse(n));
    }
    Some(match s {
        "bool" => DataType::Bool,
        "int" => DataType::Int,
        "float" => DataType::Float,
        "text" => DataType::Text,
        "bytes" => DataType::Bytes,
        "timestamp" => DataType::Timestamp,
        "json" => DataType::Json,
        "geo" => DataType::Geo,
        _ => return None,
    })
}

/// A dimension's digits as a `u32`, none past it: checked at each digit,
/// on every target alike, where a fold in a `usize` wrapped a 32-bit
/// build's `vector<4294967297>` and `sparse<4294967297>` -- the native
/// library's on a 32-bit device -- to a dimension of one. `MAX_DIM` is
/// within `u32`.
fn dimension(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0u32, |n, &d| {
        n.checked_mul(10)?.checked_add(u32::from(d - b'0'))
    })
}

/// Text joined: one loop, where each `format!` is code of its own.
pub fn cat(parts: &[&str]) -> String {
    let mut s = String::new();
    for p in parts {
        s.push_str(p);
    }
    s
}

pub fn bad(at: &str, why: &str) -> Error {
    Error::Query(cat(&["schema description: ", at, " ", why]))
}

fn object<'a>(v: &'a Value, what: &str) -> Result<&'a [(String, Value)]> {
    match v {
        Value::Object(o) => Ok(o),
        _ => Err(bad(what, "is not an object")),
    }
}

fn member<'a>(o: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    o.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// A key no reader takes is refused: a misspelt option would otherwise be
/// an index built without it.
fn only(o: &[(String, Value)], keys: &[&str], what: &str) -> Result<()> {
    match o.iter().find(|(k, _)| !keys.contains(&k.as_str())) {
        Some((k, _)) => Err(bad(what, &cat(&["takes no `", k, "`"]))),
        None => Ok(()),
    }
}

fn list<'a>(v: Option<&'a Value>, what: &str) -> Result<&'a [Value]> {
    match v {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::List(l)) => Ok(l),
        Some(_) => Err(bad(what, "is not a list")),
    }
}

/// A collection's or a field's name: an identifier, as FennecQL reads one,
/// since it goes into the statements unquoted.
fn name(o: &[(String, Value)], key: &str, what: &str) -> Result<String> {
    match member(o, key) {
        Some(Value::Text(n)) if is_name(n) => Ok(n.clone()),
        _ => Err(bad(what, &cat(&["has no `", key, "` that is a name"]))),
    }
}

fn is_name(n: &str) -> bool {
    let mut chars = n.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn flag(o: &[(String, Value)], key: &str, at: &str) -> Result<bool> {
    match member(o, key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err(bad(
            at,
            &cat(&["has a `", key, "` that is not true or false"]),
        )),
    }
}

fn whole(o: &[(String, Value)], key: &str, at: &str) -> Result<Option<i64>> {
    match member(o, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(n)) if *n >= 0 => Ok(Some(*n)),
        Some(_) => Err(bad(
            at,
            &cat(&["has a `", key, "` that is not a whole number"]),
        )),
    }
}

// ------------------------------------------------------------------ writing

/// A database's schemas as a description, every option spelled out. The
/// collections whose names start with `_` are the database's own --
/// `_migrations`, a server's `_idempotency` and `_consumers` -- and are left
/// out.
///
/// Over schemas or borrowed ones: a server describes the clones it took
/// under its lock, the browser module the database's own -- cloned there,
/// they were 3 KB of the module.
pub fn describe<S: Borrow<Schema>>(schemas: &[S]) -> String {
    describe_with(schemas, |_, _| {})
}

/// [`describe`], `beside` writing what follows a collection's own members
/// into its object: a server's `"bindings"`, the statements bound to its
/// writes (`GET /_schema`, to the server's token). Generic, so the browser
/// module's [`describe`] is the code it was.
pub fn describe_with<S: Borrow<Schema>>(
    schemas: &[S],
    mut beside: impl FnMut(&str, &mut String),
) -> String {
    let mut out = format!("{{\"format\":{FORMAT},\"collections\":[");
    for (i, s) in schemas
        .iter()
        .map(Borrow::borrow)
        .filter(|s| !own(&s.name))
        .enumerate()
    {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        json::escape_into(&mut out, &s.name);
        out.push_str(",\"fields\":[");
        for (j, f) in s.fields.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":");
            json::escape_into(&mut out, &f.name);
            out.push_str(",\"type\":");
            json::escape_into(&mut out, &f.ty.name());
            if f.required {
                out.push_str(",\"required\":true");
            }
            if let Some(c) = f.collate {
                out.push_str(",\"collate\":");
                json::escape_into(&mut out, c.name());
            }
            if f.nocase {
                out.push_str(",\"nocase\":true");
            }
            if f.index != IndexKind::None {
                out.push_str(",\"index\":");
                index_json(&mut out, &f.index);
            }
            if let Some(spec) = f.beside {
                out.push_str(",\"also\":");
                index_json(&mut out, &IndexKind::Text(spec));
            }
            let mut paths = paths_of(s, &f.name).peekable();
            if paths.peek().is_some() {
                out.push_str(",\"paths\":[");
                for (k, (keys, p)) in paths.enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"path\":");
                    json::escape_into(&mut out, keys);
                    out.push_str(",\"index\":");
                    index_json(&mut out, &p.index);
                    out.push('}');
                }
                out.push(']');
            }
            out.push('}');
        }
        out.push(']');
        if !s.composites.is_empty() {
            out.push_str(",\"indexes\":[");
            for (j, c) in s.composites.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(match c.unique {
                    true => "{\"kind\":\"unique\",\"keys\":[",
                    false => "{\"kind\":\"sorted\",\"keys\":[",
                });
                for (k, (field, desc)) in c.keys.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"field\":");
                    json::escape_into(&mut out, field);
                    if *desc {
                        out.push_str(",\"desc\":true");
                    }
                    out.push('}');
                }
                out.push_str("]}");
            }
            out.push(']');
        }
        beside(&s.name, &mut out);
        out.push('}');
    }
    out.push_str("]}");
    out
}

fn index_json(out: &mut String, k: &IndexKind) {
    match k {
        IndexKind::None => out.push_str("null"),
        IndexKind::Hash { unique: false } => out.push_str("{\"kind\":\"hash\"}"),
        IndexKind::Hash { unique: true } => out.push_str("{\"kind\":\"unique\"}"),
        IndexKind::Sorted { ttl: None } => out.push_str("{\"kind\":\"sorted\"}"),
        IndexKind::Sorted { ttl: Some(ms) } => {
            out.push_str(&format!("{{\"kind\":\"ttl\",\"ms\":{ms}}}"))
        }
        IndexKind::Inverted => out.push_str("{\"kind\":\"inverted\"}"),
        IndexKind::Geo => out.push_str("{\"kind\":\"geo\"}"),
        IndexKind::Vector(s) => {
            out.push_str(&format!(
                "{{\"kind\":\"hnsw\",\"metric\":\"{}\",\"m\":{},\"ef_construction\":{},\"ef_search\":{}",
                s.metric.name(),
                s.m,
                s.ef_construction,
                s.ef_search
            ));
            if s.quant != Quant::None {
                out.push_str(&format!(",\"quant\":\"{}\"", s.quant.name()));
            }
            out.push('}');
        }
        IndexKind::Text(s) => {
            out.push_str("{\"kind\":\"text\",\"k1\":");
            crate::num::f32_into(out, s.k1());
            out.push_str(",\"b\":");
            crate::num::f32_into(out, s.b());
            if s.prefix_max != 0 {
                out.push_str(&format!(",\"prefix\":{}", s.prefix_max));
                if s.prefix_min != TextIndexSpec::default().prefix_min {
                    out.push_str(&format!(",\"prefix_min\":{}", s.prefix_min));
                }
            }
            if s.chars {
                out.push_str(",\"chars\":true");
            }
            if s.accents {
                out.push_str(",\"accents\":true");
            }
            out.push('}');
        }
    }
}

/// The indexes on paths into `field`, each with its keys past the field.
fn paths_of<'a>(s: &'a Schema, field: &'a str) -> impl Iterator<Item = (&'a str, &'a Field)> {
    s.paths
        .iter()
        .filter_map(move |p| match split_path(&p.name) {
            Some((f, keys)) if f == field => Some((keys, p)),
            _ => None,
        })
}

/// A database's schemas as FennecQL -- a `schema.fennecql` file: each
/// collection's `create collection` and the `create index` of each path,
/// every option written. Read back by `fennec_ql::schema_text`, it is the
/// same schemas, and so the same description.
pub fn fennecql<S: Borrow<Schema>>(schemas: &[S]) -> String {
    let mut out = String::new();
    for s in schemas.iter().map(Borrow::borrow).filter(|s| !own(&s.name)) {
        for statement in create(s) {
            out.push_str(&statement);
            out.push('\n');
        }
    }
    out
}

/// Whether a collection is the database's own, by its name: every one
/// starting with `_` ([`OWN`] names those made today). Its own code makes
/// and writes them; a server holds them out of every rule, listing and
/// client statement (`docs/design/access.md#the-servers-own-collections`).
pub fn own(name: &str) -> bool {
    name.starts_with('_')
}

/// An index as FennecQL declares it, every option written: `@hnsw(cosine,
/// m=16, ef_construction=200, ef_search=100)`.
pub fn index_text(k: &IndexKind) -> Option<String> {
    Some(match k {
        IndexKind::None => return None,
        IndexKind::Hash { unique: false } => "@hash".into(),
        IndexKind::Hash { unique: true } => "@unique".into(),
        IndexKind::Sorted { ttl: None } => "@sorted".into(),
        IndexKind::Sorted { ttl: Some(ms) } => format!("@ttl({})", ttl_text(*ms)),
        IndexKind::Inverted => "@inverted".into(),
        IndexKind::Geo => "@geo".into(),
        IndexKind::Vector(s) => format!(
            "@hnsw({}, m={}, ef_construction={}, ef_search={}{})",
            s.metric.name(),
            s.m,
            s.ef_construction,
            s.ef_search,
            s.quant_arg()
        ),
        IndexKind::Text(s) => format!("@text({})", s.args()),
    })
}

/// A field as `create collection` and `add field` declare it; `required`
/// says whether its `required` is written.
pub fn field_text(f: &Field, required: bool) -> String {
    let mut s = cat(&[&f.name, " ", &f.ty.name()]);
    if required && f.required {
        s.push_str(" required");
    }
    if let Some(c) = f.collate {
        s.push_str(" collate ");
        s.push_str(c.name());
    }
    if f.nocase {
        s.push_str(" nocase");
    }
    if let Some(ix) = index_text(&f.index) {
        s.push(' ');
        s.push_str(&ix);
    }
    if let Some(spec) = f.beside {
        s.push_str(" @text(");
        s.push_str(&spec.args());
        s.push(')');
    }
    s
}

/// The statements that make a collection as declared: the collection, then
/// an index on each path.
pub fn create(s: &Schema) -> Vec<String> {
    let mut out = Vec::new();
    create_into(s, &mut out);
    out
}

/// [`create`] onto `out`. Loops that push, here and through the plan, rather
/// than iterators collected: each `collect` and `extend` is a generic of its
/// own in the browser module (`make size-report`).
fn create_into(s: &Schema, out: &mut Vec<String>) {
    let mut c = cat(&["create collection ", &s.name, " ("]);
    for (i, f) in s.fields.iter().enumerate() {
        if i > 0 {
            c.push_str(", ");
        }
        c.push_str(&field_text(f, true));
    }
    // The indexes over several fields, each a line of the collection's own
    // after its fields.
    for comp in &s.composites {
        c.push_str(", ");
        c.push_str(&composite_text(comp));
    }
    c.push(')');
    out.push(c);
    paths_into(s, None, out);
}

/// The `create index` of each path into `field`, or into every field.
fn paths_into(s: &Schema, field: Option<&str>, out: &mut Vec<String>) {
    for p in &s.paths {
        if field.is_none_or(|f| under(p, f)) {
            out.push(path_index(&s.name, p));
        }
    }
}

/// An index over several fields as a `create collection` line declares it:
/// `@sorted(owner, at desc)`.
pub fn composite_text(c: &Composite) -> String {
    let kind = if c.unique { "@unique(" } else { "@sorted(" };
    cat(&[kind, &c.keys_text(), ")"])
}

/// The `create index` that makes an index over several fields of `collection`.
pub fn composite_index(collection: &str, c: &Composite) -> String {
    let kind = if c.unique { "@unique" } else { "@sorted" };
    cat(&[
        "create index on ",
        collection,
        " (",
        &c.keys_text(),
        ") ",
        kind,
    ])
}

fn path_index(collection: &str, p: &Field) -> String {
    let ix = index_text(&p.index).unwrap_or_default();
    cat(&["create index on ", collection, " (", &p.name, ") ", &ix])
}

// --------------------------------------------------------------------- plan

/// What `db` needs to hold what `declared` declares, read as `mode` says.
/// `db` is every collection the database holds: one the code does not
/// declare is left alone.
#[inline(always)]
pub fn plan(db: &[&Schema], declared: &[Schema], mode: Mode) -> Plan {
    // Two copies, so that a caller that only applies -- the browser module
    // -- carries none of what only following says.
    match mode {
        Mode::Apply => planned::<false>(db, declared),
        Mode::Follow => planned::<true>(db, declared),
    }
}

/// Adds to `p`, [`plan`]'s of `d`'s collections, the named statements `d`
/// declares against the statements `held`, in a build with named
/// statements, and nothing in one without: each compared by
/// its canonical tree, never its text, after the collections, so a
/// statement is planned against them as the plan leaves them. One the
/// database lacks is its `create`; one whose tree differs its `create or
/// replace` where it keeps the statement's contract, and a refusal naming
/// the `drop` it needs where not (`statement_contract_changed`); one the
/// database holds and the code does not declare is left as it is, as a
/// collection is. [`Mode::Follow`] holds each to be there
/// (`statement_missing`) and the same (`statement_changed`).
/// Apart from [`plan`] rather than around it, so the browser module's
/// apply, which names [`Mode::Apply`] where it calls `plan`, keeps its one
/// copy of the plan.
#[cfg_attr(not(feature = "statements"), allow(unused_variables))]
#[inline]
pub fn plan_statements(p: &mut Plan, held: &crate::engine::Statements, d: &Declared, mode: Mode) {
    #[cfg(feature = "statements")]
    for def in &d.statements {
        statement_plan(p, held, def, mode);
    }
}

#[cfg(feature = "statements")]
fn statement_plan(
    p: &mut Plan,
    held: &crate::engine::Statements,
    d: &crate::named::Definition,
    mode: Mode,
) {
    let name = &d.name;
    let at = cat(&["statement `", name, "`"]);
    match (held.get(name), mode) {
        (Some(s), _) if d.digest().ok() == Some(s.digest) => {}
        (None, Mode::Apply) => p.statements.push(d.text.clone()),
        (None, Mode::Follow) => p.refuse(
            "statement_missing",
            name,
            None,
            cat(&[&at, " is in the code and not in the database"]),
            "its owner defines it, or the code leaves it out".into(),
        ),
        (Some(_), Mode::Follow) => p.refuse(
            "statement_changed",
            name,
            None,
            cat(&[&at, " in the database is not the one the code declares"]),
            "its owner replaces it, or the code declares the one there".into(),
        ),
        (Some(s), Mode::Apply) => match s.tree.as_deref().and_then(|t| d.breaks_contract(t)) {
            Some(why) => p.refuse(
                "statement_contract_changed",
                name,
                None,
                why,
                cat(&[
                    "a migration drops it (`drop statement ",
                    name,
                    "`), and the plan defines it again",
                ]),
            ),
            None => p.statements.push(replacing(&d.text)),
        },
    }
}

/// A definition's text as its `create or replace`.
#[cfg(feature = "statements")]
fn replacing(text: &str) -> String {
    let rest = text.get(6..).unwrap_or_default();
    match text
        .get(..6)
        .is_some_and(|c| c.eq_ignore_ascii_case("create"))
        && !rest
            .trim_start()
            .get(..2)
            .is_some_and(|w| w.eq_ignore_ascii_case("or"))
    {
        true => cat(&["create or replace", rest]),
        false => text.to_string(),
    }
}

fn planned<const FOLLOW: bool>(db: &[&Schema], declared: &[Schema]) -> Plan {
    let mut p = Plan::default();
    for d in declared {
        match db.iter().find(|s| s.name == d.name) {
            None if !FOLLOW => create_into(d, &mut p.statements),
            None => p.refuse(
                "collection_missing",
                &d.name,
                None,
                cat(&["`", &d.name, "` is in the code and not in the database"]),
                cat(&[
                    "its owner makes it (",
                    &create(d).join("; "),
                    "), or the code leaves it out",
                ]),
            ),
            Some(s) => collection_plan::<FOLLOW>(&mut p, s, d),
        }
    }
    // A collection the code does not declare is left as it is: nothing of
    // it is lost, and FennecQL renames no collection, so it cannot be one the
    // code renamed. Code that means it gone drops it in a migration.
    p
}

fn collection_plan<const FOLLOW: bool>(p: &mut Plan, s: &Schema, d: &Schema) {
    let c = &d.name;
    let alter = cat(&["alter collection ", c, " "]);
    for f in &d.fields {
        let at = cat(&["`", c, ".", &f.name, "`"]);
        let Some(g) = s.field(&f.name) else {
            let add = cat(&[&alter, "add field ", &field_text(f, false)]);
            if FOLLOW {
                p.refuse(
                    "field_missing",
                    c,
                    Some(&f.name),
                    only_in(&at, "the code", "the database"),
                    cat(&[
                        "its owner adds it (`",
                        &add,
                        "`), or the code leaves it out",
                    ]),
                );
            } else if f.required {
                p.refuse(
                    "required_added",
                    c,
                    Some(&f.name),
                    cat(&[
                        &at,
                        " is required and new: the documents in `",
                        c,
                        "` hold no value for it",
                    ]),
                    "declare it not required: a field added to a collection that exists cannot be"
                        .into(),
                );
            } else {
                p.statements.push(add);
                paths_into(d, Some(&f.name), &mut p.statements);
            }
            continue;
        };
        if g.ty != f.ty {
            p.refuse(
                "type_changed",
                c,
                Some(&f.name),
                differs(&at, " is ", &g.ty.name(), &f.ty.name()),
                match FOLLOW {
                    true => AS_IT_IS.into(),
                    false => cat(&[
                        "a type does not change in place: a migration adds a field of the new type, sets it from `",
                        &f.name,
                        "` and drops `",
                        &f.name,
                        "`",
                    ]),
                },
            );
            continue;
        }
        if g.required != f.required {
            // Loosened, no value is lost, and a rebuild -- whose field is
            // never required -- makes it so; tightened, the documents there
            // may hold none, and no statement makes a field required.
            let (had, want, fix) = match g.required {
                true => (
                    "required",
                    "not required",
                    fix_rebuild::<FOLLOW>(c, &f.name),
                ),
                false => (
                    "not required",
                    "required",
                    cat(&[
                        AS_IT_IS,
                        ": a field becomes required only as its collection is made",
                    ]),
                ),
            };
            p.refuse(
                "required_changed",
                c,
                Some(&f.name),
                differs(&at, " is ", had, want),
                fix,
            );
        }
        if g.collate != f.collate {
            let name = |c: Option<Collation>| c.map_or("none", |c| c.name());
            p.refuse(
                "collate_changed",
                c,
                Some(&f.name),
                differs(&at, "'s collation is ", name(g.collate), name(f.collate)),
                fix_rebuild::<FOLLOW>(c, &f.name),
            );
        }
        // Equality and every index's keys change with it: two rows that
        // were apart may be one value, which a `@unique` one would refuse.
        if g.nocase != f.nocase {
            let name = |n: bool| if n { "nocase" } else { "case-sensitive" };
            p.refuse(
                "nocase_changed",
                c,
                Some(&f.name),
                differs(&at, " is ", name(g.nocase), name(f.nocase)),
                fix_rebuild::<FOLLOW>(c, &f.name),
            );
        }
        // Its own index and its text one, each as an index of its own:
        // one added beside the other is its `create index`. Two calls: a
        // loop over the pairs was 224 bytes more of the browser module.
        index_plan::<FOLLOW>(p, c, &f.name, g.own_index(), f.own_index());
        let text = |x: &Field| x.text_index().map_or(IndexKind::None, IndexKind::Text);
        index_plan::<FOLLOW>(p, c, &f.name, &text(g), &text(f));
        // The paths into a json field, each as a field of its own.
        for q in d.paths.iter().filter(|q| under(q, &f.name)) {
            let had = s.path(&q.name).map_or(&IndexKind::None, |h| &h.index);
            index_plan::<FOLLOW>(p, c, &q.name, had, &q.index);
        }
        if !FOLLOW {
            for h in s
                .paths
                .iter()
                .filter(|h| under(h, &f.name) && d.path(&h.name).is_none())
            {
                index_plan::<FOLLOW>(p, c, &h.name, &h.index, &IndexKind::None);
            }
        }
    }
    composites_plan::<FOLLOW>(p, s, d);
    if FOLLOW {
        return;
    }
    for g in s.fields.iter().filter(|g| d.field(&g.name).is_none()) {
        // A field the database lacks and one the code lacks, of one type,
        // may be one field renamed: said beside the second, never guessed.
        let mut twins = d
            .fields
            .iter()
            .filter(|f| f.ty == g.ty && s.field(&f.name).is_none());
        let drop = cat(&["`", &alter, "drop field ", &g.name, "`"]);
        let fix = match (twins.next(), twins.next()) {
            (Some(f), None) => cat(&[
                "if it was renamed to `",
                &f.name,
                "`, the migration `",
                &alter,
                "rename field ",
                &g.name,
                " to ",
                &f.name,
                "`; if it goes, ",
                &drop,
            ]),
            _ => cat(&[
                "the migration ",
                &drop,
                ", or `",
                &alter,
                "rename field ",
                &g.name,
                " to <its new name>` if it was renamed",
            ]),
        };
        p.refuse(
            "field_not_declared",
            c,
            Some(&g.name),
            only_in(
                &cat(&["`", c, ".", &g.name, "`"]),
                "the database",
                "the code",
            ),
            fix,
        );
    }
}

/// The indexes over several fields the code declares against the
/// database's, each found by its fields: one missing is made (or, following,
/// refused for its owner to make); one whose directions or uniqueness
/// differ, and -- applying -- one the code does not declare, is refused with
/// the migration that drops it, after which the plan makes the declared one.
fn composites_plan<const FOLLOW: bool>(p: &mut Plan, s: &Schema, d: &Schema) {
    let c = &d.name;
    let same = |a: &Composite, b: &Composite| {
        a.keys.len() == b.keys.len() && a.keys.iter().zip(&b.keys).all(|(x, y)| x.0 == y.0)
    };
    let fields = |k: &Composite| {
        let mut s = String::from("(");
        for (i, (f, _)) in k.keys.iter().enumerate() {
            s.push_str(if i > 0 { ", " } else { "" });
            s.push_str(f);
        }
        s.push(')');
        s
    };
    let drop = |k: &Composite| cat(&["the migration `drop index on ", c, " ", &fields(k), "`"]);
    for want in &d.composites {
        let at = cat(&["`", c, " ", &fields(want), "`"]);
        let create = composite_index(c, want);
        match s.composites.iter().find(|h| same(h, want)) {
            None if !FOLLOW => p.statements.push(create),
            None => p.refuse(
                "index_missing",
                c,
                Some(&fields(want)),
                differs(&at, " has ", "no index", &composite_text(want)),
                cat(&[
                    "its owner builds it (`",
                    &create,
                    "`), or the code leaves it out",
                ]),
            ),
            Some(had) if had == want => {}
            Some(had) => p.refuse(
                "index_changed",
                c,
                Some(&fields(want)),
                differs(&at, " has ", &composite_text(had), &composite_text(want)),
                match FOLLOW {
                    true => AS_IT_IS.into(),
                    false => cat(&[&drop(had), ", after which the plan makes the one declared"]),
                },
            ),
        }
    }
    if FOLLOW {
        return;
    }
    for had in s
        .composites
        .iter()
        .filter(|h| !d.composites.iter().any(|w| same(h, w)))
    {
        let at = cat(&["`", c, " ", &fields(had), "`"]);
        p.refuse(
            "index_removed",
            c,
            Some(&fields(had)),
            differs(&at, " has ", &composite_text(had), "no index"),
            drop(had),
        );
    }
}

/// "`t.f` is int in the database and float in the code": every difference
/// said one way, one text in the module.
fn differs(at: &str, verb: &str, had: &str, want: &str) -> String {
    cat(&[at, verb, had, " in the database and ", want, " in the code"])
}

/// "`t.f` is in the code and not in the database".
fn only_in(at: &str, here: &str, there: &str) -> String {
    cat(&[at, " is in ", here, " and not in ", there])
}

const AS_IT_IS: &str = "declare it as the database has it";

/// Whether a path's index reads into `field`.
fn under(p: &Field, field: &str) -> bool {
    split_path(&p.name).is_some_and(|(f, _)| f == field)
}

fn index_plan<const FOLLOW: bool>(
    p: &mut Plan,
    c: &str,
    f: &str,
    had: &IndexKind,
    want: &IndexKind,
) {
    if had == want {
        return;
    }
    let at = cat(&["`", c, ".", f, "`"]);
    let show = |k: &IndexKind| index_text(k).unwrap_or_else(|| "no index".into());
    let create = cat(&["create index on ", c, " (", f, ") ", &show(want)]);
    match (had, want) {
        (IndexKind::None, _) if !FOLLOW => p.statements.push(create),
        // The database's owner may index what the code does not ask for.
        (_, IndexKind::None) if FOLLOW => {}
        (IndexKind::None, _) => p.refuse(
            "index_missing",
            c,
            Some(f),
            differs(&at, " has ", "no index", &show(want)),
            cat(&[
                "its owner builds it (`",
                &create,
                "`), or the code leaves it out",
            ]),
        ),
        (_, IndexKind::None) => p.refuse(
            "index_removed",
            c,
            Some(f),
            differs(&at, " has ", &show(had), "no index"),
            fix_rebuild::<FOLLOW>(c, root(f)),
        ),
        _ => {
            // An expiry and an ordered index are one index, which `alter
            // field` changes in place.
            let fix = match (had, want) {
                (IndexKind::Sorted { .. }, IndexKind::Sorted { .. }) if !FOLLOW => cat(&[
                    "the migration `alter collection ",
                    c,
                    " alter field ",
                    f,
                    " ",
                    &show(want),
                    "`",
                ]),
                _ => fix_rebuild::<FOLLOW>(c, root(f)),
            };
            p.refuse(
                "index_changed",
                c,
                Some(f),
                differs(&at, " has ", &show(had), &show(want)),
                fix,
            )
        }
    }
}

/// The field a path reads into, or the field itself.
fn root(f: &str) -> &str {
    split_path(f).map_or(f, |(h, _)| h)
}

fn fix_rebuild<const FOLLOW: bool>(c: &str, f: &str) -> String {
    match FOLLOW {
        true => AS_IT_IS.into(),
        false => cat(&[
            "the migration {\"rebuild\": {\"collection\": \"",
            c,
            "\", \"field\": \"",
            f,
            "\"}} (rebuild in the SDKs): `",
            f,
            "` made again as declared, its values copied",
        ]),
    }
}

impl Plan {
    fn refuse(
        &mut self,
        kind: &'static str,
        collection: &str,
        field: Option<&str>,
        message: String,
        fix: String,
    ) {
        self.refusals.push(Refusal {
            kind,
            collection: collection.into(),
            field: field.map(Into::into),
            message,
            fix,
        });
    }

    /// `"statements":[...],"refusals":[{"kind","collection","field","message","fix"}]`
    /// -- without braces, for a caller to put more beside.
    pub fn json_into(&self, out: &mut String) {
        out.push_str("\"statements\":[");
        for (i, s) in self.statements.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            json::escape_into(out, s);
        }
        out.push_str("],\"refusals\":[");
        for (i, r) in self.refusals.iter().enumerate() {
            out.push_str(if i > 0 { ",{\"kind\":" } else { "{\"kind\":" });
            json::escape_into(out, r.kind);
            out.push_str(",\"collection\":");
            json::escape_into(out, &r.collection);
            out.push_str(",\"field\":");
            match &r.field {
                Some(f) => json::escape_into(out, f),
                None => out.push_str("null"),
            }
            out.push_str(",\"message\":");
            json::escape_into(out, &r.message);
            out.push_str(",\"fix\":");
            json::escape_into(out, &r.fix);
            out.push('}');
        }
        out.push(']');
    }
}

// --------------------------------------------------------------- migrations

/// Each migration as the FennecQL it runs, a rebuild written out against the
/// declaration: what is run, and what is recorded.
pub fn migration_texts(d: &Declared) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for m in &d.migrations {
        out.push(match m {
            Migration::Text(t) => t.clone(),
            Migration::Rebuild { collection, field } => d
                .collections
                .iter()
                .find(|s| s.name == *collection)
                .and_then(|s| rebuild(s, field))
                .ok_or_else(|| {
                    bad(
                        &cat(&[collection, ".", field]),
                        "is rebuilt and not declared",
                    )
                })?,
        });
    }
    Ok(out)
}

/// A field made again as `s` declares it: a field of that declaration under
/// another name, the values copied into it, the old one dropped and the new
/// one named as the old -- each a statement that rewrites no document but
/// the copy. Not required: a field added cannot be.
pub fn rebuild(s: &Schema, field: &str) -> Option<String> {
    let f = s.field(field)?;
    let alter = cat(&["alter collection ", &s.name, " "]);
    let tmp = Field {
        name: cat(&[field, "__rebuilt"]),
        ..f.clone()
    };
    let mut out = cat(&[
        &alter,
        "add field ",
        &field_text(&tmp, false),
        "; set ",
        &s.name,
        " {",
        &tmp.name,
        ": ",
        field,
        "}; ",
        &alter,
        "drop field ",
        field,
        "; ",
        &alter,
        "rename field ",
        &tmp.name,
        " to ",
        field,
    ]);
    let mut paths = Vec::new();
    paths_into(s, Some(field), &mut paths);
    for p in paths {
        out.push_str("; ");
        out.push_str(&p);
    }
    Some(out)
}

/// How many of `texts` the database has applied, given what `_migrations`
/// holds -- `(n, text)`, ascending -- and so where the pending ones start.
/// A migration is known by its place in the list and held to its text: one
/// changed after it ran, or a database holding more than the code lists, is
/// refused, as the list only grows.
pub fn applied(recorded: &[(i64, String)], texts: &[String]) -> Result<usize> {
    if recorded.len() > texts.len() {
        return Err(Error::Query(
            "the database has applied more migrations than the code lists: the code is older than the database"
                .into(),
        ));
    }
    for (i, ((n, text), want)) in recorded.iter().zip(texts).enumerate() {
        if *n != i as i64 + 1 || text != want {
            return Err(Error::Query(cat(&[
                "migration ",
                &(i + 1).to_string(),
                " is not the one the database applied: the list only grows, so a change goes in a new \
                 migration (it ran `",
                text,
                "`)",
            ])));
        }
    }
    Ok(recorded.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(src: &str) -> Declared {
        parse(src).unwrap_or_else(|e| panic!("{e}: {src}"))
    }

    #[test]
    fn a_description_reads_every_type_and_index() {
        let d = declared(
            r#"{"format":1,"collections":[{"name":"t","fields":[
                {"name":"a","type":"text","required":true,"collate":"tr","index":{"kind":"text","prefix":6,"chars":true}},
                {"name":"b","type":"int","index":{"kind":"hash"}},
                {"name":"c","type":"float","index":{"kind":"sorted"}},
                {"name":"d","type":"bool"},
                {"name":"e","type":"timestamp","index":{"kind":"ttl","ms":5400000}},
                {"name":"f","type":"bytes"},
                {"name":"g","type":"json","paths":[{"path":"lang","index":{"kind":"hash"}},{"path":"src.rank","index":{"kind":"sorted"}}]},
                {"name":"h","type":"vector<4, f16>","index":{"kind":"hnsw","metric":"l2","m":8,"ef_construction":50,"ef_search":33,"quant":"int8"}},
                {"name":"i","type":"sparse<100>","index":{"kind":"inverted"}},
                {"name":"j","type":"[text]","index":{"kind":"hash"}},
                {"name":"u","type":"text","nocase":true,"index":{"kind":"unique"}},
                {"name":"v","type":"vector<3>","index":{"kind":"hnsw"}},
                {"name":"w","type":"text","index":{"kind":"text","accents":true}}]}]}"#,
        );
        let s = &d.collections[0];
        assert_eq!(s.fields.len(), 13);
        assert_eq!(s.paths.len(), 2);
        let made = create(s);
        assert_eq!(
            made[0],
            "create collection t (a text required collate tr @text(k1=0.9, b=0.4, prefix=6, chars), \
             b int @hash, c float @sorted, d bool, e timestamp @ttl(90m), f bytes, g json, \
             h vector<4, f16> @hnsw(l2, m=8, ef_construction=50, ef_search=33, quant=int8), \
             i sparse<100> @inverted, j [text] @hash, u text nocase @unique, \
             v vector<3> @hnsw(cosine, m=16, ef_construction=200, ef_search=100), \
             w text @text(k1=0.9, b=0.4, accents))"
        );
        assert_eq!(made[1], "create index on t (g.lang) @hash");
        assert_eq!(made[2], "create index on t (g.src.rank) @sorted");
        // Described again, it reads back as itself.
        let again = declared(&describe(&d.collections));
        assert_eq!(again.collections, d.collections);
    }

    #[test]
    fn a_description_is_refused_what_it_does_not_say_right() {
        for (src, why) in [
            (r#"{"collections":[]}"#, "not in format 1"),
            (r#"{"format":2,"collections":[]}"#, "not in format 1"),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"txt"}]}]}"#,
                "a type there is not",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"text","index":{"kind":"hash","m":3}}]}]}"#,
                "takes no `m`",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"int","index":{"kind":"text"}}]}]}"#,
                "not text",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a b","type":"int"}]}]}"#,
                "that is a name",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"int","nullable":true}]}]}"#,
                "takes no `nullable`",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"int","paths":[{"path":"x","index":{"kind":"hash"}}]}]}]}"#,
                "json field",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"id","type":"int"}]}]}"#,
                "reserved",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"int","nocase":true}]}]}"#,
                "case fold",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"text","nocase":1}]}]}"#,
                "not true or false",
            ),
            (
                r#"{"format":1,"collections":[{"name":"t","fields":[{"name":"a","type":"int"}]},{"name":"t","fields":[{"name":"a","type":"int"}]}]}"#,
                "twice",
            ),
        ] {
            let e = parse(src).unwrap_err().to_string();
            assert!(e.contains(why), "{e} / {src}");
        }
    }

    /// A type's lists are read a pair of brackets at a time, as many as a
    /// value read back may nest (`codec::MAX_DEPTH`): one past them is
    /// refused naming the limit, as the parser names it, and so are a
    /// million, which recursed into took a connection's stack down.
    #[test]
    fn a_list_type_past_64_levels_is_refused_naming_the_limit() {
        let declared = |levels: usize| {
            let ty = "[".repeat(levels) + "int" + &"]".repeat(levels);
            parse(&format!(
                r#"{{"format":1,"collections":[{{"name":"t","fields":[{{"name":"e","type":"{ty}"}}]}}]}}"#
            ))
        };
        let fields = declared(64).unwrap().collections[0].fields.clone();
        assert_eq!(fields[0].ty.depth(), 64);
        for levels in [65, 1_000_000] {
            let e = declared(levels).unwrap_err().to_string();
            assert!(
                e.ends_with("t.e has a list type nesting more than 64 levels deep"),
                "{levels}: {e}"
            );
        }
        // A type there is not, inside its lists or out, is said so still.
        for ty in ["[[intt]]", "intt", "[int"] {
            let e = parse(&format!(
                r#"{{"format":1,"collections":[{{"name":"t","fields":[{{"name":"e","type":"{ty}"}}]}}]}}"#
            ))
            .unwrap_err()
            .to_string();
            assert!(e.ends_with("t.e has a type there is not"), "{ty}: {e}");
        }
    }

    /// A dimension and an index's parameters are held to the parser's
    /// bounds, refused past them, never clamped or cut: `m: 1` declared an
    /// index of 2, and a 32-bit build folded `vector<4294967297>` and
    /// `sparse<4294967297>` to a dimension of one -- what `dimension` and
    /// `MAX_DIM` refuse on every target alike.
    #[test]
    fn a_number_past_the_parsers_bound_is_refused() {
        for t in [
            "vector<4294967297>",
            "vector<4294967297, f16>",
            "sparse<4294967297>",
            "vector<1000000001>",
            "sparse<9999999999>",
            "vector<0>",
            "vector<99999999999>",
        ] {
            assert_eq!(type_named(t), None, "{t}");
        }
        assert_eq!(
            type_named("vector<1000000000>"),
            Some(DataType::Vector(1_000_000_000, VecPrec::F32))
        );
        assert_eq!(
            type_named("sparse<1000000000>"),
            Some(DataType::Sparse(1_000_000_000))
        );
        // Refused naming the field and the range, at any depth of lists, as
        // the parser and `Schema::new` name it; a spelling no type has is
        // said so still.
        let declared = |ty: &str| {
            parse(&format!(
                r#"{{"format":1,"collections":[{{"name":"t","fields":[{{"name":"e","type":"{ty}"}}]}}]}}"#
            ))
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
        };
        for ty in [
            "vector<0>",
            "[vector<1000000001, f16>]",
            "[[sparse<4294967297>]]",
            "[sparse<00000000000>]",
        ] {
            let e = declared(ty);
            let says = "t.e has a vector's dimension that is not 1 to 1000000000";
            assert!(e.ends_with(says), "{ty}: {e}");
        }
        for ty in [
            "[vector<00000000003>]",
            "[vector<3, f32>]",
            "[vector<x>]",
            "sparse<3, f16>",
        ] {
            let e = declared(ty);
            assert!(e.ends_with("t.e has a type there is not"), "{ty}: {e}");
        }
        let hnsw = |ix: &str| {
            parse(&format!(
                r#"{{"format":1,"collections":[{{"name":"t","fields":[{{"name":"e","type":"vector<3>","index":{{"kind":"hnsw",{ix}}}}}]}}]}}"#
            ))
        };
        for (ix, why) in [
            (r#""m":1"#, "has an `m` that is not 2 to 32767"),
            (r#""m":32768"#, "has an `m` that is not 2 to 32767"),
            (r#""m":4294967298"#, "has an `m` that is not 2 to 32767"),
            // pgvector's floor: 3 was declared as 8.
            (
                r#""ef_construction":3"#,
                "has an `ef_construction` that is not 4 to 4294967295",
            ),
            (
                r#""ef_construction":4294967296"#,
                "has an `ef_construction` that is not 4 to 4294967295",
            ),
            (
                r#""ef_search":0"#,
                "has an `ef_search` that is not 1 to 4294967295",
            ),
        ] {
            let e = hnsw(ix).unwrap_err().to_string();
            assert!(e.contains(why), "{e} / {ix}");
        }
        // Within them, as written.
        let d = hnsw(r#""m":32767,"ef_construction":4,"ef_search":4294967295"#).unwrap();
        let IndexKind::Vector(s) = d.collections[0].fields[0].index else {
            panic!("{:?}", d.collections[0].fields[0].index)
        };
        assert_eq!(
            (s.m, s.ef_construction, s.ef_search),
            (32767, 4, 4294967295)
        );
        // A text index's: `b` past 1 took a short text's score below 0,
        // `1.234` was kept as 1.23, and a prefix shorter than the shortest
        // indexed was declared and indexed nothing.
        let text = |ix: &str| {
            parse(&format!(
                r#"{{"format":1,"collections":[{{"name":"t","fields":[{{"name":"e","type":"text","index":{{"kind":"text",{ix}}}}}]}}]}}"#
            ))
        };
        let knobs = "t.e has a k1 that is not 0 to 100, or a b that is not 0 to 1, in hundredths";
        let none =
            "t.e has a prefix that indexes none: it is at least `prefix_min`, 3 unless given";
        for (ix, why) in [
            (r#""b":4"#, knobs),
            (r#""b":1.01"#, knobs),
            (r#""b":-0.5"#, knobs),
            (r#""b":0.756"#, knobs),
            (r#""k1":1.234"#, knobs),
            (r#""k1":100.01"#, knobs),
            (r#""k1":"1.2""#, knobs),
            (r#""prefix":2"#, none),
            (r#""prefix":4,"prefix_min":5"#, none),
            (r#""prefix_min":4"#, none),
        ] {
            let e = text(ix).unwrap_err().to_string();
            assert!(e.ends_with(why), "{e} / {ix}");
        }
        let d = text(r#""k1":1.15,"b":0.29,"prefix":4,"prefix_min":4"#).unwrap();
        let IndexKind::Text(s) = d.collections[0].fields[0].index else {
            panic!("{:?}", d.collections[0].fields[0].index)
        };
        assert_eq!(
            (s.k1_pct, s.b_pct, s.prefix_max, s.prefix_min),
            (115, 29, 4, 4)
        );
        // `prefix: 0` is off, as `@text(prefix=0)` is.
        for ix in [
            r#""prefix":0"#,
            r#""prefix":0,"prefix_min":4"#,
            r#""k1":100,"b":1"#,
        ] {
            text(ix).unwrap();
        }
    }

    /// A dimension's digits are read whole in a `u32` or not at all, on
    /// every target: folded in a 32-bit build's `usize`, `4294967297`
    /// wrapped to 1, a dimension `type_named` then took.
    #[test]
    fn a_dimension_past_32_bits_is_none_not_wrapped() {
        assert_eq!(dimension(b"4294967297"), None);
        assert_eq!(dimension(b"4294967296"), None);
        assert_eq!(dimension(b"9999999999"), None);
        assert_eq!(dimension(b"4294967295"), Some(u32::MAX));
        assert_eq!(dimension(b"1000000000"), Some(1_000_000_000));
        assert_eq!(dimension(b"0000000003"), Some(3));
    }

    fn schemas(src: &str) -> Vec<Schema> {
        declared(&format!(r#"{{"format":1,"collections":{src}}}"#)).collections
    }

    #[test]
    fn what_only_adds_is_planned_and_the_rest_refused() {
        let db = schemas(
            r#"[{"name":"t","fields":[{"name":"a","type":"int","index":{"kind":"hash"}},{"name":"old","type":"text"}]},
                {"name":"gone","fields":[{"name":"x","type":"int"}]},
                {"name":"_migrations","fields":[{"name":"n","type":"int"}]}]"#,
        );
        let code = schemas(
            r#"[{"name":"t","fields":[{"name":"a","type":"int","index":{"kind":"sorted"}},{"name":"new","type":"text"},{"name":"b","type":"bool","index":{"kind":"hash"}}]},
                {"name":"u","fields":[{"name":"y","type":"int"}]}]"#,
        );
        let db: Vec<&Schema> = db.iter().collect();
        let p = plan(&db, &code, Mode::Apply);
        assert_eq!(
            p.statements,
            [
                "alter collection t add field new text",
                "alter collection t add field b bool @hash",
                "create collection u (y int)"
            ]
        );
        let kinds: Vec<_> = p
            .refusals
            .iter()
            .map(|r| (r.kind, r.field.as_deref()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("index_changed", Some("a")),
                ("field_not_declared", Some("old")),
            ]
        );
        // One field gone and one new of the same type: perhaps a rename.
        assert!(
            p.refusals[1].fix.contains("rename field old to new"),
            "{:?}",
            p.refusals[1]
        );
        // Followed, the extras are the owner's, the additions refusals.
        let f = plan(&db, &code, Mode::Follow);
        assert!(f.statements.is_empty());
        let kinds: Vec<_> = f.refusals.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [
                "index_changed",
                "field_missing",
                "field_missing",
                "collection_missing"
            ]
        );
        // The same schema plans nothing.
        let same: Vec<&Schema> = code.iter().collect();
        assert_eq!(plan(&same, &code, Mode::Apply), Plan::default());
        // A field made `nocase`, or no longer, is rebuilt: its equality and
        // its index's keys change, and a `@unique` one may hold two rows
        // that become one value.
        let db = schemas(
            r#"[{"name":"u","fields":[{"name":"e","type":"text","index":{"kind":"unique"}}]}]"#,
        );
        let code = schemas(
            r#"[{"name":"u","fields":[{"name":"e","type":"text","nocase":true,"index":{"kind":"unique"}}]}]"#,
        );
        let db: Vec<&Schema> = db.iter().collect();
        let p = plan(&db, &code, Mode::Apply);
        assert_eq!(p.refusals.len(), 1, "{p:?}");
        assert_eq!(p.refusals[0].kind, "nocase_changed");
        assert!(p.refusals[0]
            .message
            .contains("case-sensitive in the database and nocase"));
        assert!(p.refusals[0].fix.contains("rebuild"), "{:?}", p.refusals[0]);
        assert_eq!(
            rebuild(&code[0], "e").unwrap(),
            "alter collection u add field e__rebuilt text nocase @unique; set u {e__rebuilt: e}; \
             alter collection u drop field e; alter collection u rename field e__rebuilt to e"
        );
    }

    #[test]
    fn migrations_are_held_to_their_texts() {
        let texts = vec!["a".to_string(), "b".to_string()];
        assert_eq!(applied(&[], &texts).unwrap(), 0);
        assert_eq!(applied(&[(1, "a".into())], &texts).unwrap(), 1);
        assert!(applied(&[(1, "x".into())], &texts).is_err());
        assert!(applied(&[(1, "a".into()), (2, "b".into()), (3, "c".into())], &texts).is_err());
        assert!(applied(&[(2, "a".into())], &texts).is_err());
    }

    /// Every collection the database's code keeps is one [`own`] holds out,
    /// named once: a surface holding them out asks the name's `_`, and a
    /// name here without it would be reachable by every rule and statement.
    #[test]
    fn the_own_collections_are_each_named_once_with_their_underscore() {
        for (i, c) in OWN.iter().enumerate() {
            assert!(own(c), "{c}");
            assert!(!OWN[i + 1..].contains(c), "{c} twice");
        }
        assert!(MIGRATIONS_DDL.contains(&format!(" {MIGRATIONS} (")));
        assert!(!own("notes") && !own("a_b") && !own(""));
    }
}
