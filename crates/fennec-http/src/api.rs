//! A REST surface derived from the schema.
//!
//! Paths are collection names and the query string is the filter --
//! PostgREST's `?field=op.value` pattern. The translation always ends in a
//! [`Statement`]: the HTTP endpoint opens no separate execution path, it
//! arrives where FennecQL arrives.
//!
//! ```text
//! GET    /                       version + collection list
//! GET    /collections            schemas
//! GET    /<name>?select=a,b&year=gte.2024&order=year.desc&limit=10
//! GET    /<name>?...&count       number of matching rows
//! POST   /<name>                 body: {...} or [{...}]
//! PATCH  /<name>?<filter>        body: {...}
//! PATCH  /<name>/all             body: {...}   (unfiltered, deliberately)
//! DELETE /<name>?<filter>
//! DELETE /<name>/all
//! GET    /<name>/<id>            the row, its tag in `ETag`
//! PATCH  /<name>/<id>            body: {...}   (`If-Match`, `If-None-Match`)
//! PUT    /<name>/<id>            body: {...}   the row written whole
//! DELETE /<name>/<id>
//! POST   /<name>/near            body: {"field":..,"vector":[..],"limit":..}
//! POST   /query                  body: {"query":"<FennecQL>","params":[..]}
//! ```
//!
//! **Why is a vector a POST?** A 768-dimensional embedding does not fit in a
//! query string; squeezing it into a URL (base64, truncation) is both
//! unreadable and runs into URL ceilings in proxies and servers. Since
//! PostgREST's model does not cover fennecdb's main feature, `near` is its own
//! endpoint.

use crate::access::{read_by, Scope};
use crate::http::{Method, Request, Response};
use fennec_core::engine::Compares;
use fennec_core::json;
use fennec_core::prelude::*;
use fennec_core::query::{too_deep, AndChain, Params, Pick, MAX_EXPR_DEPTH, MAX_LOOKUP_DEPTH};
use std::cell::OnceCell;
use std::collections::HashSet;
use std::sync::Arc;

/// Query keys that are read as clauses rather than as filters. A field with
/// the same name cannot be filtered over HTTP (the FennecQL and `fennec-server` paths
/// are unaffected).
const RESERVED: [&str; 9] = [
    "select", "order", "limit", "offset", "count", "where", "lookup", "group", "facet",
];

/// On the subscription endpoint `since` is a clause as well. It is a
/// separate list so that a field named `since` stays filterable on the
/// **other** endpoints.
const RESERVED_STREAM: [&str; 8] = [
    "select", "order", "limit", "offset", "count", "where", "since", "lookup",
];

pub struct Routed {
    pub statement: Statement,
    /// The shape of the response body becomes clear during translation.
    pub shape: Shape,
    /// The id of the row `/<name>/<id>` names, whose tag its preconditions
    /// are held to (`crate::conditional`); `None` on every other route.
    pub row: Option<i64>,
}

pub enum Shape {
    /// Row array: `[{...}, {...}]`
    Rows,
    /// `{"count": N}`
    Count,
    /// `{"<name>": N}` -- write counter
    Affected(&'static str, u16),
    /// A write's rows (`?returning=`), under its status: `POST`'s 201.
    Written(u16),
    /// `{"fennecdb": "...", "collections": [...]}`
    Info,
    /// Schema list
    Schemas,
    /// One row, `GET /<name>/<id>`: the object alone, and its tag.
    Row,
}

/// Turns a request into a statement. It only consults the database for schemas.
pub fn route(db: &Database, req: &Request) -> Result<Routed> {
    route_for(db, None, req)
}

/// [`route`] for the token `scope`, the server's where there is none: the
/// field a `/near` names none of is one the token is shown.
pub(crate) fn route_for(db: &Database, scope: Option<&Scope>, req: &Request) -> Result<Routed> {
    let seg = req.segments();
    match (req.method, seg.as_slice()) {
        (Method::Get | Method::Head, []) => Ok(Routed {
            statement: Statement::ListCollections,
            shape: Shape::Info,
            row: None,
        }),
        (Method::Get | Method::Head, ["collections"]) => Ok(Routed {
            statement: Statement::ListCollections,
            shape: Shape::Schemas,
            row: None,
        }),
        (Method::Get | Method::Head, [name]) => {
            let schema = &db.collection(name)?.schema;
            let sel = select_from_query(db, schema, req)?;
            let shape = if sel.count { Shape::Count } else { Shape::Rows };
            Ok(Routed {
                statement: Statement::Select(sel),
                shape,
                row: None,
            })
        }
        (Method::Post, [name, "near"]) => {
            let schema = &db.collection(name)?.schema;
            Ok(Routed {
                statement: Statement::Select(near_from_body(schema, scope, req)?),
                shape: Shape::Rows,
                row: None,
            })
        }
        (Method::Post, [name]) => route_put(&db.collection(name)?.schema, req),
        // `PATCH /<name>` and `/<name>/all`, the rows a filter or none
        // picks, and `PATCH` and `PUT /<name>/<id>`, one row by its id.
        (Method::Patch | Method::Put, [name]) | (Method::Patch | Method::Put, [name, _]) => {
            let row = match seg.as_slice() {
                [_, id] if *id != "all" => Some(row_id(req, id)?),
                _ => None,
            };
            let schema = &db.collection(name)?.schema;
            let filter = match row {
                Some(id) => Some(by_id(id)),
                None => require_filter(schema, req, seg.len() == 2, "an update")?,
            };
            // The body read in one place for the three: read in each arm,
            // `document` was no longer inlined here, and a write by a
            // filter ran 20 instructions more.
            let set = document(schema, req)?;
            if let (Method::Put, Some(id)) = (req.method, row) {
                return put_row(name, id, set, req);
            }
            if set.is_empty() {
                return Err(Error::Query("empty body: no field to update".into()));
            }
            Ok(Routed {
                statement: Statement::Update {
                    collection: name.to_string(),
                    set,
                    filter,
                    require: None,
                    pick: None,
                },
                shape: Shape::Affected("updated", 200),
                row,
            })
        }
        (Method::Delete, [name]) | (Method::Delete, [name, "all"]) => {
            let schema = &db.collection(name)?.schema;
            let all = seg.len() == 2;
            let filter = require_filter(schema, req, all, "a delete")?;
            Ok(Routed {
                statement: Statement::Delete {
                    collection: name.to_string(),
                    filter,
                    require: None,
                    pick: None,
                },
                shape: Shape::Affected("deleted", 200),
                row: None,
            })
        }
        // `/<name>/<id>`: the row by its id. A second segment that is no
        // id is no path, as it was before these routes: `all`, `near` and
        // `changes` are the routes above and the subscription's.
        (Method::Get | Method::Head, [name, id]) => {
            let id = row_id(req, id)?;
            db.collection(name)?;
            Ok(Routed {
                statement: row_select(name, id),
                shape: Shape::Row,
                row: Some(id),
            })
        }
        (Method::Delete, [name, id]) => {
            let id = row_id(req, id)?;
            db.collection(name)?;
            Ok(Routed {
                statement: Statement::Delete {
                    collection: name.to_string(),
                    filter: Some(by_id(id)),
                    require: None,
                    pick: None,
                },
                shape: Shape::Affected("deleted", 200),
                row: Some(id),
            })
        }
        _ => Err(unrouted(req)),
    }
}

/// `PUT /<name>/<id>`: the body, `doc`, written as the row of that id,
/// whole -- a `put`, which writes over a row -- the body's `id`, where it
/// names one, the path's. Under `If-None-Match: *` it is made only where
/// the id is free: an `insert`, which a row the writer is not shown
/// refuses as it refuses `POST`'s (409), never writing over it.
#[inline(never)]
fn put_row(name: &str, id: i64, mut doc: Vec<(String, Expr)>, req: &Request) -> Result<Routed> {
    match doc.iter().find(|(k, _)| k == "id") {
        Some((_, Expr::Lit(Value::Int(n)))) if *n == id => {}
        Some((_, v)) => {
            return Err(Error::Query(format!(
                "the body's `id` is {}, the path's {id}",
                match v {
                    Expr::Lit(v) => json::to_string(v),
                    _ => "not a number".into(),
                }
            )))
        }
        None => doc.push(("id".to_string(), Expr::Lit(Value::Int(id)))),
    }
    let insert = crate::conditional::Preconditions::of(req).only_if_absent();
    Ok(Routed {
        statement: Statement::Put {
            collection: name.to_string(),
            docs: vec![doc],
            docs_param: None,
            insert,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        },
        shape: Shape::Affected("written", 200),
        row: Some(id),
    })
}

/// [`route`]'s refusal of a path no route takes.
pub(crate) fn unrouted(req: &Request) -> Error {
    Error::NotFound(format!("path `{}`", req.path))
}

// ------------------------------------------------------ what a route takes
//
// A route reads what it is sent or refuses it (400), before anything is
// written: a parameter of the query string or a member of the body it does
// not know, or one given twice, is a condition, a limit or a name its
// caller believes was read. `{"query": "del t where owner = 1",
// "require": 1}` deleted every row of the owner, `?dry_run=true` beside it
// too, and `?limit=1&limit=3` answered three rows. A route names what it
// reads in one line, here (docs/design/http.md#what-a-route-takes).

/// Holds `req`'s query string to the parameters `route` reads, `names`,
/// each given once.
#[inline]
pub fn parameters(req: &Request, route: &str, names: &[&str]) -> Result<()> {
    match req.query.is_empty() {
        true => Ok(()),
        false => held_to(req, route, names),
    }
}

/// [`parameters`] of a query string that names something.
fn held_to(req: &Request, route: &str, names: &[&str]) -> Result<()> {
    for (i, (name, _)) in req.query.iter().enumerate() {
        if !names.contains(&name.as_str()) {
            return Err(Error::Query(format!(
                "`{route}` takes {}, not `{name}`",
                together(names)
            )));
        }
        once(&req.query, i)?;
    }
    Ok(())
}

/// Whether `req` gives `route`'s one parameter, `name`, whose one value is
/// `word`.
pub fn one_word(req: &Request, route: &str, name: &str, word: &str) -> Result<bool> {
    parameters(req, route, &[name])?;
    match req.query.first() {
        None => Ok(false),
        Some((_, given)) if given == word => Ok(true),
        Some((_, given)) => Err(Error::Query(format!("`{name}` is `{word}`, not `{given}`"))),
    }
}

/// Refuses a query string on a route that reads none, in the words `why`.
#[inline]
pub fn no_parameters(req: &Request, why: &str) -> Result<()> {
    match req.query.is_empty() {
        true => Ok(()),
        false => Err(Error::Query(why.into())),
    }
}

/// The parameter at `i` of a query string, given once: of two, its route
/// read the last, or the first, and said nothing of the other.
fn once(query: &[(String, String)], i: usize) -> Result<()> {
    let (name, _) = &query[i];
    match query[..i].iter().any(|(before, _)| before == name) {
        true => Err(twice(name)),
        false => Ok(()),
    }
}

/// The refusal of a parameter given twice: one that is a list says how the
/// two are written as one.
#[cold]
fn twice(name: &str) -> Error {
    const LISTS: [&str; 7] = [
        "select",
        "order",
        "group",
        "facet",
        "returning",
        "on",
        "parent",
    ];
    // A `lookup` level's is its collection's name and a dot before it.
    let clause = name.rsplit_once('.').map_or(name, |(_, clause)| clause);
    Error::Query(match LISTS.contains(&clause) {
        true => format!("`{name}` is given twice: write `{name}=a,b`"),
        false => format!("`{name}` is given twice"),
    })
}

/// `names` as a refusal lists them: `` `a` alone ``, `` `a`, `b` and `c` ``.
#[cold]
fn together(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.as_slice() {
        [one] => format!("{one} alone"),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
        [] => "nothing".into(),
    }
}

/// `POST /<name>` as a refusal names it.
const POST_ROWS: &str = "POST /<name>";

/// The refusal of a clause's word in the query string of a write by a
/// filter: `DELETE /t?status=eq.old&limit=1` deleted every old row, and
/// `count=eq.2` was a filter on a field of that name, dropped. The two by
/// which FennecQL's `set` and `del` pick their rows say where that is written.
#[cold]
fn clause_of_a_write(word: &str) -> Error {
    let picks = match word {
        "order" | "limit" => {
            "; a `set` or a `del` at /query picks its rows, `del t where .. order .. limit 1`"
        }
        _ => "",
    };
    Error::Query(format!(
        "`{word}` is a read's clause: a PATCH, a PUT or a DELETE takes filters alone \
         (a field of that name is filtered in `where=`){picks}"
    ))
}

/// The refusal of a clause's word in `/near`'s query string, which holds
/// filters alone.
#[cold]
fn clause_of_a_near(word: &str) -> Error {
    let goes = match word {
        "select" | "limit" | "offset" => "goes in the body of /near",
        _ => "is no clause of /near",
    };
    Error::Query(format!(
        "`{word}` {goes}: its query string takes filters alone \
         (a field of that name is filtered in `where=`)"
    ))
}

/// The id `/<name>/<id>` names: digits alone, as a row's id is written,
/// else no path a route takes. The row is the route's whole answer, so a
/// query string -- a `select`, a filter -- is refused rather than passed
/// over: its tag is the whole row's.
fn row_id(req: &Request, raw: &str) -> Result<i64> {
    // `num::parse_i64` reads the digits: `str::parse`'s was 300 bytes of
    // fennec-server more for this one call.
    let id = match raw.bytes().all(|b| b.is_ascii_digit()) {
        true => fennec_core::num::parse_i64(raw),
        false => None,
    };
    let Some(id) = id else {
        return Err(unrouted(req));
    };
    no_parameters(req, "`/<name>/<id>` is the row: it takes no query string")?;
    Ok(id)
}

/// The collection `/<name>/<id>` names, where the path is one: read
/// before the lock, for a request's preconditions, which no other route
/// takes ([`route`] then gives the id).
pub fn row_name(req: &Request) -> Option<&str> {
    let mut seg = req.path.split('/').filter(|s| !s.is_empty());
    let (name, id) = (seg.next()?, seg.next()?);
    let digits = id.bytes().all(|b| b.is_ascii_digit());
    (seg.next().is_none() && digits).then_some(name)
}

/// `id = <id>`.
fn by_id(id: i64) -> Expr {
    Expr::Cmp(
        CmpOp::Eq,
        Box::new(Expr::Field("id".to_string())),
        Box::new(Expr::Lit(Value::Int(id))),
    )
}

/// `get <name> where id = <id>`: the row `GET /<name>/<id>` answers, and
/// the one a write to that path holds its preconditions to.
pub fn row_select(name: &str, id: i64) -> Statement {
    Statement::Select(Select {
        collection: name.to_string(),
        filter: Some(by_id(id)),
        ..Default::default()
    })
}

/// Whether [`route`]'s refusal `e` of `req` was read from the database it
/// routed against -- a collection, a field or a type another write made,
/// dropped or changed -- rather than from the request alone: a path no
/// route takes, a body that is no UTF-8 or no JSON, which no write changes.
/// A write refused under the write lock by what another write left waits
/// for that write's fsync before it is answered, under `--sync always`
/// (`crate::refusal_durability`); one refused by its request alone tells
/// nothing a power loss could take back, and waited for an fsync it never
/// read -- `POST /<c>` with `{not json` stood behind another client's
/// write. A refusal this cannot place counts as read: a wait too many, never
/// one too few. Asked on the refusal's path alone, the body parsed again.
pub fn refusal_read(req: &Request, e: &Error) -> bool {
    // Past its budget of values the request was refused by its own size,
    // and its body read again here would be read into no budget at all.
    if *e == unrouted(req) || past_values(e) {
        return false;
    }
    // Refused by the names in its query string, whatever the collection
    // holds: a clause's word on a write by a filter, or what a `POST` does
    // not take.
    let named = match req.method {
        Method::Post => parameters(req, POST_ROWS, &["returning"]).err(),
        _ => (req.query.iter().map(|(k, _)| k.as_str()))
            .find(|k| RESERVED.contains(k) && *k != "where")
            .map(clause_of_a_write),
    };
    if named.as_ref() == Some(e) {
        return false;
    }
    let refused = match body_str(req) {
        Ok(body) => json::parse_documents_json(body, &[]).err(),
        Err(not_text) => Some(not_text),
    };
    refused.as_ref() != Some(e)
}

/// `POST /<name>`: the body's documents as the `insert` that makes them,
/// read against `schema` alone -- the collection's, which a server asks
/// for under the read lock and reads the body against with no lock held.
pub fn route_put(schema: &Schema, req: &Request) -> Result<Routed> {
    parameters(req, POST_ROWS, &["returning"])?;
    let mut statement = put_from_body(schema, req)?;
    // `?returning=id` or `?returning=*`: the documents made, ids and
    // all, rather than their count -- what `insert ... returning`
    // answers.
    let returning = req.query.iter().find(|(k, _)| k == "returning");
    let shape = match (returning, &mut statement) {
        (Some((_, v)), Statement::Put { pick, .. }) => {
            let list = match v.trim() {
                "*" => None,
                v => Some(projection(schema, v)?),
            };
            *pick = Some(Box::new(Pick {
                returning: Some(list),
                ..Pick::default()
            }));
            Shape::Written(201)
        }
        _ => Shape::Affected("inserted", 201),
    };
    Ok(Routed {
        statement,
        shape,
        row: None,
    })
}

/// An unfiltered `PATCH`/`DELETE` covers the whole collection. It is very
/// easy to do by accident and impossible to undo: we require an explicit
/// path (`/<name>/all`). It is a separate *path* because a key like
/// `?all=true` would clash with a field named `all`.
fn require_filter(schema: &Schema, req: &Request, all: bool, verb: &str) -> Result<Option<Expr>> {
    let filter = filter_from_query(schema, req)?;
    match (&filter, all) {
        (Some(_), true) => Err(Error::Query(format!(
            "`/all` takes no filter: either give a filter or use `/all` ({verb})"
        ))),
        (None, false) => Err(Error::Query(format!(
            "{verb} without a filter covers the whole collection; if deliberate, `/{}/all`",
            schema.name
        ))),
        _ => Ok(filter),
    }
}

// --------------------------------------------------------------- reading

fn select_from_query(db: &Database, schema: &Schema, req: &Request) -> Result<Select> {
    let lookup = lookup_from_query(db, schema, req)?;
    // Every level's prefix is reserved, not just the first: a chained key
    // read as a condition on the parent would be a silent wrong answer.
    let skip: Vec<String> = lookup
        .iter()
        .flat_map(|l| l.chain())
        .map(|s| format!("{}.", s.collection))
        .collect();
    let mut sel = Select {
        collection: schema.name.clone(),
        filter: filter_with(schema, req, &RESERVED, &skip)?,
        lookup,
        ..Default::default()
    };
    let columns = OnceCell::new();
    for (k, v) in &req.query {
        match k.as_str() {
            // `select=status,sum(total),count(*)`, `select=sym,px*qty as n`:
            // a list with a call or a name given in it is FennecQL's, read
            // by its parser -- one with an aggregate aggregates, as
            // FennecQL's does.
            "select" if v.contains('(') || v.contains(" as ") => {
                let l = fennec_ql::parse_select_list(v)
                    .map_err(|e| Error::Query(format!("`select`: {e}")))?;
                (sel.aggregate, sel.computed) = (l.aggregate, l.computed);
                if sel.aggregate.is_empty() {
                    sel.project = l.project;
                }
            }
            "select" => sel.project = Some(projection(schema, v)?),
            // `group=symbol,bucket(at, 1m)`: FennecQL's list, read by its
            // parser; an unknown field is the engine's to refuse.
            "group" => {
                sel.group = fennec_ql::parse_group_list(v)
                    .map_err(|e| Error::Query(format!("`group`: {e}")))?
            }
            "order" => {
                let column = |n: &str| columns.get_or_init(|| columns_named(req)).contains(n);
                sel.order = order(schema, v, &column)?
            }
            "limit" => sel.limit = Some(Count::N(number(v, "limit")?)),
            "offset" => sel.offset = Count::N(number(v, "offset")?),
            "count" => sel.count = flag(k, v)?,
            // `facet=brand top 5,color`: FennecQL's list, read by its parser.
            "facet" => {
                sel.facets = fennec_ql::parse_facet_list(v)
                    .map_err(|e| Error::Query(format!("`facet`: {e}")))?;
                for f in &sel.facets {
                    field(schema, &f.field)?;
                }
            }
            _ => {}
        }
    }
    sel.order_by_items();
    fennec_ql::by_item(&sel.aggregate, &mut sel.order);
    sel.check()?;
    let one_row = !sel.aggregate.is_empty() && sel.group.is_empty();
    one_row_unpaged(one_row && sel.order.is_empty(), &sel.limit, &sel.offset)?;
    // Before `scoped()` ANDs a token's rules in, as the parser does.
    sel.split_facets()?;
    Ok(sel)
}

/// An aggregate with no group answers one row, and a page beside it picks the
/// rows it folds: `?select=count(*)&limit=1`, written by habit, was a count of
/// one. Refused as `count` beside `limit` is, and as SQL's list is
/// (`Parser::get_clauses`), of the query and of a `lookup` level alike; an
/// `order` says which rows it is of (`one_row`: neither is there).
fn one_row_unpaged(one_row: bool, limit: &Option<Count>, offset: &Count) -> Result<()> {
    let paged = match limit {
        Some(_) => "limit",
        None if !offset.is_zero() => "offset",
        None => return Ok(()),
    };
    match one_row {
        true => Err(Error::Query(format!(
            "an aggregate with no `group` answers one row, and cannot be used together with \
             `{paged}` unless an `order` picks the rows it folds"
        ))),
        false => Ok(()),
    }
}

/// `?lookup=reviews&reviews.on=product_id&reviews.limit=3&reviews.stars=gte.4`
///
/// The collection is named once and everything prefixed with it configures
/// the clause -- `on`, `parent`, `select`, `order`, `limit`, `offset`,
/// `required`, `where`, and any field name as a condition. Prefixing keeps
/// the two sides apart in a query string the way the clause's position does
/// in FennecQL, and it is the shape PostgREST already uses for an embedded
/// resource's filters.
///
/// `lines.on=org,order&lines.parent=org,id` is a key over several fields,
/// FennecQL's `on (org, order) = (org, id)`: the two lists pair field by
/// field.
///
/// `?lookup=orders,lines&orders.on=shop_id&lines.on=order_id` chains: the
/// list is read left to right, each name binding to the one before it, and
/// each level keeps its own prefix. A comma-separated list is the same
/// ordering FennecQL gets from position, written where a query string has no
/// position to use.
fn lookup_from_query(db: &Database, parent: &Schema, req: &Request) -> Result<Option<Lookup>> {
    let Some((_, spec)) = req.query.iter().find(|(k, _)| k == "lookup") else {
        return Ok(None);
    };
    let names: Vec<&str> = spec
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        return Err(Error::Query("`lookup` is empty".into()));
    }
    // The chain first: a level built reads its clauses out of the whole query
    // string, and of the 11 000 names a request's head holds all but eight
    // were built only to be refused after, in 0.8 s and 205 MB of a 16 KB one
    // under the read lock.
    let mut chain_of = vec![parent.name.as_str()];
    chain_of.extend(&names);
    chain_held(&chain_of)?;
    // Built innermost-last, then linked from the back, so each level owns the
    // one below it.
    let mut levels: Vec<Lookup> = Vec::with_capacity(names.len());
    let mut above = parent;
    for name in &names {
        let child = &db.collection(name)?.schema;
        // Off groups -- the query's, or a level's that folds -- a key
        // names a column of their list.
        let folded = match levels.last() {
            Some(l) => l.folds(),
            None => (req.query.iter()).any(|(k, v)| {
                k == "group"
                    || (k == "select"
                        && v.contains('(')
                        && fennec_ql::parse_select_list(v).is_ok_and(|l| !l.aggregate.is_empty()))
            }),
        };
        levels.push(lookup_level(name, above, child, folded, req)?);
        above = child;
    }
    let mut chain: Option<Box<Lookup>> = None;
    for mut l in levels.into_iter().rev() {
        l.next = chain;
        chain = Some(Box::new(l));
    }
    Ok(chain.map(|b| *b))
}

/// Whether the level `prefix` names groups its list: its `order` names
/// columns.
fn folds(req: &Request, prefix: &str) -> bool {
    req.query
        .iter()
        .any(|(k, _)| k.strip_prefix(prefix) == Some("group"))
}

/// A grouped level's `order`: each key a column of its list -- a name, or
/// an aggregate as written -- with `.asc` or `.desc`.
fn order_of_columns(raw: &str) -> Vec<Sort> {
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, asc) = match part.rsplit_once('.') {
            Some((n, "desc")) => (n, false),
            Some((n, "asc")) => (n, true),
            _ => (part, true),
        };
        let name = match name.split_once('(') {
            Some((f, rest)) => match (f.to_ascii_lowercase().as_str(), rest) {
                ("count", "*)" | ")") => "count(*)".to_string(),
                (f, rest) => format!("{f}({rest}"),
            },
            None => name.to_string(),
        };
        out.push(Sort::new(name, asc));
    }
    out
}

/// One level of the chain: every key prefixed with its collection's name.
/// `folded`: the level above answers groups, whose columns a key names.
fn lookup_level(
    name: &str,
    parent: &Schema,
    child: &Schema,
    folded: bool,
    req: &Request,
) -> Result<Lookup> {
    let prefix = format!("{name}.");
    let mut l = Lookup {
        collection: name.to_string(),
        ..Default::default()
    };
    let (mut on, mut above) = (Vec::new(), Vec::new());
    let mut parts = AndChain::new(MAX_EXPR_DEPTH);
    for (i, (key, raw)) in req.query.iter().enumerate() {
        let Some(k) = key.strip_prefix(&prefix) else {
            continue;
        };
        match k {
            // `on=org,order&parent=org,id`: a key over several fields, as
            // FennecQL's `on (org, order) = (org, id)`.
            "on" => on = fields_of(child, raw)?,
            // A key off groups names a column of the list above, which
            // the engine checks against it.
            "parent" if folded => above = raw.split(',').map(|f| f.trim().to_string()).collect(),
            "parent" => above = fields_of(parent, raw)?,
            // `orders.select=count(*),sum(total)`: a list that aggregates
            // each parent's children, read by FennecQL's parser as the
            // query's own is.
            "select" if raw.contains('(') || raw.contains(" as ") => {
                let list = fennec_ql::parse_select_list(raw)
                    .map_err(|e| Error::Query(format!("`{name}.select`: {e}")))?;
                if !list.computed.is_empty() || !list.marks.is_empty() {
                    return Err(Error::Query(format!(
                        "`{name}.select` selects the children's fields, or aggregates of them"
                    )));
                }
                (l.project, l.aggregate) = (list.project, list.aggregate);
            }
            "select" => l.project = Some(projection(child, raw)?),
            "group" => {
                l.group = fennec_ql::parse_group_list(raw)
                    .map_err(|e| Error::Query(format!("`{name}.group`: {e}")))?
            }
            // Over groups a key names a column; the engine checks it.
            "order" if folds(req, &prefix) => l.order = order_of_columns(raw),
            "order" => l.order = order(child, raw, &|_| false)?,
            "limit" => l.limit = Some(Count::N(number(raw, "limit")?)),
            "offset" => l.offset = Count::N(number(raw, "offset")?),
            "required" => l.required = flag(key, raw)?,
            // The two that may come again, each an `and`.
            "where" => {
                parts.measured(parse_expr(child, raw)?)?;
                continue;
            }
            other => {
                let (e, depth) = condition(child, key, other, raw)?;
                parts.push(e, depth)?;
                continue;
            }
        }
        once(&req.query, i)?;
    }
    if on.is_empty() {
        return Err(Error::Query(format!(
            "`lookup={name}` needs `{name}.on=<field>`: the child field holding the key"
        )));
    }
    // As FennecQL's: the parent's `id` unless named, and `Select::check`
    // holds the two sides to as many.
    if above.is_empty() {
        above.push("id".to_string());
    }
    (l.on, l.parent) = (on, above);
    l.filter = parts.done();
    let one_row = !l.aggregate.is_empty() && l.group.is_empty();
    one_row_unpaged(one_row && l.order.is_empty(), &l.limit, &l.offset)?;
    fennec_ql::by_item(&l.aggregate, &mut l.order);
    Ok(l)
}

/// A comma-separated list of [`field_of`]s.
fn fields_of(schema: &Schema, raw: &str) -> Result<Vec<String>> {
    raw.split(',').map(|f| field_of(schema, f)).collect()
}

/// A field name from the query string, checked against the schema so an
/// unknown one is an error here rather than at execution. `id` is not a
/// declared field but is a legal key on either side.
fn field_of(schema: &Schema, raw: &str) -> Result<String> {
    let name = raw.trim();
    if name == "id" || schema.field(name).is_some() {
        return Ok(name.to_string());
    }
    Err(Error::NotFound(format!("field `{}.{name}`", schema.name)))
}

fn projection(schema: &Schema, raw: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        field(schema, name)?;
        out.push(name.to_string());
    }
    if out.is_empty() {
        return Err(Error::Query("`select` is empty".into()));
    }
    Ok(out)
}

/// `order=year.desc,title` -> `order year desc, title`. A collation's name
/// among the modifiers puts a text field in its language's order:
/// `order=name.tr.desc` is `order name collate tr desc`. A key may name an
/// item of the list by the name `as` gave it (`column`, asked where no field
/// has the name), `select=id,px*qty as total&order=total`
/// ([`Select::order_by_items`]), and over groups an aggregate,
/// `order=sum(total).desc`; the engine checks these against the list.
fn order(schema: &Schema, raw: &str, column: &dyn Fn(&str) -> bool) -> Result<Vec<Sort>> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // A field's name holds no dot, but a path into a json field does
        // (`meta.source.rank.desc`): the modifiers are the words after the
        // first that name a direction or a collation, read from the end, and
        // the name what is before them -- a field, which no dot follows
        // but a modifier's, or a path into a json field.
        let mut words: Vec<&str> = part.split('.').collect();
        let (mut asc, mut collate) = (true, None);
        while words.len() > 1 {
            let w = words[words.len() - 1];
            match w {
                "asc" => asc = true,
                "desc" => asc = false,
                w => match Collation::named(w) {
                    Some(c) => collate = Some(c),
                    None if schema.path_of(&words.join(".")).ok().flatten().is_some() => break,
                    None => {
                        return Err(Error::Query(format!(
                            "`order`: `{w}` in `{part}` is not asc, desc or a collation (tr)"
                        )))
                    }
                },
            }
            words.pop();
        }
        let joined = words.join(".");
        let name = joined.as_str();
        let name = if let Some((f, rest)) = name.split_once('(') {
            // The function's name folds as FennecQL folds it; the field's does not.
            match (f.to_ascii_lowercase().as_str(), rest) {
                ("count", "*)" | ")") => "count(*)".to_string(),
                (f, rest) => format!("{f}({rest}"),
            }
        } else {
            if let Err(e) = field(schema, name) {
                if !column(name) {
                    return Err(e);
                }
            }
            name.to_string()
        };
        out.push(Sort {
            field: name,
            asc,
            collate,
            expr: None,
        });
    }
    Ok(out)
}

/// The names a `select` gives what it works out, `sum(n) as total`, none where
/// it is a list of names or does not read.
fn columns_made(raw: &str) -> Vec<String> {
    if !raw.contains('(') && !raw.contains(" as ") {
        return Vec::new();
    }
    let l = fennec_ql::parse_select_list(raw);
    l.map_or(Vec::new(), |l| {
        let made = l.aggregate.into_iter().chain(l.computed);
        made.map(|c| c.name).collect()
    })
}

/// The names a query has given what its list works out: keys of its `order`,
/// `select=s,sum(n) as total&group=s&order=total.desc`, as in FennecQL. Refused
/// where no field had the name, it told a token whether one did, over a field
/// its rules withhold too. Read once a request, at the first key naming no
/// field: a list of 1 500 columns read again for each of its keys was seconds
/// under the read lock.
#[cold]
#[inline(never)]
fn columns_named(req: &Request) -> HashSet<String> {
    let lists = req.query.iter().filter(|(k, _)| k == "select");
    lists.flat_map(|(_, v)| columns_made(v)).collect()
}

fn number(raw: &str, what: &str) -> Result<usize> {
    raw.trim()
        .parse()
        .map_err(|_| Error::Query(format!("`{what}` expects a number, got `{raw}`")))
}

/// A flag of the query string, `count` or a level's `required`: `?count`,
/// `?count=true`, `?count=1`, `?count=exact` mean on, `false`, `0` and `no`
/// off. Another word is neither: read as off, `reviews.required=on` -- what
/// a form's checkbox sends -- kept the rows with no review.
fn flag(name: &str, raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "true" | "1" | "yes" | "exact" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(Error::Query(format!(
            "`{name}` is true or false, not `{raw}`"
        ))),
    }
}

// ---------------------------------------------------------------- filter

/// Joins every condition in the query string of a write by a filter with
/// `and`: it takes filters alone, a clause's word refused.
fn filter_from_query(schema: &Schema, req: &Request) -> Result<Option<Expr>> {
    Ok(conditions(schema, req, &RESERVED, &[], Some(clause_of_a_write))?.done())
}

/// The query string's conditions, joined by `and` in the order they came:
/// a chain a pair a level, held to [`MAX_EXPR_DEPTH`] as a text's is -- the
/// pairs a request head holds, 20 000 `t`s in 40 KB, made a chain whose
/// reading ended a connection's 8 MiB -- and refused in its words past it.
/// No limit of its own: what a pair adds is the level its `and` makes, and
/// its `not.`s theirs ([`condition`]).
///
/// A clause's word is the route's to read, given once ([`once`]; a filter
/// and `where` may come again), or, on a route that reads none, refused in
/// `off`'s words: found here, where the filters are told from it, and never
/// by a walk of its own.
fn conditions(
    schema: &Schema,
    req: &Request,
    reserved: &[&str],
    skip: &[String],
    off: Option<fn(&str) -> Error>,
) -> Result<AndChain> {
    let mut parts = AndChain::new(MAX_EXPR_DEPTH);
    for (i, (key, raw)) in req.query.iter().enumerate() {
        if skip.iter().any(|p| key.starts_with(p)) {
            continue;
        }
        if reserved.contains(&key.as_str()) {
            match (key.as_str(), off) {
                ("where", _) => parts.measured(parse_expr(schema, raw)?)?,
                (_, Some(refusal)) => return Err(refusal(key)),
                (_, None) => once(&req.query, i)?,
            }
            continue;
        }
        let (e, depth) = condition(schema, key, key, raw)?;
        parts.push(e, depth)?;
    }
    Ok(parts)
}

/// `skip` holds each `lookup` level's `<collection>.` prefix: those keys
/// configure a child and must not be read as conditions on the parent.
fn filter_with(
    schema: &Schema,
    req: &Request,
    reserved: &[&str],
    skip: &[String],
) -> Result<Option<Expr>> {
    Ok(conditions(schema, req, reserved, skip, None)?.done())
}

/// `where=` is a free FennecQL expression, so that conditions which do not fit
/// the query-string pattern (function calls, `or` groups) can be expressed
/// too: a condition alone ([`lone_condition`]). A request hands no list over
/// with it, so a `$1` it names is refused here, over no rows too.
fn parse_expr(schema: &Schema, raw: &str) -> Result<Expr> {
    match lone_condition(schema, raw) {
        Ok(Some(e)) => {
            if raw.contains('$') {
                fennec_ql::named(raw)?.found(0)?;
            }
            Ok(e)
        }
        Ok(None) => Err(Error::Query(
            "`where` takes only a condition, no clauses".into(),
        )),
        Err(e) => Err(Error::Query(format!("`where` could not be parsed: {e}"))),
    }
}

/// `raw` read as the condition of `get <collection> where <raw>`: `None`
/// where what was read holds anything past it, the select compared whole
/// with one holding a condition alone, so a clause the language gains is
/// found too. Named one by one, a `require` in a `where=` went unread, and
/// `DELETE /t?where=owner = 1 require 1` took every row of the owner. A
/// request's `where` ([`parse_expr`]) and an agent's filter (`mcp::tools`)
/// are read here, one way.
///
/// A list of numbers a json field's path is compared with is read as
/// written (`exactly_for`), as a statement's text is.
pub(crate) fn lone_condition(schema: &Schema, raw: &str) -> Result<Option<Expr>> {
    let text = format!("get {} where {raw}", schema.name);
    let stmt = fennec_ql::parse_one(&text).and_then(|stmt| {
        match stmt.reads_vectors() && fennec_core::engine::exactly_for(schema, &stmt).text {
            true => fennec_ql::parse_exact(&text).map(|mut s| s.remove(0)),
            false => Ok(stmt),
        }
    })?;
    let Statement::Select(mut sel) = stmt else {
        return Ok(None);
    };
    let condition = sel.filter.take();
    sel.collection.clear();
    Ok(condition.filter(|_| sel == Select::default()))
}

/// `field=op.value` -- when the op is not recognised the whole value counts
/// as an equality. (Someone writing `?name=v1.2` is not looking for a `v1`
/// operator.) `key` is the parameter as it was sent, which a refusal writes:
/// `name`, the field, or `reviews.stars`, a `lookup` level's before it. With
/// how deep its tree is: the test a level, and each
/// `not.` before it a `not` over it, read in a loop -- read a call each,
/// 14 000 of them in a request head under 64 KiB ended a connection's
/// 8 MiB before its statement ran -- and held to [`MAX_EXPR_DEPTH`].
///
/// After a `not.` comes an operator, always: read as an equality there too,
/// `status=not.neqq.old` was every row whose status is not that text, and
/// a `DELETE` took the whole collection.
fn condition(schema: &Schema, key: &str, name: &str, raw: &str) -> Result<(Expr, usize)> {
    let ty = field(schema, name)?;
    let (mut op, mut rest) = match split_op(raw) {
        Some(split) => split,
        None => ("eq", bare(key, ty, raw)?),
    };
    let mut nots = 0;
    while op == "not" {
        nots += 1;
        if nots >= MAX_EXPR_DEPTH {
            return Err(too_deep());
        }
        (op, rest) = split_op(rest).ok_or_else(|| {
            Error::Query(format!(
                "`not.` goes before an operator, as in `{key}=not.eq.old`"
            ))
        })?;
    }
    let mut e = test(key, name, ty, op, rest)?;
    for _ in 0..nots {
        e = Expr::Not(Box::new(e));
    }
    Ok((e, nots + 1))
}

/// The test `op.rest` of `key=op.rest`, its `not.`s read.
///
/// An operator reads the kind it looks into, or is refused: over a field of
/// another it was true of no row and so, behind a `not.`, of every one, and
/// `DELETE /t?n=not.like.1`, `n` an `int`, took the whole collection. A
/// `json` field may hold any kind.
fn test(key: &str, name: &str, ty: &DataType, op: &str, rest: &str) -> Result<Expr> {
    let f = || Box::new(Expr::Field(name.to_string()));

    if op == "is" {
        return match rest.trim().to_ascii_lowercase().as_str() {
            "null" => Ok(Expr::IsNull(f())),
            other => Err(Error::Query(format!(
                "`is` only takes `null`, got `{other}`"
            ))),
        };
    }

    // `in` too: a whole list equals no one element, so `in` was true of no
    // row and `not.in` of every one.
    if matches!(ty, DataType::List(_)) && op != "has" {
        return Err(Error::Query(format!(
            "`{key}` is a list: use `{key}=has.<value>` to look for an element"
        )));
    }

    Ok(match op {
        "eq" => Expr::Cmp(CmpOp::Eq, f(), boxed(lit(rest, ty, name)?)),
        "neq" | "ne" => Expr::Cmp(CmpOp::Ne, f(), boxed(lit(rest, ty, name)?)),
        "lt" => Expr::Cmp(CmpOp::Lt, f(), boxed(lit(rest, ty, name)?)),
        "lte" | "le" => Expr::Cmp(CmpOp::Le, f(), boxed(lit(rest, ty, name)?)),
        "gt" => Expr::Cmp(CmpOp::Gt, f(), boxed(lit(rest, ty, name)?)),
        "gte" | "ge" => Expr::Cmp(CmpOp::Ge, f(), boxed(lit(rest, ty, name)?)),
        "has" => match ty {
            DataType::List(_) | DataType::Json => Expr::Has(f(), boxed(lit(rest, ty, name)?)),
            _ => return Err(another_kind(key, ty, "a list")),
        },
        "in" => Expr::In(f(), listed(rest, ty, name)?),
        "like" | "ilike" | "contains" => match ty {
            DataType::Text | DataType::Json => text_test(key, op, f(), rest)?,
            _ => return Err(another_kind(key, ty, "text")),
        },
        other => {
            return Err(Error::Query(format!(
                "unknown operator `{other}` (field: {name})"
            )))
        }
    })
}

/// The refusal of an operator that looks into `wanted`, over a field of
/// another kind. A vector and a point, which no operator here reads, say
/// where each is searched ([`lit`]).
#[cold]
fn another_kind(key: &str, ty: &DataType, wanted: &str) -> Error {
    if let Err(e @ Error::Query(_)) = lit("0", ty, key) {
        return e;
    }
    let goes = match ty {
        DataType::Text => "contains.<text>",
        _ => "eq.<value>",
    };
    Error::Query(format!(
        "`{key}` is {}, not {wanted}: use `{key}={goes}`",
        ty.name()
    ))
}

/// The test of a text by a part of it. `contains.` finds the text it is
/// given anywhere, whatever its case, every character itself: FennecQL's
/// `~`. `like.` is SQL's pattern as FennecQL reads it, `name=like.old%25`
/// being `name like 'old%'`, and `ilike.` that whatever the case; until 1.0
/// `like.` was `~`, one word with two meanings in one server.
///
/// A `\` in a pattern makes the `%`, `_`, `*` or `\` after it itself, as
/// PostgREST reads one, whose operators these are. It reads a `*` alone as
/// `%`, to spare a URL the `%25`: refused here, as a `\` before anything
/// else is, rather than looked for as a star no text holds, so that a 1.x
/// may take either. One of nothing, what a template's unset variable leaves,
/// is refused as an empty list is: every text holds the empty one, and a
/// `DELETE` by v0.2.0's empty `like.` took every row.
fn text_test(key: &str, op: &str, field: Box<Expr>, raw: &str) -> Result<Expr> {
    if raw.is_empty() {
        return Err(Error::Query(format!(
            "`{key}={op}.` is empty: write `{key}=eq.` for the empty text, or leave it out for \
             every row"
        )));
    }
    let text = |t: &str| Expr::Lit(Value::Text(t.to_string()));
    if op == "contains" {
        return Ok(Expr::Like(field, Box::new(text(raw))));
    }
    let mut args = vec![*field, text(raw)];
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.next(), Some('%' | '_' | '*' | '\\')) => {
                if args.len() == 2 {
                    args.push(text("\\"));
                }
            }
            '\\' => {
                return Err(Error::Query(format!(
                    "in `{key}={op}.` a `\\` goes before the `%`, `_`, `*` or `\\` it makes itself"
                )))
            }
            '*' => {
                return Err(Error::Query(format!(
                    "`{op}` takes `%`, `%25` in a URL, for any run of characters, not `*`: a star \
                     itself is `\\*`, and `{key}=contains.<text>` finds a text anywhere"
                )))
            }
            _ => {}
        }
    }
    Ok(Expr::Call(op.to_string(), args))
}

fn boxed(v: Value) -> Box<Expr> {
    Box::new(Expr::Lit(v))
}

/// The values of `in.(a,"b,c")`, a list written as PostgREST writes one:
/// in brackets, apart by commas, a blank around a value none of it. A value
/// in double quotes is the text between them, a comma, a bracket or a blank
/// in it its own, `\"` a quote and `\\` a backslash; the empty text is
/// `""`. What is no such list is refused: read for what it held,
/// `not.in.("old","new")` named the two texts with their quotes on, which no
/// row holds, and a `DELETE` took every row -- as a shape's `in` of `Doe,
/// Jane` followed the rows of `Doe` and of `Jane`, until both sync clients
/// quoted it (`fennec_abi::sync::shape`, `web/fennec.js`).
///
/// The list's brackets are its first and its last, and one in a bare value
/// is the value's, `Smith (Jr)` or `a) first`: the replicas of 0.2.0 and
/// 1.0.0-rc.1 quote nothing, and a list refused ends their whole
/// subscription. Refused is what reads two ways ([`two_ways`]).
fn listed(raw: &str, ty: &DataType, name: &str) -> Result<Vec<Expr>> {
    const BRACKET: &str = "a value holding a bracket goes in double quotes";
    let bad = |why: &str| {
        Error::Query(format!(
            "`in` takes a list in brackets, `in.(a,\"b,c\")`: {why} (field: {name})"
        ))
    };
    let held = (raw.trim().strip_prefix('(')).ok_or_else(|| bad("no bracket opens it"))?;
    let held = (held.strip_suffix(')')).ok_or_else(|| bad("no bracket closes it"))?;
    let (mut rest, mut bracket) = (held, false);
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        let after = match rest.strip_prefix('"') {
            Some(quoted) => {
                let (text, after) = unquoted(quoted).map_err(bad)?;
                // Between quotes it is a text, whatever JSON would read in
                // it: a json path's `"5"` is no number.
                out.push(Expr::Lit(match ty {
                    DataType::Json => Value::Text(text),
                    _ => lit(&text, ty, name)?,
                }));
                after.trim_start()
            }
            None => {
                let ends = |b: u8| {
                    bracket |= matches!(b, b'(' | b')');
                    b == b','
                };
                let end = rest.bytes().position(ends).unwrap_or(rest.len());
                let (item, after) = rest.split_at(end);
                let item = item.trim_end();
                // One value alone: nothing, or what is as often a list
                // bracketed twice, `not.in.((old))`, which was read as the
                // list, and as the text `(old)` would be every row.
                if out.is_empty() && after.is_empty() {
                    match item.bytes().next() {
                        None => return Err(bad("the list is empty (`\"\"` is the empty text)")),
                        Some(b'(') => return Err(bad(BRACKET)),
                        Some(_) => {}
                    }
                }
                out.push(Expr::Lit(lit(item, ty, name)?));
                after
            }
        };
        match after.strip_prefix(',') {
            Some(next) => rest = next,
            None if !after.is_empty() => {
                return Err(bad("a comma or the bracket comes after a closing quote"))
            }
            None if bracket && two_ways(held) => return Err(bad(BRACKET)),
            None => return Ok(out),
        }
    }
}

/// Whether the brackets of a list's bare values read two ways, `held` being
/// what the list holds, read already ([`listed`]). A pair in a value is its
/// own. Of the rest, one that a value opens and a later one closes may hold
/// the comma between them, `f(a,b)` one text or two; one closed and another
/// opened with nothing between them may end a list and begin the next,
/// `in.(old),(new)`; and one at an end of the list may be the list's,
/// written twice. Any other is its value's, as a server from before the
/// quotes read it.
#[cold]
fn two_ways(held: &str) -> bool {
    // The list without the pairs its values hold, a quoted one a quote.
    let mut left = String::new();
    let mut values = Some(held);
    while let Some(rest) = values {
        let mut rest = rest.trim_start();
        if let Some(Ok((_, after))) = rest.strip_prefix('"').map(unquoted) {
            left.push('"');
            rest = after;
        }
        let (value, next) = match rest.split_once(',') {
            Some((value, next)) => (value, Some(next)),
            None => (rest, None),
        };
        let mut opened = Vec::new();
        for c in value.trim_end().chars() {
            match c {
                '(' => opened.push(left.len()),
                ')' => {
                    if let Some(at) = opened.pop() {
                        left.truncate(at);
                        continue;
                    }
                }
                _ => {}
            }
            left.push(c);
        }
        if next.is_some() {
            left.push(',');
        }
        values = next;
    }
    // Whether one stands open, and whether one closed with nothing since.
    let (mut opened, mut closed) = (false, false);
    for c in left.chars() {
        match c {
            '(' if closed => return true,
            ')' if opened => return true,
            '(' => opened = true,
            ')' => closed = true,
            ',' => {}
            c => closed &= c.is_whitespace(),
        }
    }
    left.starts_with('(') || left.ends_with(')')
}

/// The text up to the double quote that closes it, and what follows the
/// quote, or why there is none to read. A backslash stands before a quote
/// or a backslash alone: any other PostgREST reads as the character after
/// it and JSON as an escape, so it is refused rather than read as either.
fn unquoted(raw: &str) -> std::result::Result<(String, &str), &'static str> {
    let mut text = String::new();
    let mut chars = raw.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((text, &raw[at + 1..])),
            '\\' => match chars.next() {
                Some((_, c @ ('"' | '\\'))) => text.push(c),
                Some(_) => return Err("in quotes a backslash goes before `\"` or `\\`"),
                None => break,
            },
            c => text.push(c),
        }
    }
    Err("a quote is not closed")
}

const OPS: [&str; 15] = [
    "eq", "neq", "ne", "lt", "lte", "le", "gt", "gte", "ge", "like", "ilike", "contains", "has",
    "in", "is",
];

/// The words kept for operators: those PostgREST has and this server has
/// not, and FennecQL's `between`. Refused where one stands ([`bare`]), so
/// that a 1.x may take it; one the server comes to read moves to [`OPS`].
const KEPT: [&str; 16] = [
    "fts",
    "plfts",
    "phfts",
    "wfts",
    "match",
    "imatch",
    "cs",
    "cd",
    "ov",
    "sl",
    "sr",
    "nxl",
    "nxr",
    "adj",
    "isdistinct",
    "between",
];

/// A value with no operator before its first dot, an equality with the
/// whole of it -- but where a word kept for one stands there, or a bracket
/// after one of ours, PostgREST's `eq(any).{1,2}`: read as the text it is,
/// `title=fts.red` was of no row, and no 1.x could come to read it. A field
/// that holds no text refuses it by its own kind, a list saying `has`.
fn bare<'a>(key: &str, ty: &DataType, raw: &'a str) -> Result<&'a str> {
    let text = matches!(ty, DataType::Text | DataType::Json | DataType::Bytes);
    let Some((head, _)) = raw.split_once('.').filter(|_| text) else {
        return Ok(raw);
    };
    let word = head.split('(').next().unwrap_or(head);
    match KEPT.contains(&word) || (word.len() < head.len() && OPS.contains(&word)) {
        false => Ok(raw),
        true => Err(Error::Query(format!(
            "`{head}` is no operator here, though the word is kept for one: write \
             `{key}=eq.{raw}` for the text itself, or a FennecQL condition in `where=`"
        ))),
    }
}

/// The operator before the first dot, `not` among them, and what follows
/// it; `None` where the part there is none ([`condition`] reads the value
/// whole then, as an equality).
fn split_op(raw: &str) -> Option<(&str, &str)> {
    (raw.split_once('.')).filter(|(head, _)| *head == "not" || OPS.contains(head))
}

/// The query string is always text: the value is parsed according to the
/// field's type. `coerce` does not go from text to number (and must not --
/// we want no silent conversion on the write path), so the parse is
/// explicit here.
fn lit(raw: &str, ty: &DataType, name: &str) -> Result<Value> {
    let bad = |what: &str| Error::Query(format!("`{name}` expects {what}, got `{raw}`"));
    let v = match ty {
        DataType::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" | "t" | "1" => Value::Bool(true),
            "false" | "f" | "0" => Value::Bool(false),
            _ => return Err(bad("a bool")),
        },
        DataType::Int => Value::Int(raw.parse().map_err(|_| bad("an integer"))?),
        // `num::parse_f64`, the same parser the JSON body and FennecQL use,
        // rather than `str::parse`. It is stricter by exactly one thing --
        // it has no spelling for infinity -- which makes the query string
        // agree with the JSON body, where `inf` was never a number either.
        // It also keeps `core`'s 12 KB table of powers of five out of every
        // binary that links this crate, `fennec-server` included. A number
        // past a float's range is refused naming the range, as the body's is.
        DataType::Float => match fennec_core::num::read_f64(raw) {
            Ok(x) => Value::Float(x),
            Err(why) => match why.range() {
                Some(range) => {
                    return Err(Error::Query(format!(
                        "`{name}`: number `{}` {range}",
                        fennec_core::num::shown(raw)
                    )))
                }
                None => return Err(bad("a number")),
            },
        },
        DataType::Text => Value::Text(raw.to_string()),
        DataType::Bytes => Value::Bytes(raw.as_bytes().to_vec()),
        // Both ISO-8601 and epoch milliseconds are accepted.
        DataType::Timestamp => match raw.parse::<i64>() {
            Ok(ms) => Value::Timestamp(ms),
            Err(_) => Value::Text(raw.to_string()).coerce(&DataType::Timestamp)?,
        },
        DataType::List(inner) => lit(raw, inner, name)?,
        DataType::Vector(..) | DataType::Sparse(_) => {
            return Err(Error::Query(format!(
                "`{name}` is a vector: it cannot be filtered in the query string, use `POST /<collection>/near`"
            )))
        }
        DataType::Geo => {
            return Err(Error::Query(format!(
                "`{name}` is a point: filter it with `where=distance({name}, [lon, lat]) <= metres` \
                 or `where=within({name}, [west, south, east, north])`"
            )))
        }
        // A json value has no type to read the text by: a number, `true`,
        // `false`, `null` or a quoted string as JSON reads it, and any other
        // text as itself -- `?meta.lang=tr`, `?meta.rank=gte.2`.
        DataType::Json => match fennec_core::json::parse(raw) {
            Ok(v @ (Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_))) => v,
            Ok(Value::Text(t)) if raw.starts_with('"') => Value::Text(t),
            _ => Value::Text(raw.to_string()),
        },
    };
    Ok(v)
}

/// Field type; `id` is not in the schema but is queryable.
fn field<'a>(schema: &'a Schema, name: &str) -> Result<&'a DataType> {
    if name == "id" {
        return Ok(&DataType::Int);
    }
    // A path into a json field: `?meta.lang=tr`.
    if let Ok(Some(_)) = schema.path_of(name) {
        no_star(name)?;
        return Ok(&DataType::Json);
    }
    schema
        .field(name)
        .map(|f| &f.ty)
        .ok_or_else(|| Error::NotFound(format!("field `{name}` in collection `{}`", schema.name)))
}

/// `?select=meta.*`, `?meta.*=is.null`, `{"meta.*": 5}`: refused in the
/// words a text's is, where `*` was read as the name of one key -- a column
/// of nulls, a filter every row passed, a member no one named.
fn no_star(path: &str) -> Result<()> {
    fennec_ql::no_column(path).map_or(Ok(()), |why| Err(Error::Query(why)))
}

// --------------------------------------------------------------- writing

fn body_str(req: &Request) -> Result<&str> {
    std::str::from_utf8(&req.body).map_err(|_| Error::Query("the body is not UTF-8".into()))
}

/// The collection's json fields and points, whose members a body's reader
/// keeps every number of (`json::parse_documents_json`).
fn json_fields(schema: &Schema) -> Vec<&str> {
    (schema.fields.iter())
        .filter(|f| f.ty.keeps_numbers())
        .map(|f| f.name.as_str())
        .collect()
}

fn put_from_body(schema: &Schema, req: &Request) -> Result<Statement> {
    let docs = json::parse_documents_json(body_str(req)?, &json_fields(schema))?;
    if docs.is_empty() {
        return Err(Error::Query("empty body: no document to write".into()));
    }
    let mut out = Vec::with_capacity(docs.len());
    for doc in docs {
        out.push(check_fields(schema, doc)?);
    }
    // `POST` makes documents: one naming an id that is taken is refused
    // (409) rather than written over.
    Ok(Statement::Put {
        collection: schema.name.clone(),
        docs: out,
        insert: true,
        if_absent: false,
        docs_param: None,
        else_set: None,
        require: None,
        pick: None,
    })
}

fn document(schema: &Schema, req: &Request) -> Result<Vec<(String, Expr)>> {
    let mut docs = json::parse_documents_json(body_str(req)?, &json_fields(schema))?;
    if docs.len() != 1 {
        return Err(Error::Query("expected a JSON object".into()));
    }
    check_fields(schema, docs.remove(0))
}

/// Field names are validated against the schema: the engine validates them
/// too, but the error has to be a 400 here rather than a 404, and the
/// message has to carry the field name.
///
/// A field goes before the paths into it, wherever the object names either:
/// its members are in no order (RFC 8259), and the engine writes a
/// document's in turn, so `{"j.a": 1, "j": {"b": 2}}` stored `{"b": 2}` and
/// the same object with its members turned round both.
fn check_fields(schema: &Schema, doc: Vec<(String, Value)>) -> Result<Vec<(String, Expr)>> {
    let mut out = Vec::with_capacity(doc.len());
    let mut paths = false;
    for (k, v) in doc {
        if k != "id" && schema.field(&k).is_none() {
            // A path names a key inside a json field: `{"meta.lang": "en"}`.
            if !matches!(schema.path_of(&k), Ok(Some(_))) {
                return Err(Error::Query(format!(
                    "collection `{}` has no field `{k}`",
                    schema.name
                )));
            }
            paths = true;
            no_star(&k)?;
        }
        out.push((k, Expr::Lit(v)));
    }
    Ok(match paths {
        true => by_depth(out),
        false => out,
    })
}

/// A body's names by how deep into its field each goes, its dots, a
/// field's none; those of one depth as they came. Moved only where they
/// came otherwise, and by a list a depth, few (`MAX_PATH_KEYS`): a stable
/// sort's code, made for this one list, was 42 KB of the server.
#[cold]
fn by_depth(named: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    let depth = |(k, _): &(String, Expr)| k.bytes().filter(|b| *b == b'.').count();
    if named.is_sorted_by_key(depth) {
        return named;
    }
    let mut depths: Vec<Vec<(String, Expr)>> = Vec::new();
    for name in named {
        let deep = depth(&name);
        if depths.len() <= deep {
            depths.resize_with(deep + 1, Vec::new);
        }
        depths[deep].push(name);
    }
    let mut out = Vec::new();
    for mut of_one in depths {
        out.append(&mut of_one);
    }
    out
}

// ------------------------------------------------------------------ near

/// What `/near`'s body holds, the last five beside a `match`.
const NEAR: [&str; 14] = [
    "vector",
    "field",
    "limit",
    "offset",
    "ef",
    "exact",
    "where",
    "select",
    "match",
    "match_field",
    "match_fuzzy",
    "match_prefix",
    "fuse_k",
    "candidates",
];

/// The member `name` of a near's body: `null`, as a client that writes its
/// defaults out sends one, is none given.
fn given<'a>(body: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    let (_, v) = body.iter().find(|(k, _)| k == name)?;
    (!matches!(v, Value::Null)).then_some(v)
}

fn near_from_body(schema: &Schema, scope: Option<&Scope>, req: &Request) -> Result<Select> {
    let quick = json::parse_object(body_str(req)?)?;
    // `filter` and `top_k` are other vector databases' names: passed over,
    // the first showed every owner's rows.
    if let Some((name, _)) = quick.iter().find(|(k, _)| !NEAR.contains(&k.as_str())) {
        return Err(Error::Query(format!(
            "a near holds {}, not `{name}`",
            together(&NEAR)
        )));
    }
    let field_name = match given(&quick, "field") {
        Some(Value::Text(s)) => s.clone(),
        Some(_) => return Err(Error::Query("`field` must be text".into())),
        None => default_vector_field(schema, scope)?,
    };
    let (sparse, point) = match field(schema, &field_name)? {
        DataType::Vector(..) => (false, false),
        DataType::Sparse(_) => (true, false),
        DataType::Geo => (false, true),
        other => {
            return Err(Error::Query(format!(
                "`{field_name}` is not a vector or a point ({})",
                other.name()
            )))
        }
    };
    // A point's degrees are read as written, not as a vector's `f32`s.
    let body = match point {
        true => json::parse_documents_json(body_str(req)?, &["vector"])?.remove(0),
        false => quick,
    };
    let get = |name: &str| given(&body, name);

    let vector = match get("vector") {
        Some(Value::Vector(v)) if !sparse => Value::Vector(v.clone()),
        Some(v @ Value::List(_)) if point => v.clone(),
        // A sparse field's is pgvector's text form: `{1:0.5,3:0.25}/30522`.
        Some(Value::Text(t)) if sparse => Value::Text(t.clone()),
        Some(Value::List(items)) if items.is_empty() => {
            return Err(Error::Query("`vector` is empty".into()))
        }
        Some(_) if sparse => {
            return Err(Error::Query(
                "`vector` must be a sparse vector as text: {index:value,...}/dimension".into(),
            ))
        }
        Some(_) => return Err(Error::Query("`vector` must be an array of numbers".into())),
        None => return Err(Error::Query("`vector` is required".into())),
    };

    let as_usize = |name: &str| -> Result<Option<usize>> {
        match get(name) {
            None => Ok(None),
            Some(Value::Int(i)) if *i >= 0 => Ok(Some(*i as usize)),
            Some(_) => Err(Error::Query(format!(
                "`{name}` must be a non-negative integer"
            ))),
        }
    };

    // As FennecQL reads it: written or refused, never bent.
    let ef = match as_usize("ef")? {
        Some(n) if n == 0 || u32::try_from(n).is_err() => {
            return Err(Error::Query(format!("`ef` is 1 to {}, not {n}", u32::MAX)))
        }
        ef => ef,
    };
    let mut sel = Select {
        collection: schema.name.clone(),
        near: Some(Near {
            field: field_name,
            vector: Expr::Lit(vector),
            ef,
            exact: match get("exact") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(Error::Query("`exact` must be true or false".into())),
            },
            metric: None,
        }),
        limit: as_usize("limit")?.map(Count::N),
        offset: Count::N(as_usize("offset")?.unwrap_or(0)),
        ..Default::default()
    };

    // `"match": "words"` makes it hybrid: BM25 over the text field ranks
    // too, and the two rankings are fused. Flat keys, as the rest of the
    // body's are.
    match get("match") {
        None => {
            // Off is none given too, for the two that are on or off.
            let none = |name: &str| match get(name) {
                None => true,
                Some(Value::Bool(false)) => name == "match_fuzzy" || name == "match_prefix",
                Some(Value::Int(0)) => name == "match_fuzzy",
                Some(_) => false,
            };
            let left = (NEAR.iter().skip_while(|n| **n != "match_field")).find(|n| !none(n));
            if let Some(option) = left {
                return Err(Error::Query(format!("`{option}` goes with a `match`")));
            }
        }
        Some(Value::Text(q)) => {
            let text_field = match get("match_field") {
                Some(Value::Text(f)) => f.clone(),
                Some(_) => return Err(Error::Query("`match_field` must be text".into())),
                None => default_text_field(schema, scope)?,
            };
            // `match_fuzzy`: true, or the most edits a word may take;
            // `match_prefix`: the last word a prefix -- `match`'s `fuzzy N`
            // and `prefix`.
            let fuzzy = match get("match_fuzzy") {
                None | Some(Value::Bool(false)) => 0,
                Some(Value::Bool(true)) => fennec_core::query::MAX_FUZZY,
                Some(Value::Int(n @ 0..=2)) => *n as u8,
                Some(_) => {
                    return Err(Error::Query(
                        "`match_fuzzy` must be true, false or 0 to 2 edits".into(),
                    ))
                }
            };
            let prefix = match get("match_prefix") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(Error::Query("`match_prefix` must be true or false".into())),
            };
            sel.matcher = Some(Match {
                field: text_field,
                query: Expr::Lit(Value::Text(q.clone())),
                within: false,
                fuzzy,
                prefix,
            });
            // As written: `Select::check` holds `k` to `MAX_FUSE_K`, as it
            // does every `Select`'s -- clamped to `u32::MAX` here, a side's
            // first ranks weighed alike.
            sel.fuse = Some(Fuse {
                k: as_usize("fuse_k")?,
                candidates: as_usize("candidates")?,
            });
        }
        Some(_) => return Err(Error::Query("`match` must be text".into())),
    }

    if let Some(v) = get("select") {
        let cols = match v {
            Value::List(items) => items
                .iter()
                .map(|i| match i {
                    Value::Text(s) => Ok(s.clone()),
                    _ => Err(Error::Query("`select` must be an array of text".into())),
                })
                .collect::<Result<Vec<_>>>()?,
            Value::Text(s) => vec![s.clone()],
            _ => return Err(Error::Query("`select` must be an array of text".into())),
        };
        if cols.is_empty() {
            return Err(Error::Query("`select` is empty".into()));
        }
        for c in &cols {
            field(schema, c)?;
        }
        sel.project = Some(cols);
    }

    // The filter can come from two places: the `where` expression in the
    // body and the `?field=op.value` pairs in the query string. When both
    // are present they are `and`ed.
    let mut filter = conditions(schema, req, &RESERVED, &[], Some(clause_of_a_near))?;
    match get("where") {
        None => {}
        Some(Value::Text(expr)) => filter.measured(parse_expr(schema, expr)?)?,
        // An object is the filter other vector databases take: passed
        // over, it answered the rows it was sent to leave out.
        Some(_) => return Err(Error::Query("`where` must be text".into())),
    }
    sel.filter = filter.done();
    Ok(sel)
}

/// The fields of `schema` a request of `scope`'s may leave unnamed: those the
/// token is shown. Picked among all of them, a field a rule withholds was named
/// to the token that did not name it, as the one there is, or told of as one of
/// several.
fn shown_fields<'a>(
    schema: &'a Schema,
    scope: Option<&'a Scope>,
) -> impl Iterator<Item = &'a Field> {
    let shows = scope.map(|s| s.shows_in(&[&schema.name]));
    let shown = move |f: &&Field| shows.as_ref().is_none_or(|shows| shows(0, &f.name).is_ok());
    schema.fields.iter().filter(shown)
}

/// When the collection has a single `@text` field there is no need to write
/// `match_field`.
fn default_text_field(schema: &Schema, scope: Option<&Scope>) -> Result<String> {
    let mut texts = shown_fields(schema, scope).filter(|f| f.text_index().is_some());
    match (texts.next(), texts.next()) {
        (Some(f), None) => Ok(f.name.clone()),
        (None, _) => Err(Error::Query(format!(
            "`{}` has no @text field to match",
            schema.name
        ))),
        (Some(_), Some(_)) => Err(Error::Query(
            "the collection has several @text fields: name one with `match_field`".into(),
        )),
    }
}

/// When the collection has a single vector field there is no need to write `field`.
fn default_vector_field(schema: &Schema, scope: Option<&Scope>) -> Result<String> {
    let mut found = None;
    for f in shown_fields(schema, scope) {
        if matches!(f.ty, DataType::Vector(..)) {
            if found.is_some() {
                return Err(Error::Query(
                    "there is more than one vector field: specify `field`".into(),
                ));
            }
            found = Some(f.name.clone());
        }
    }
    found.ok_or_else(|| Error::Query(format!("collection `{}` has no vector field", schema.name)))
}

// ---------------------------------------------------------- subscription

/// Parsing of `GET /<name>/changes`.
///
/// The shape is a **set**, not a window: `order`, `limit`, `offset` and
/// `count` are deliberately rejected. A subscription like "the last 100
/// rows" looks right but is not -- when a new row arrives the oldest has to
/// drop out, and an incremental diff cannot say that. An explicit error
/// beats a silently wrong stream. So is `lookup`, which a stream does not
/// nest yet.
pub struct Subscription {
    pub collection: String,
    pub filter: Option<Expr>,
    pub project: Option<Vec<String>>,
    /// Absent: seed from scratch. Present: continue from this point, where
    /// the history the request names still holds it (`sse::resumes`):
    /// `since=<seq>@<history>`, or `Fennec-History` beside no
    /// `Fennec-After`.
    pub since: Option<u64>,
}

pub fn subscription(db: &Database, req: &Request) -> Result<Subscription> {
    let seg = req.segments();
    let [name, "changes"] = seg.as_slice() else {
        return Err(unrouted(req));
    };
    let schema = &db.collection(name)?.schema;

    let mut since = None;
    let mut project = None;
    for (k, v) in &req.query {
        match k.as_str() {
            "since" => {
                // The history after `@` is the stream's to judge
                // (`sse::resumes`).
                let n = v.split_once('@').map_or(v.as_str(), |(n, _)| n);
                since =
                    Some(n.trim().parse::<u64>().map_err(|_| {
                        Error::Query(format!("`since` expects a number, got `{v}`"))
                    })?)
            }
            "select" => {
                // The id is always carried: deletions are applied by id, and
                // the projection cannot leave it out.
                let mut cols = projection(schema, v)?;
                if !cols.iter().any(|c| c == "id") {
                    cols.insert(0, "id".to_string());
                }
                project = Some(cols);
            }
            "order" | "limit" | "offset" | "count" => {
                return Err(Error::Query(format!(
                    "`{k}` cannot be used on a subscription: the shape is a set, not a window"
                )))
            }
            "lookup" => {
                return Err(Error::Query(
                    "`lookup` cannot be used on a subscription: a stream sends one \
                     collection's rows"
                        .into(),
                ))
            }
            _ => {}
        }
    }

    Ok(Subscription {
        collection: name.to_string(),
        filter: filter_with(schema, req, &RESERVED_STREAM, &[])?,
        project,
        since,
    })
}

/// The seed query: the **whole** shape, with the same filter and projection.
pub fn seed_select(sub: &Subscription) -> Select {
    Select {
        collection: sub.collection.clone(),
        filter: sub.filter.clone(),
        project: sub.project.clone(),
        ..Default::default()
    }
}

// ------------------------------------------- the fields a request names

/// Asks `shows` of each field the clauses of a REST request or a subscription
/// read, with the place in `of` of the collection it is of -- the path's, then
/// each `lookup` level's (`crate::rest_collections`) -- and stops at its first
/// refusal: what a filter, `select`, `order`, `group`, `facet`, `where` and
/// `returning` name, a `lookup` level's and its key's two sides, and `/near`'s
/// body. A path is its field's. For a token's rules to be asked by name before
/// what the route read of a field's type is told (`crate::path_refusal`): the
/// request's text is all this reads, once, and no schema. What does not read
/// as its clause's names none, its refusal its own text's; a body that does
/// not read is refused as the route refused it.
#[cold]
#[inline(never)]
pub(crate) fn fields_read(
    req: &Request,
    of: &[&str],
    shows: &dyn Fn(usize, &str) -> Result<()>,
) -> Result<()> {
    chain_held(of)?;
    // Read a second time, so into a budget of values of its own.
    let _own = fennec_core::engine::Values::budget(crate::MAX_VALUES);
    let read = Names(shows);
    let route = req.segments().get(1).copied();
    let reads = matches!(req.method, Method::Get | Method::Head);
    let near = req.method == Method::Post && route == Some("near");
    let clauses = match reads && route == Some("changes") {
        true => &RESERVED_STREAM[..],
        false => &RESERVED[..],
    };
    // The levels that answer groups, whose columns their `order` names, and
    // those whose list aggregates: over either the next `parent` names one.
    let mut groups = [false; MAX_LOOKUP_DEPTH + 1];
    let mut folds = groups;
    for (k, v) in &req.query {
        let (at, clause) = level_of(of, k);
        match clause {
            "group" => groups[at] = true,
            "select" if v.contains('(') => {
                let list = reading(fennec_ql::parse_select_list(v))?;
                folds[at] |= list.is_some_and(|l| !l.aggregate.is_empty());
            }
            _ => {}
        }
    }
    let columns = OnceCell::new();
    for (k, v) in &req.query {
        let (at, clause) = level_of(of, k);
        if at > 0 {
            match clause {
                "on" => read.list(at, v),
                "parent" if !groups[at - 1] && !folds[at - 1] => read.list(at - 1, v),
                "select" => read.select(at, v),
                "group" => read.group(at, v),
                "order" if !groups[at] => read.order(at, v, &|_| false),
                "where" => read.condition(at, v),
                "parent" | "order" | "limit" | "offset" | "required" => Ok(()),
                field => shows(at, field),
            }?;
            continue;
        }
        match clause {
            "returning" if req.method == Method::Post && !near => read.list(0, v),
            _ if req.method == Method::Post && !near => Ok(()),
            field if !clauses.contains(&field) => shows(0, field),
            "where" => read.condition(0, v),
            // A read's clause on a route that reads none, refused by its word.
            _ if !reads => Ok(()),
            "select" => read.select(0, v),
            "order" => read.order(0, v, &|n| {
                columns.get_or_init(|| columns_named(req)).contains(n)
            }),
            "group" => read.group(0, v),
            "facet" => {
                let facets = reading(fennec_ql::parse_facet_list(v))?.unwrap_or_default();
                facets.iter().try_for_each(|f| shows(0, &f.field))
            }
            _ => Ok(()),
        }?;
    }
    if near {
        let body = json::parse_object(body_str(req)?)?;
        for member in ["field", "match_field", "select"] {
            match given(&body, member) {
                Some(Value::Text(f)) => shows(0, f)?,
                Some(Value::List(l)) => {
                    (l.iter().filter_map(Value::as_text)).try_for_each(|f| shows(0, f))?
                }
                _ => {}
            }
        }
        if let Some(Value::Text(w)) = given(&body, "where") {
            read.condition(0, w)?;
        }
    }
    Ok(())
}

/// A key's level and its clause there, `kids.on` the level of `kids`: the
/// query's own, 0, where no level's name stands before a dot.
fn level_of<'k>(of: &[&str], key: &'k str) -> (usize, &'k str) {
    let mut levels = of.iter().enumerate().skip(1);
    levels
        .find_map(|(i, c)| Some((i, key.strip_prefix(c)?.strip_prefix('.')?)))
        .unwrap_or((0, key))
}

/// The two refusals the engine makes of a `lookup` chain whatever its levels
/// hold (`Select::check`), in its words and its order: past them
/// [`lookup_from_query`] and [`fields_read`] have a few levels, each with a
/// name of its own, where a request's head holds 11 000.
fn chain_held(of: &[&str]) -> Result<()> {
    for (i, c) in of.iter().enumerate().skip(1) {
        if i > MAX_LOOKUP_DEPTH {
            return Err(Error::Query(format!(
                "`lookup` chained too deep: at most {MAX_LOOKUP_DEPTH} levels"
            )));
        }
        if of[..i].contains(c) {
            return Err(Error::Query(format!(
                "`{c}` cannot look itself up: both sides would answer to the same name"
            )));
        }
    }
    Ok(())
}

/// The fields the body of a `PATCH` or a `PUT` sets, their values nothing:
/// none of a body that does not read, whose refusal is its own.
#[cold]
#[inline(never)]
pub(crate) fn fields_set(req: &Request) -> Result<Vec<(String, Expr)>> {
    let _own = fennec_core::engine::Values::budget(crate::MAX_VALUES);
    let docs = reading(body_str(req).and_then(|b| json::parse_documents_json(b, &[])))?;
    let names = docs.into_iter().flatten().flatten().map(|(k, _)| k);
    Ok(names.map(|k| (k, Expr::Lit(Value::Null))).collect())
}

/// A text of the request's as it reads, `None` where it does not: what is
/// wrong in it is told by what the route read. But past the budget of values
/// its second reading has, where the names in it would go unasked, that is
/// the refusal.
fn reading<T>(read: Result<T>) -> Result<Option<T>> {
    match read {
        Ok(t) => Ok(Some(t)),
        Err(e) if past_values(&e) => Err(e),
        Err(_) => Ok(None),
    }
}

/// A clause's text read for the names in it, each asked of [`fields_read`]'s
/// `shows`, with its collection's place.
struct Names<'a>(&'a dyn Fn(usize, &str) -> Result<()>);

impl Names<'_> {
    /// `a,b`; `*` is every field the token is shown.
    fn list(&self, at: usize, raw: &str) -> Result<()> {
        (raw.split(',').map(str::trim))
            .filter(|n| !n.is_empty() && *n != "*")
            .try_for_each(|n| (self.0)(at, n))
    }

    /// A list of names, or FennecQL's where the route reads it so: a call in
    /// it, or an item given a name.
    fn select(&self, at: usize, raw: &str) -> Result<()> {
        if !raw.contains('(') && !raw.contains(" as ") {
            return self.list(at, raw);
        }
        let Some(l) = reading(fennec_ql::parse_select_list(raw))? else {
            return Ok(());
        };
        let marks: Vec<String> = l.marks.iter().map(|m| m.label()).collect();
        let made: HashSet<&str> = (l.computed.iter().map(|c| c.name.as_str()))
            .chain(marks.iter().map(String::as_str))
            .collect();
        (l.project.iter().flatten())
            .filter(|n| !made.contains(n.as_str()))
            .try_for_each(|n| (self.0)(at, n))?;
        l.marks.iter().try_for_each(|m| (self.0)(at, &m.field))?;
        (l.aggregate.iter().chain(&l.computed)).try_for_each(|c| self.each(at, &c.expr))
    }

    /// `year.desc,name.tr`: each key's field, or the one its path reads,
    /// before its modifiers. A call is a column of the list, and so is a name
    /// `column` says.
    fn order(&self, at: usize, raw: &str, column: &dyn Fn(&str) -> bool) -> Result<()> {
        for key in raw.split(',').map(str::trim) {
            let mut name = key;
            while let Some((n, w)) = name.rsplit_once('.') {
                if !matches!(w, "asc" | "desc") && Collation::named(w).is_none() {
                    break;
                }
                name = n;
            }
            if !name.is_empty() && !name.contains('(') && !column(name) {
                (self.0)(at, name)?;
            }
        }
        Ok(())
    }

    fn group(&self, at: usize, raw: &str) -> Result<()> {
        let keys = reading(fennec_ql::parse_group_list(raw))?.unwrap_or_default();
        keys.iter().try_for_each(|e| self.each(at, e))
    }

    /// A `where=`, its inner `get`s' fields left to the rules, which the
    /// route asks nothing of.
    fn condition(&self, at: usize, raw: &str) -> Result<()> {
        // Of any collection: the text names its fields alone.
        match reading(fennec_ql::parse_one(&format!("get t where {raw}")))? {
            Some(Statement::Select(Select {
                filter: Some(e), ..
            })) => self.each(at, &e),
            _ => Ok(()),
        }
    }

    fn each(&self, at: usize, e: &Expr) -> Result<()> {
        read_by(e, false).iter().try_for_each(|f| (self.0)(at, f))
    }
}

// ----------------------------------------------------------- raw query

/// A `POST /query` body read ([`parse_query`]): its statement and its
/// parameters, and what [`exactly`] reads them again as written by.
pub struct Query {
    pub stmt: Arc<Statement>,
    pub params: Vec<Value>,
    seen: Seen,
}

/// What a body's first read was told and found: its text, the places of its
/// parameters it read as written at once -- the hint the text's last request
/// left ([`Cached::hint`]) -- and, for a text too long to keep, where its
/// documents give a field a list of numbers ([`fennec_ql::Listing`]).
#[derive(Default)]
struct Seen {
    text: String,
    hash: Option<u64>,
    hint: Option<Arc<[usize]>>,
    /// The text read as written, where its shard kept it ([`Cached::exact`]).
    exact: Option<Arc<Statement>>,
    /// Boxed: a line of a `/batch` holds one of these, and no short text a
    /// listing.
    listing: Option<Box<fennec_ql::Listing>>,
    said: Said,
}

/// What a text says that its request is held to before it runs, worked out as
/// the text is parsed, and once where it is kept: walked again each time, it
/// was 2% of a `set` by id. Each of a `/batch`'s lines holds one.
#[derive(Clone, Copy, Default)]
struct Said {
    /// The places it names of the list it is sent with.
    named: Params,
    /// What it compares, which its kinds are then asked of.
    compares: Compares,
}

impl Query {
    /// What its text compares, which its kinds are then asked of
    /// (`Database::kinds_settled`).
    pub fn compares(&self) -> Compares {
        self.seen.said.compares
    }

    /// Whether its list holds a value for each place its text names and none
    /// besides: what `/query`'s is asked ([`alone`]) and a `/batch`'s lines
    /// before the first runs, and all that nearly every request pays.
    #[inline]
    pub fn counted(&self) -> bool {
        self.seen.said.named.all(self.params.len())
    }
}

/// Which line of a `/batch`, from 0, is refused for its list, where one is not
/// [`Query::counted`], and why: it misses a value its text names, or holds one
/// nothing names (`fennec_ql::unnamed`), which `replicas`, a batch a replica
/// sent, is not asked. `None` where the batch runs.
#[cold]
#[inline(never)]
pub fn miscounted(body: &str, lines: &[Query], replicas: bool) -> Option<(usize, Error)> {
    let missing = |(at, q): (usize, &Query)| {
        let found = q.seen.said.named.found(q.params.len());
        found.err().map(|e| (at, e))
    };
    if let Some(refused) = lines.iter().enumerate().find_map(missing) {
        return Some(refused);
    }
    if replicas {
        return None;
    }
    let held: Vec<fennec_ql::Line<'_>> = (lines.iter())
        .map(|q| fennec_ql::Line {
            text: &q.seen.text,
            stmt: &q.stmt,
            named: q.seen.said.named,
            params: &q.params,
        })
        .collect();
    // As [`parse_batch`] takes them, each with its place in the body: split
    // again for a list to be read as written, or a refusal, and no other.
    let bodies = std::cell::LazyCell::new(|| {
        let lines = body.lines().enumerate();
        let held = lines.filter(|(_, l)| !l.trim().is_empty());
        held.collect::<Vec<(usize, &str)>>()
    });
    // A line's list as written, a moment beside the one the request keeps, so
    // into a budget of values of its own; one past that is told from another
    // by its `f32`s.
    let written = |at: usize| {
        let _own = fennec_core::engine::Values::budget(crate::MAX_VALUES);
        let (_, line) = bodies.get(at)?;
        listed_params(&mut json::parse_object_listing_exact(line, "params").ok()?).ok()?
    };
    let (at, i) = fennec_ql::unnamed(&held, &written)?;
    let l = held.get(at)?;
    let why = fennec_core::query::spare(l.params.len(), i, std::slice::from_ref(l.stmt), true);
    // Told by the line of the body, from 1, as one that does not parse is.
    let line = bodies.get(at).map_or(at, |(n, _)| *n);
    let why = format!("batch line {}: {why}", line.saturating_add(1));
    Some((at, Error::Query(why)))
}

/// Whether a clause of FennecQL may compare: a list of names alone, `n,s` or
/// `a.b`, does not, whatever words they are, as an operator stands apart from
/// what it compares or is no letter.
pub fn compares(text: &str) -> bool {
    !(text.bytes()).all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b','))
}

/// Whether `stmt` may compare something a REST request says in FennecQL
/// ([`holds_text`]), or `POST /<name>/near` in its body, which its statement
/// alone tells. `?n=lt.5` reads its value by the field's type, and refuses
/// another there.
#[inline]
pub fn routed_compares(req: &Request, stmt: &Statement) -> Compares {
    match matches!(stmt, Statement::Select(s) if s.near.is_some())
        || req.query.iter().any(|(k, v)| holds_text(k) && compares(v))
    {
        true => Compares::ASKED,
        false => Compares::default(),
    }
}

/// Whether the parameter `k` is one FennecQL's parser reads, a `where=` or a
/// list, the query's or a `lookup` level's (`lines.where`), told by how it
/// ends. A filter's value is looked over only where its field ends so too:
/// all of them were half of what a read of a row by its id was asked here.
#[inline]
fn holds_text(k: &str) -> bool {
    k.len() > 4 && TEXTS.iter().any(|t| k.ends_with(t))
}

/// The clauses of a query string that are FennecQL: each one that hands its
/// value to `fennec_ql` is here.
const TEXTS: [&str; 4] = ["where", "select", "group", "facet"];

/// The body of `POST /query`: `{"query": "...", "params": [...]}`, `sql`
/// taken for `query`, and nothing beside them: an option it does not know --
/// a `require`, a `dry_run`, an `idempotency_key` -- would be a write made
/// without it ([`one_text`]).
///
/// The REST surface is derived from the schema and is deliberately narrow
/// (no DDL, no `or` groups). Raw input lifts that wall: so the query builder
/// in the browser can hand the same text to wasm and to this endpoint alike
/// -- one piece of query code, two transports.
///
/// The text's parsed statement is looked up once the parameters are
/// reached -- after the text, as clients write it -- and the places its last
/// request read again as written ([`exactly`]) are read so at once: a page
/// of 1 000 rows each a parameter a field, `[float]`s among them, was read
/// twice over, 20% more than the quick read alone. A body naming its
/// parameters first is read the quick way, as before.
pub fn parse_query(body: &str) -> Result<Query> {
    let mut found: Option<Found> = None;
    let mut obj = json::parse_object_listing_at(body, "params", &mut |before| {
        let at = text_at(before)?;
        let Value::Text(sql) = &before[at].1 else {
            return None;
        };
        let f = Found::of(sql);
        let hint = f.hint();
        found = Some(f);
        hint
    })?;
    let mut at = text_at(&obj);
    let params = listed_params(&mut obj)?;
    // The members read are the text and the parameters: a body holding
    // more than those is looked over for what else it says only then.
    if obj.len() != usize::from(at.is_some()) + usize::from(params.is_some()) {
        at = one_text(&obj)?;
    }
    let params = params.unwrap_or_default();
    // Taken, not cloned: the text and the parameters are the body's alone.
    let sql = match at.map(|a| &mut obj[a].1) {
        Some(Value::Text(s)) => std::mem::take(s),
        Some(_) => return Err(Error::Query("`query` must be text".into())),
        None => return Err(Error::Query("`query` is required".into())),
    };
    crate::timing::lap(crate::timing::Phase::Json);
    // Whether the shard was asked already, and had nothing.
    let looked = found.is_some();
    let mut seen = Seen {
        hash: found.as_ref().map(|f| f.hash),
        ..Seen::default()
    };
    let hit = found.and_then(|f| f.hit);
    let kept = match hit {
        Some(Hit {
            stmt: Some(stmt),
            exact,
            hint,
            said,
        }) => {
            seen.hint = hint;
            seen.exact = exact;
            seen.said = said;
            Some(stmt)
        }
        // A long text's hint alone, or nothing.
        hit => {
            seen.hint = hit.and_then(|h| h.hint);
            None
        }
    };
    let stmt = match kept {
        Some(stmt) => Ok(stmt),
        None if sql.len() > PARSED_LONGEST => {
            crate::timing::parsed();
            fennec_ql::parse_one_listing(&sql)
                .map(|(stmt, listing)| {
                    seen.said = Said {
                        named: listing.named,
                        compares: Compares::once(&stmt),
                    };
                    seen.listing = Some(Box::new(listing));
                    Arc::new(stmt)
                })
                .map_err(unparsed)
        }
        // Not looked up yet -- a body of no parameters, or naming them
        // first -- or looked up and not found.
        None => {
            let hash = *seen.hash.get_or_insert_with(|| hash_of(&sql));
            match (!looked).then(|| cached(&sql, hash)).flatten() {
                Some(Hit {
                    stmt: Some(stmt),
                    exact,
                    said,
                    ..
                }) => {
                    seen.exact = exact;
                    seen.said = said;
                    Ok(stmt)
                }
                _ => parsed_by(&sql, hash).map(|(stmt, said)| {
                    seen.said = said;
                    stmt
                }),
            }
        }
    };
    // What the request is counted as, rather than its JSON (`statements`):
    // a call by its name alone, `call transfer $1`, however its arguments
    // were written -- the call is the unit an operator tunes, and the
    // shape `POST /_call/<name>` is counted as.
    match stmt.as_deref() {
        Ok(Statement::Call(c)) => crate::statements::call(&c.name),
        _ => crate::statements::text(&sql),
    }
    let stmt = stmt?;
    crate::timing::lap(crate::timing::Phase::Cache);
    seen.text = sql;
    Ok(Query { stmt, params, seen })
}

/// The member holding a body's text: `query`, or else `sql`.
fn text_at(members: &[(String, Value)]) -> Option<usize> {
    let at = |name: &str| members.iter().position(|(k, _)| k == name);
    at("query").or_else(|| at("sql"))
}

/// The place of the text in a body that holds more than a text and its
/// parameters: beside its other name, `null` or empty there, as a client
/// that writes out both sends it. The refusal of a member no statement
/// reads, naming it, or of both names given, of which the `query` ran and
/// the `sql` was passed over, whichever came first.
#[cold]
#[inline(never)]
fn one_text(members: &[(String, Value)]) -> Result<Option<usize>> {
    let unread = (members.iter()).find(|(k, _)| !matches!(k.as_str(), "query" | "sql" | "params"));
    if let Some((name, _)) = unread {
        return Err(Error::Query(format!(
            "a body holds {}, not `{name}`",
            together(&["query", "params"])
        )));
    }
    let said = |(k, v): &(String, Value)| {
        let nothing = matches!(v, Value::Null) || matches!(v, Value::Text(t) if t.is_empty());
        k != "params" && !nothing
    };
    let at = members.iter().position(said);
    match members.iter().rposition(said) == at {
        true => Ok(at),
        false => Err(Error::Query(
            "a body names its statement once: `query` or `sql`".into(),
        )),
    }
}

/// A body's parameters, taken out of its members where it names them: a
/// list whose elements keep their types, as the browser module reads its
/// parameters -- a vector parameter is an array inside it, `[[..]]` -- or
/// `null` for none, or `{}`, which Lua's and R's JSON write for a list of
/// nothing. Anything else is refused, in the words an agent's tool
/// refuses it by: an object, read as the one parameter, made `owner != $1`
/// true of every row.
fn listed_params(members: &mut [(String, Value)]) -> Result<Option<Vec<Value>>> {
    match members
        .iter_mut()
        .find(|(k, _)| k == "params")
        .map(|(_, v)| v)
    {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Vec::new())),
        Some(Value::Object(none)) if none.is_empty() => Ok(Some(Vec::new())),
        Some(Value::List(items)) => Ok(Some(std::mem::take(items))),
        Some(_) => Err(Error::Query(json::PARAMS_LIST.into())),
    }
}

/// What the parse cache holds of a body's text, found as its parameters
/// are reached ([`parse_query`]): its hash, its statement where kept, and
/// the hint its last request left.
struct Found {
    hash: u64,
    hit: Option<Hit>,
}

impl Found {
    fn of(text: &str) -> Found {
        let hash = hash_of(text);
        let hit = match text.len() > PARSED_LONGEST {
            // A long text's hint alone: its statement is not kept.
            true => long_hint(hash).map(|hint| Hit {
                stmt: None,
                exact: None,
                hint: Some(hint),
                said: Said::default(),
            }),
            false => cached(text, hash),
        };
        Found { hash, hit }
    }

    fn hint(&self) -> Option<Arc<[usize]>> {
        self.hit.as_ref().and_then(|h| h.hint.clone())
    }
}

/// What a shard keeps of a text, as a request takes it.
struct Hit {
    stmt: Option<Arc<Statement>>,
    exact: Option<Arc<Statement>>,
    hint: Option<Arc<[usize]>>,
    said: Said,
}

/// A text sent alone with its list ([`alone`]).
pub struct Alone {
    pub stmt: Arc<Statement>,
    pub params: Vec<Value>,
    /// [`Query::compares`].
    pub compares: Compares,
}

/// A `POST /query` body, or the one MCP's tools make of theirs, read as a
/// json field needs it ([`exactly`]), its list the text's own, a value for
/// each place it names and none besides (`fennec_ql::held`) -- or, `replicas`,
/// where it is a write a replica queued, asked only of a list that does not
/// fit, none missing.
#[inline]
pub fn alone(
    db: &std::sync::RwLock<Database>,
    body: &str,
    replicas: impl FnOnce() -> bool,
) -> Result<Alone> {
    let q = parse_query(body)?;
    if !q.counted() {
        own_list(&q, replicas())?;
    }
    let compares = q.compares();
    let (stmt, params) = exactly(db, body, q)?;
    Ok(Alone {
        stmt,
        params,
        compares,
    })
}

/// [`alone`]'s list where it is not a value for each place and none besides.
#[cold]
#[inline(never)]
fn own_list(q: &Query, replicas: bool) -> Result<()> {
    let named = q.seen.said.named;
    match replicas {
        true => named.found(q.params.len()),
        false => fennec_ql::held(
            &q.seen.text,
            std::slice::from_ref(&*q.stmt),
            named,
            &q.params,
        ),
    }
}

/// The statement and parameters of a `POST /query` body as a json field
/// needs them: a list of numbers it is handed, or a path is compared with,
/// read again as written, from the statement's text or the parameters'
/// JSON -- read the quick way, into a vector's `f32`s, the field refuses it
/// (`Database::exactly`). A statement with no such list, and parameters
/// holding none, are handed back as they came, the database not looked at,
/// unless the first read took a hint, which is looked at each time.
pub fn exactly(
    db: &std::sync::RwLock<Database>,
    body: &str,
    q: Query,
) -> Result<(Arc<Statement>, Vec<Value>)> {
    let Query { stmt, params, seen } = q;
    if !vectored(&stmt, &params) && seen.hint.is_none() {
        return Ok((stmt, params));
    }
    let g = db.read().unwrap_or_else(|e| e.into_inner());
    exactly_in(&g, body, stmt, params, seen)
}

/// [`exactly`] for each line of a `POST /batch` body, the database looked
/// at once.
pub fn exactly_batch(
    db: &std::sync::RwLock<Database>,
    body: &str,
    stmts: Vec<Query>,
) -> Result<Vec<(Statement, Vec<Value>)>> {
    if !stmts
        .iter()
        .any(|q| vectored(&q.stmt, &q.params) || q.seen.hint.is_some())
    {
        return Ok(stmts
            .into_iter()
            .map(|q| (Arc::unwrap_or_clone(q.stmt), q.params))
            .collect());
    }
    let g = db.read().unwrap_or_else(|e| e.into_inner());
    let lines = body.lines().filter(|l| !l.trim().is_empty());
    let mut out = Vec::with_capacity(stmts.len());
    for (line, q) in lines.zip(stmts) {
        let (stmt, params) = exactly_in(&g, line, q.stmt, q.params, q.seen)?;
        out.push((Arc::unwrap_or_clone(stmt), params));
    }
    Ok(out)
}

/// The body of `POST /_call/<name>`: `{"params": {...}}`, or none for a
/// statement of no arguments, as the `call <name> $1` it stands for -- its
/// arguments the one parameter, an object of them by name. No FennecQL is
/// parsed: the name is the path's, the engine matches the arguments to the
/// signature, and the shape counted is the name's
/// ([`crate::statements::call`]). A name no statement may have
/// ([`fennec_core::named::valid_name`]) is the 404 a missing one is, in the
/// same words, and noted as nothing.
pub fn parse_call(name: &str, body: &str) -> Result<(Arc<Statement>, Vec<Value>)> {
    if !fennec_core::named::valid_name(name) {
        return Err(Error::NotFound(format!("statement `{name}`")));
    }
    crate::statements::call(name);
    let params = call_params(body, false)?;
    crate::timing::lap(crate::timing::Phase::Json);
    let args = match params.is_empty() {
        true => fennec_core::named::Args::None,
        false => fennec_core::named::Args::Param(0),
    };
    let call = fennec_core::named::Call {
        name: name.to_string(),
        args,
        claims: None,
    };
    Ok((Arc::new(Statement::Call(Box::new(call))), params))
}

/// A call's body read into its one parameter, `exact` reading a list of
/// numbers as written rather than as a vector's `f32`s ([`exactly_call`]).
/// `params` alone: anything beside it is refused, never ignored -- an `as`
/// a caller meant for its claims, run without them, would be a call it did
/// not make.
fn call_params(body: &str, exact: bool) -> Result<Vec<Value>> {
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    let members = match exact {
        false => json::parse_object(body)?,
        true => json::parse_object_listing_exact(body, "params")?,
    };
    let mut params = Vec::new();
    for (k, v) in members {
        match (k.as_str(), v) {
            ("params", Value::Null) => {}
            // As PHP's JSON writes an object of nothing.
            ("params", Value::List(none)) if none.is_empty() => {}
            ("params", v @ Value::Object(_)) => params.push(v),
            ("params", _) => {
                return Err(Error::Query(
                    "`params` is an object: each argument by its name".into(),
                ))
            }
            (other, _) => {
                return Err(Error::Query(format!(
                    "a call's body holds `params` alone, not `{other}`"
                )))
            }
        }
    }
    Ok(params)
}

/// [`exactly`] for a call's body: where an argument of a type keeping a
/// list of numbers as written is handed one, the body read again so.
pub fn exactly_call(
    db: &std::sync::RwLock<Database>,
    body: &str,
    stmt: Arc<Statement>,
    params: Vec<Value>,
) -> Result<(Arc<Statement>, Vec<Value>)> {
    if !vectored(&stmt, &params) {
        return Ok((stmt, params));
    }
    let need = db.read().unwrap_or_else(|e| e.into_inner()).exactly(&stmt);
    match need.params.is_empty() {
        true => Ok((stmt, params)),
        false => Ok((stmt, call_params(body, true)?)),
    }
}

/// Parameters about to be read again as written, in their places: what
/// their first reading charged the request's budget of values given back
/// first -- each one, and what it holds ([`json::charged`]) -- so that each
/// counts once, as the one reading a warm request makes of it does, and
/// what a request may read is its own, not the parse cache's hint's. Both
/// readings are held a moment as the second is made: a quick reading's
/// vector, an eighth of the values the second makes of it.
fn read_again<'a>(first: impl IntoIterator<Item = &'a Value>) {
    let n = (first.into_iter()).fold(0u64, |n, v| {
        n.saturating_add(1).saturating_add(json::charged(v))
    });
    fennec_core::engine::give_back(n);
}

/// Whether a list of numbers is among a statement's literals or its
/// parameters: where none is, no json field is handed a vector.
fn vectored(stmt: &Statement, params: &[Value]) -> bool {
    stmt.reads_vectors() || params.iter().any(fennec_core::query::holds_vector)
}

/// [`exactly`] over a statement and parameters as the first read made
/// them, `seen` what it was told and found.
///
/// The hint: each place the first read took as written must be one the
/// statement still names (`Database::exactly`, before `settle`), or the
/// parameters are read the quick way again and the hint dropped -- the
/// schema changed, or a long text's hash met another's. Every place it names
/// is read as written either way, at once or again ([`Exactly::settle`]
/// drops a value holding no vector, which is what a value read as written
/// is), so no answer depends on it. The places read as written are the
/// next request's hint, kept only where they changed: a statement whose
/// hint holds takes no lock for it.
fn exactly_in(
    db: &Database,
    body: &str,
    stmt: Arc<Statement>,
    mut params: Vec<Value>,
    mut seen: Seen,
) -> Result<(Arc<Statement>, Vec<Value>)> {
    let mut need = db.exactly(&stmt);
    let held = seen.hint.take();
    let mut hint = held.as_deref();
    if hint.is_some_and(|h| !h.iter().all(|i| need.params.binary_search(i).is_ok())) {
        // Read again in their place, counted once ([`read_again`]).
        read_again(&params);
        params =
            listed_params(&mut json::parse_object_listing(body, "params")?)?.unwrap_or_default();
        hint = None;
    }
    // A list of numbers alone given one read as written at once, its
    // `f32`s the integers written: the vector the quick read made of it,
    // as with no hint (`Exactly::settle` keeps that one), so the value is
    // the same either way, and every use of it -- `v = $1` beside `xs: $1`
    // -- answers alike. One holding another number is read as written
    // either way. The value asked first: a list of decimals, the one a hint
    // reads at once, leaves at its first number. Its place looked up first,
    // a page of 1 000 rows a `[float]` parameter each (`number_lists
    // params`) took 0.36% more instructions for it.
    for &i in hint.unwrap_or_default() {
        if let Some(v) = params.get(i).and_then(fennec_core::value::whole_vector) {
            if need.lists.binary_search(&i).is_ok() {
                params[i] = Value::Vector(v);
            }
        }
    }
    need.settle(&params);
    let stmt = match need.text {
        true => exact_text(stmt, &mut seen)?,
        false => stmt,
    };
    // Those parameters alone read again as written: the rest of the body
    // is stepped over, an embedding beside them unread.
    if !need.params.is_empty() {
        read_again(need.params.iter().filter_map(|&i| params.get(i)));
        for (i, v) in json::exact_params(body, Some("params"), &need.params)? {
            if let Some(p) = params.get_mut(i) {
                *p = v;
            }
        }
    }
    // A place the hint read as written holds no vector, and is read again
    // never: the hint is the next request's as it stands unless one was
    // read again, or it was dropped.
    if !need.params.is_empty() || hint.is_none() != held.is_none() {
        remember(&seen, merged(hint.unwrap_or_default(), &need.params));
    }
    Ok((stmt, params))
}

/// The statement of `seen`'s text read as written ([`fennec_ql::parse_exact`]):
/// a text too long to keep has its documents' lists put in their places as
/// they were written, kept from its one read, where they are every list it
/// holds ([`fennec_ql::read_listed`]); a kept text's is kept beside it,
/// read once.
fn exact_text(stmt: Arc<Statement>, seen: &mut Seen) -> Result<Arc<Statement>> {
    let Some(mut listing) = seen.listing.take() else {
        return match seen.exact.take() {
            Some(exact) => Ok(exact),
            None => exact_kept(&seen.text, seen.hash),
        };
    };
    let mut stmt = stmt;
    // A long text's statement is no shard's: this request's alone.
    if let Some(s) = Arc::get_mut(&mut stmt) {
        if fennec_ql::read_listed(s, &mut listing) {
            return Ok(stmt);
        }
    }
    parse_exact_one(&seen.text).map(Arc::new)
}

fn parse_exact_one(text: &str) -> Result<Statement> {
    fennec_ql::parse_exact(text)
        .and_then(|mut s| match s.len() {
            1 => Ok(s.remove(0)),
            n => Err(Error::Query(format!(
                "expected a single statement, found {n}"
            ))),
        })
        .map_err(unparsed)
}

/// Two lists of places ascending, as one; `None` where both are empty.
fn merged(a: &[usize], b: &[usize]) -> Option<Arc<[usize]>> {
    if b.is_empty() {
        return (!a.is_empty()).then(|| a.into());
    }
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let x = match (a.get(i), b.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                j += 1;
                i += 1;
                x
            }
            (Some(&x), Some(&y)) if x < y => {
                i += 1;
                x
            }
            (Some(&x), None) => {
                i += 1;
                x
            }
            (_, Some(&y)) => {
                j += 1;
                y
            }
            (None, None) => break,
        };
        out.push(x);
    }
    Some(out.into())
}

/// Shards of the statements parsed, by their text's hash: a client sends
/// one text again and again with other parameters, and parsing it was half
/// of what `POST /query` cost for a row by id. A shard a mutex, so the
/// connections' threads do not queue on one; full, a shard forgets every
/// statement it held, and a text of literals, never sent twice, costs a
/// lookup and an insert.
const PARSED_SHARDS: usize = 16;
const PARSED_PER_SHARD: usize = 64;
/// A text longer than this is parsed each time: that long, it holds its
/// literals -- a vector's alone is kilobytes -- and would fill a shard with
/// statements no one asks for again.
const PARSED_LONGEST: usize = 1024;

/// A statement parsed, as its text's shard keeps it.
struct Cached {
    text: Box<str>,
    stmt: Arc<Statement>,
    /// The text read as written, once a request of it needed that
    /// (`Database::exactly`): what the text says alone, so the same tree
    /// each time, where it was parsed again each request.
    exact: Option<Arc<Statement>>,
    /// The places of its parameters its last request read as written,
    /// ascending: its next request reads them so at once ([`exactly_in`]).
    hint: Option<Arc<[usize]>>,
    said: Said,
}

type Parsed = std::sync::Mutex<Option<std::collections::HashMap<u64, Cached>>>;
static PARSED: [Parsed; PARSED_SHARDS] = [const { std::sync::Mutex::new(None) }; PARSED_SHARDS];

/// The hints of texts too long to keep, by their hash alone, as [`PARSED`]
/// keeps its texts': a page of rows a parameter a field is one long text
/// sent again and again. A hint read for another text changes no answer
/// ([`exactly_in`]) and is put right by the request that read it.
type Hints = std::sync::Mutex<Option<Hinted>>;
static HINTS: [Hints; PARSED_SHARDS] = [const { std::sync::Mutex::new(None) }; PARSED_SHARDS];

/// The most places a hint holds: a text naming more for its lists keeps
/// none, and each request of it reads them a second time, as one with no
/// hint does. A place is 8 bytes and a long text's places are bounded by
/// its body alone, 64 MiB: `put t [{xs: $1}, ..., {xs: $3000000}]` would
/// have kept 24 MB a text, and a shard's 64 texts 1.5 GB. 4 096 places --
/// a page of 1 000 rows of four lists each -- are 32 KB.
const HINT_PLACES: usize = 4096;
/// The most places a shard of [`HINTS`] keeps, all its texts' together:
/// past it the shard forgets them, as it does past its 64 texts. 128 KB a
/// shard, 2 MB for the 16.
const HINT_BUDGET: usize = 16_384;

/// A shard of [`HINTS`]: its texts' hints by hash, and how many places
/// they hold together.
#[derive(Default)]
struct Hinted {
    map: std::collections::HashMap<u64, Arc<[usize]>>,
    places: usize,
}

impl Hinted {
    /// `next` as the hint of the text hashed `hash`, or none: the shard
    /// forgets every hint first where it holds 64 texts or `next` would
    /// take it past [`HINT_BUDGET`].
    fn keep(&mut self, hash: u64, next: Option<Arc<[usize]>>) {
        if let Some(old) = self.map.remove(&hash) {
            self.places -= old.len();
        }
        let Some(h) = next else {
            return;
        };
        if self.map.len() >= PARSED_PER_SHARD || self.places + h.len() > HINT_BUDGET {
            self.map.clear();
            self.places = 0;
        }
        self.places += h.len();
        self.map.insert(hash, h);
    }
}

fn hash_of(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

fn shard_of(hash: u64) -> usize {
    (hash % PARSED_SHARDS as u64) as usize
}

/// The statement kept for `text`, the text read as written where it is
/// kept too, and its hint.
fn cached(text: &str, hash: u64) -> Option<Hit> {
    PARSED[shard_of(hash)]
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&hash))
        .filter(|c| &*c.text == text)
        .map(|c| Hit {
            stmt: Some(Arc::clone(&c.stmt)),
            exact: c.exact.clone(),
            hint: c.hint.clone(),
            said: c.said,
        })
}

fn long_hint(hash: u64) -> Option<Arc<[usize]>> {
    HINTS[shard_of(hash)]
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.map.get(&hash).cloned())
}

/// `next` kept as the hint of `seen`'s text: on its shard's statement, or
/// for a long text by its hash. A hint of more than [`HINT_PLACES`] places
/// is none.
fn remember(seen: &Seen, next: Option<Arc<[usize]>>) {
    let next = next.filter(|h| h.len() <= HINT_PLACES);
    let hash = seen.hash.unwrap_or_else(|| hash_of(&seen.text));
    if seen.text.len() > PARSED_LONGEST {
        HINTS[shard_of(hash)]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Default::default)
            .keep(hash, next);
        return;
    }
    let mut shard = PARSED[shard_of(hash)]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(c) = shard
        .as_mut()
        .and_then(|m| m.get_mut(&hash))
        .filter(|c| *c.text == *seen.text)
    {
        c.hint = next;
    }
}

/// The statement `text` reads as written: kept beside its quick one, read
/// once, where the text is kept.
fn exact_kept(text: &str, hash: Option<u64>) -> Result<Arc<Statement>> {
    if text.len() > PARSED_LONGEST {
        return parse_exact_one(text).map(Arc::new);
    }
    let hash = hash.unwrap_or_else(|| hash_of(text));
    let shard = &PARSED[shard_of(hash)];
    let kept = shard
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&hash))
        .filter(|c| &*c.text == text)
        .and_then(|c| c.exact.clone());
    if let Some(stmt) = kept {
        return Ok(stmt);
    }
    let stmt = Arc::new(parse_exact_one(text)?);
    if let Some(c) = shard
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|m| m.get_mut(&hash))
        .filter(|c| &*c.text == text)
    {
        c.exact = Some(Arc::clone(&stmt));
    }
    Ok(stmt)
}

/// `text` parsed as one statement, from the shards when it was before. A
/// parse reads the text alone, so the statement is the same one each time.
pub(crate) fn parsed(text: &str) -> Result<Arc<Statement>> {
    if text.len() > PARSED_LONGEST {
        return parse_text(text);
    }
    let hash = hash_of(text);
    match cached(text, hash).and_then(|hit| hit.stmt) {
        Some(stmt) => Ok(stmt),
        None => parsed_by(text, hash).map(|(stmt, _)| stmt),
    }
}

fn parse_text(text: &str) -> Result<Arc<Statement>> {
    crate::timing::parsed();
    fennec_ql::parse_one(text).map(Arc::new).map_err(unparsed)
}

/// [`parsed`], `text` -- of a kept length -- found in no shard: parsed, and
/// kept.
fn parsed_by(text: &str, hash: u64) -> Result<(Arc<Statement>, Said)> {
    crate::timing::parsed();
    let (stmt, named) = fennec_ql::parse_one_naming(text).map_err(unparsed)?;
    let stmt = Arc::new(stmt);
    let said = Said {
        named,
        compares: Compares::kept(std::slice::from_ref(&*stmt)),
    };
    let mut shard = PARSED[shard_of(hash)]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let map = shard.get_or_insert_with(Default::default);
    if map.len() >= PARSED_PER_SHARD {
        map.clear();
    }
    map.insert(
        hash,
        Cached {
            text: text.into(),
            stmt: Arc::clone(&stmt),
            exact: None,
            hint: None,
            said,
        },
    );
    Ok((stmt, said))
}

/// The body of `POST /batch`: **one per line**, each a `POST /query` body
/// (NDJSON).
///
/// ```text
/// {"query":"put tasks {title: $1}","params":["a"]}
/// {"query":"set tasks {status: $1} where id = $2","params":["open", 7]}
/// ```
///
/// Why NDJSON: fennecdb's JSON parser does not accept nested objects
/// (deliberately -- see Limits), so `{"statements":[{...}]}` could not be
/// parsed anyway. Rather than writing a second parser, the boundary is put
/// at the end of the line: every line is *exactly* the body of the single
/// query endpoint and goes down that same path. Escaping rules mean no JSON
/// encoder can write a bare `\n` into the body, so the split is unambiguous.
///
/// **It is one block.** The statements run in order, under a single write
/// lock, and their writes land as one record or not at all: the first error
/// puts back what the ones before it did, and the response says so
/// (`completed` is 0). One round trip instead of N, no other writer
/// slipping in between, and nothing half done. A schema change is put back
/// as a write is (`Statement::fits_block`); a `compact` cannot be, so a
/// batch holding one runs each statement on its own: it stops at the first
/// error, and `completed` says how many were applied.
pub fn parse_batch(body: &str) -> Result<Vec<Query>> {
    let mut out = Vec::new();
    for (i, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let q = parse_query(line).map_err(|e| {
            // The parse's own words: `{e}` said their kind again,
            // `query error: query error: position 11: ...`. Past the
            // budget of values, the line after them, which a 413 is told
            // by the beginning of.
            let why = match e {
                Error::Query(m) if past_values_in(&m) => {
                    return Error::Query(format!("{m} (batch line {})", i + 1))
                }
                Error::Query(m) => m,
                e => e.to_string(),
            };
            Error::Query(format!("batch line {}: {why}", i + 1))
        })?;
        out.push(q);
    }
    if out.is_empty() {
        return Err(Error::Query("empty batch".into()));
    }
    Ok(out)
}

/// A single item of the batch response, `false` where `out` passed
/// `most` bytes in its rows ([`json::rows_array_within`]).
fn result_json(out: &mut String, resp: &Response2, most: usize) -> bool {
    match resp {
        Response2::Rows(rs) => {
            out.push_str("{\"rows\":");
            if !json::rows_array_within(out, rs, most) {
                return false;
            }
            json::facets_into(out, rs);
            out.push('}');
        }
        Response2::Affected(n) => out.push_str(&format!("{{\"affected\":{n}}}")),
        Response2::Ok(msg) => {
            out.push_str("{\"message\":");
            json::escape_into(out, msg);
            out.push('}');
        }
        Response2::Schemas(list) => {
            out.push_str("{\"collections\":");
            out.push_str(&schemas_json(list));
            out.push('}');
        }
    }
    true
}

/// `{"ok":N,"results":[...]}`, the lines `held` names -- a batch's reads
/// -- held to `most` bytes of it with its frame: refused past them as they
/// are written, never cut, `Err` naming the line whose rows passed them.
/// The other lines' bytes are left out of the count: a write's rows are
/// what it landed, answered whole as a lone write's are. One copy for
/// every caller, `held` called through its pointer once a line: generic,
/// each caller's copy grew `fennec-server` by some 700 bytes.
pub fn render_batch(
    results: &[Response2],
    version: &'static str,
    most: usize,
    held: &dyn Fn(usize) -> bool,
) -> std::result::Result<Response, usize> {
    let mut out = format!("{{\"ok\":{},\"results\":[", results.len());
    // The bytes of the lines not held, which the count leaves out, and the
    // last line held, which a frame past `most` is told at.
    let mut free = 0usize;
    let mut last = 0;
    for (i, r) in results.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let start = out.len();
        if !held(i) {
            result_json(&mut out, r, usize::MAX);
            free += out.len() - start;
            continue;
        }
        let room = most.saturating_add(free);
        if !result_json(&mut out, r, room) || out.len() > room {
            return Err(i);
        }
        last = i;
    }
    out.push_str("]}");
    if out.len() - free > most {
        return Err(last);
    }
    Ok(Response::json(200, out).versioned(version))
}

/// A read's answer past `most` bytes, `--http-max-answer-bytes`: 413,
/// naming the ceiling and how to ask for the rows in pages.
#[cold]
#[inline(never)]
pub fn past(most: usize) -> Response {
    crate::error_response(&json::past_answer(most))
}

/// A batch that stopped: we **have to say** what was applied -- nothing for
/// a block, the statements before the error otherwise. A silent error would
/// permanently separate the client's optimistic local state from the
/// server.
pub fn render_batch_error(e: &Error, completed: usize, version: &'static str) -> Response {
    render_batch_stop(stop_of(e), completed, completed, version)
}

/// Why a batch stopped: the status, the words, the reason a statement's
/// `require <n> else '<reason>'` gave where that refused it, and the
/// statement bound to the writes that refused it, named to the server's
/// token alone ([`bound_stop`]).
pub type Stop = (u16, String, Option<String>, Option<String>);

/// An engine error as the [`Stop`] it makes of a batch.
pub fn stop_of(e: &Error) -> Stop {
    (
        status_of(e),
        e.to_string(),
        e.reason().map(String::from),
        None,
    )
}

/// [`stop_of`], or where a statement bound to the write refused it --
/// `bound`, its name and the words its refusal is told after
/// (`Database::refused_by`), asked for the server's token alone -- the
/// engine's words after the binding's, and `binding` beside them, as
/// `/query` tells it (`docs/design/named-statements.md`, *When a binding
/// refuses*).
pub fn bound_stop(e: &Error, bound: Option<&(String, String)>) -> Stop {
    match bound {
        None => stop_of(e),
        Some((name, words)) => (
            status_of(e),
            format!("{words}{e}"),
            e.reason().map(String::from),
            Some(name.clone()),
        ),
    }
}

/// A batch stopped at statement `at` (from 0) with `status` and `why`: an
/// error, a write whose `require` was not met, or a write the data ceiling
/// refused. `completed` statements of it stay applied: none of a block.
/// `at` names the statement, since in a block the count is no longer where
/// it stopped; `reason`, beside it, what the statement said of its
/// `require`, which a caller tells refusals apart by where `at` moves with
/// every statement added in front.
pub fn render_batch_stop(
    (status, why, reason, binding): Stop,
    completed: usize,
    at: usize,
    version: &'static str,
) -> Response {
    let mut out = String::from("{\"error\":");
    json::escape_into(&mut out, &why);
    out.push_str(&format!(",\"completed\":{completed},\"at\":{at}"));
    reason_into(&mut out, reason.as_deref());
    if let Some(b) = binding {
        out.push_str(",\"binding\":");
        json::escape_into(&mut out, &b);
    }
    out.push('}');
    Response::json(status, out).versioned(version)
}

/// `,"reason":"..."` where a `require`'s `else` gave one: the statement's
/// own words, which a scoped token is told as any caller is -- it sent
/// them, and they name nothing of the rows.
pub fn reason_into(out: &mut String, reason: Option<&str>) {
    if let Some(r) = reason {
        out.push_str(",\"reason\":");
        json::escape_into(out, r);
    }
}

/// The JSON form of a raw query response: the shape follows the statement.
/// Its rows held to `most` bytes, `--http-max-answer-bytes` for a read's
/// and `usize::MAX` for a write's: refused past them as they are written,
/// never cut ([`past`]).
pub fn render_any(resp: &Response2, version: &'static str, most: usize) -> Response {
    match resp {
        Response2::Rows(rs) => match rows_body(rs, most) {
            Some(body) => Response::json(200, body),
            None => return past(most),
        },
        Response2::Affected(n) => Response::json(200, format!("{{\"affected\":{n}}}")),
        Response2::Ok(msg) => {
            let mut out = String::from("{\"message\":");
            json::escape_into(&mut out, msg);
            out.push('}');
            Response::json(200, out)
        }
        Response2::Schemas(list) => Response::json(200, schemas_json(list)),
    }
    .versioned(version)
}

// --------------------------------------------------------------- response

/// [`render_any`] of a REST route, by its shape: its rows held to `most`
/// bytes as there.
pub fn render(resp: &Response2, shape: &Shape, version: &'static str, most: usize) -> Response {
    match (shape, resp) {
        (Shape::Rows, Response2::Rows(rs)) => match rows_body(rs, most) {
            Some(body) => Response::json(200, body),
            None => past(most),
        },
        (Shape::Count, Response2::Rows(rs)) => {
            let n = rs
                .rows
                .first()
                .and_then(|r| r.values.first())
                .map(json::to_string)
                .unwrap_or_else(|| "0".into());
            let mut out = format!("{{\"count\":{n}");
            json::facets_into(&mut out, rs);
            out.push('}');
            Response::json(200, out)
        }
        (Shape::Affected(name, status), Response2::Affected(n)) => {
            Response::json(*status, format!("{{\"{name}\":{n}}}"))
        }
        (Shape::Written(status), Response2::Rows(rs)) => match rows_body(rs, most) {
            Some(body) => Response::json(*status, body),
            None => past(most),
        },
        (Shape::Info, Response2::Schemas(list)) => {
            let mut out = String::from("{\"fennecdb\":");
            json::escape_into(&mut out, version);
            out.push_str(",\"collections\":[");
            for (i, s) in list.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                json::escape_into(&mut out, &s.name);
            }
            out.push_str("]}");
            Response::json(200, out)
        }
        (Shape::Schemas, Response2::Schemas(list)) => Response::json(200, schemas_json(list)),
        // If the engine did not return what was expected, this is a programming bug.
        _ => Response::error(500, "unexpected response shape"),
    }
}

/// `fennec_core::query::Response` -- renamed so it does not clash with `http::Response`.
pub use fennec_core::query::Response as Response2;

/// The rows as a JSON array -- or, when the query asked for facets,
/// `{"rows": [...], "facets": {...}}`: the counts answer for the whole
/// set, so they go beside the rows rather than into one, and a query that
/// asks none keeps the bare array every client reads.
pub fn rows_json(rs: &ResultSet) -> String {
    rows_json_into(String::new(), rs)
}

/// [`rows_json`] as an answer's body, written into the connection's spare
/// buffer (`http::spare_body`), which goes back to it once the answer is
/// sent; `None` past `most` bytes ([`json::rows_array_within`]), what it
/// wrote let go of.
fn rows_body(rs: &ResultSet, most: usize) -> Option<Vec<u8>> {
    let mut out = String::from_utf8(crate::http::spare_body()).unwrap_or_default();
    out.clear();
    match push_rows_within(&mut out, rs, 0, most) && out.len() <= most {
        true => Some(out.into_bytes()),
        false => None,
    }
}

fn rows_json_into(mut out: String, rs: &ResultSet) -> String {
    out.clear();
    push_rows_json(&mut out, rs, 0);
    out
}

/// [`rows_json`] written after what `out` holds, with room for `after`
/// bytes more past the rows: a stream's change event writes its rows into
/// the event's text (`sse::change_event`). Inlined, so an answer's body is
/// written as it was.
#[inline(always)]
pub(crate) fn push_rows_json(out: &mut String, rs: &ResultSet, after: usize) {
    push_rows_within(out, rs, after, usize::MAX);
}

/// [`push_rows_json`] held to `most` bytes of `out`: `false` once its rows
/// passed them ([`json::rows_array_within`]), the facets left unwritten.
#[inline(always)]
fn push_rows_within(out: &mut String, rs: &ResultSet, after: usize, most: usize) -> bool {
    // Room for the rows as the first one goes: grown from nothing, the
    // answer to a read by id of a 1 KB record was copied eight times.
    let first: usize = rs.rows.first().map_or(0, |r| {
        r.values
            .iter()
            .zip(&rs.columns)
            .map(|(v, c)| {
                c.len()
                    + match v {
                        Value::Text(s) => s.len() + 8,
                        _ => 24,
                    }
            })
            .sum()
    });
    out.reserve((first * rs.rows.len()).min(1 << 20) + 16 + after);
    if rs.facets.is_empty() {
        return json::rows_array_within(out, rs, most);
    }
    out.push_str("{\"rows\":");
    if !json::rows_array_within(out, rs, most) {
        return false;
    }
    json::facets_into(out, rs);
    out.push('}');
    true
}

fn schemas_json(list: &[Schema]) -> String {
    let mut out = String::from("[");
    for (i, s) in list.iter().enumerate() {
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
            out.push_str(",\"index\":");
            match &f.index {
                IndexKind::None => out.push_str("null"),
                IndexKind::Hash { unique: false } => json::escape_into(&mut out, "hash"),
                IndexKind::Hash { unique: true } => json::escape_into(&mut out, "unique"),
                IndexKind::Sorted { ttl: None } => json::escape_into(&mut out, "sorted"),
                IndexKind::Sorted { ttl: Some(ms) } => json::escape_into(
                    &mut out,
                    &format!("ttl({})", fennec_core::schema::ttl_text(*ms)),
                ),
                IndexKind::Vector(spec) => json::escape_into(
                    &mut out,
                    &format!(
                        "hnsw({}, m={}, ef_search={}{})",
                        spec.metric.name(),
                        spec.m,
                        spec.ef_search,
                        spec.quant_arg()
                    ),
                ),
                IndexKind::Text(spec) => {
                    json::escape_into(&mut out, &format!("text({})", spec.args()))
                }
                IndexKind::Inverted => json::escape_into(&mut out, "inverted"),
                IndexKind::Geo => json::escape_into(&mut out, "geo"),
            }
            // The `@text` it keeps beside its own index, only where there
            // is one: a client making a replica's collection keeps both.
            if let Some(spec) = f.beside {
                out.push_str(",\"also\":");
                json::escape_into(&mut out, &format!("text({})", spec.args()));
            }
            out.push_str(",\"required\":");
            out.push_str(if f.required { "true" } else { "false" });
            // Only where there is one, so a schema without stays as it was.
            if let Some(c) = f.collate {
                out.push_str(",\"collate\":");
                json::escape_into(&mut out, c.name());
            }
            // A replica made from this compares as the server does.
            if f.nocase {
                out.push_str(",\"nocase\":true");
            }
            out.push('}');
        }
        out.push(']');
        json::composites_into(&mut out, s);
        out.push('}');
    }
    out.push(']');
    out
}

/// Whether `e` refused a request past its budget of values
/// (`Config::max_values`), told by its words' beginning.
pub fn past_values(e: &Error) -> bool {
    matches!(e, Error::Query(m) if past_values_in(m))
}

/// [`past_values`], of a query error's words.
pub(crate) fn past_values_in(m: &str) -> bool {
    m.starts_with(fennec_core::engine::PAST_VALUES)
}

/// A parse's refusal as a query error, its kind named before its words --
/// but one past the request's budget of values as it is, which its words'
/// beginning tells a 413 by ([`status_of`]).
fn unparsed(e: Error) -> Error {
    match past_values(&e) {
        true => e,
        false => Error::Query(e.to_string()),
    }
}

/// Turns an engine error into an HTTP status.
pub fn status_of(e: &Error) -> u16 {
    match e {
        Error::NotFound(_) => 404,
        Error::Exists(_) | Error::Duplicate(_) => 409,
        // The write's `require` was not met: the state it was sent against
        // is not the one it found. Apart from 409 so a client tells a lost
        // race on a balance from a value taken.
        Error::Unmet(_) => 412,
        // A write's runs of the statements bound to it past its caller's
        // `--call-rate`, which waiting lets through (`calls::charge_runs`).
        Error::Query(m) if m.starts_with(crate::calls::RUNS_WAIT) => 429,
        // Past the request's budget of values (`Config::max_values`): too
        // large, as a body past `max_body` is, nothing run.
        e if past_values(e) => 413,
        // A read's answer past `--http-max-answer-bytes`, refused as it
        // was written: the MCP tools' and the router's fan-out's status for
        // an answer past their bytes.
        Error::Query(m) if m.starts_with(json::PAST_ANSWER) => 413,
        Error::Type(_) | Error::Query(_) => 400,
        // A compact the volume has no room for, refused before it wrote:
        // insufficient storage, the database as it was.
        Error::Io(m) if m.starts_with(fennec_core::engine::NO_ROOM) => 507,
        Error::Corrupt(_) | Error::Io(_) | Error::Plugin(_) => 500,
        // As `--http-read-only` answers: the write is not this server's to take.
        Error::ReadOnly(_) | Error::Denied(_) => 403,
        // Insufficient storage, as --max-memory answers: the write fits
        // once rows are deleted, not by sending it again.
        Error::Quota(_) => 507,
    }
}

/// An error's words, as a route's body, an MCP tool's text and the router
/// say them: its message, its kind left to the status. But a `NotFound` and
/// an `Exists` go out after their kind, as a batch and the shell say every
/// error: their message is a bare name, and ``collection `note` `` alone said
/// both that it is not there and that it is there already to whoever prints
/// an error's words, as every SDK's error does. One that is a sentence stays
/// as it is ([`is_sentence`]). docs/design/http.md#a-refusals-words
pub fn words(e: &Error) -> std::borrow::Cow<'_, str> {
    match e {
        Error::NotFound(m) | Error::Exists(m) if !is_sentence(m) => e.to_string().into(),
        _ => e.message().into(),
    }
}

/// Whether the message of a `NotFound` or an `Exists` is a sentence, of
/// which its kind would say what is not so ("already exists: statement `pay`
/// is broken"): of a statement that is broken, of a write that would wake
/// one, and of a write that a statement bound to it refused, as a scoped
/// token is told it.
fn is_sentence(m: &str) -> bool {
    m.contains(" is broken: ") || m == crate::access::BOUND_REFUSED
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennec_core::query::TOO_DEEP;
    use std::sync::RwLock;

    /// A request head as a connection reads it, routed: its statement, or
    /// the refusal. On a thread of a connection's 8 MiB, its statement run.
    fn routed(db: &Database, target: &str) -> std::result::Result<Statement, String> {
        let head = format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n");
        let mut r = std::io::BufReader::new(head.as_bytes());
        let Ok(Some(req)) = crate::http::read_request(&mut r, 1 << 20) else {
            panic!("a request head of {} bytes", head.len())
        };
        route(db, &req)
            .map(|r| r.statement)
            .map_err(|e| e.to_string())
    }

    /// What a query string compares in FennecQL is asked, however it is
    /// spelled: a clause taken for a list of names would run with its kinds
    /// unasked.
    #[test]
    fn a_clause_that_compares_is_asked() {
        for clause in [
            "a<1",
            "1 > a",
            "a=$1",
            "a != 1",
            "not a >= 5",
            "a between 1 and 2",
            "a in [1, 2]",
            "xs has 5",
            "b ~ 'x'",
            "like(b, 'x%')",
            "(a = 5) as k",
            "sum(case when a > 5 then 1 end) as s",
        ] {
            assert!(compares(clause), "{clause}");
        }
        for clause in ["a", "a,b", "id,meta.at", "_score", "b1.c_2"] {
            assert!(!compares(clause), "{clause}");
        }
        // Each clause FennecQL's parser reads, the query's and a level's; a
        // filter is held to its field's type as it is read, and asked nothing,
        // as what compares nothing is.
        let mut db = Database::new();
        for text in [
            "create collection t (a int, b text)",
            "create collection u (t int, a int)",
        ] {
            db.execute(&fennec_ql::parse_one(text).unwrap()).unwrap();
        }
        let level = "/t?lookup=u&u.on=t&u";
        for (target, asked) in [
            ("/t?where=a%20%3C%205".to_string(), true),
            ("/t?where=a%3D5".into(), true),
            ("/t?where=a%20in%20[5]".into(), true),
            ("/t?select=(a%20%3C%205)%20as%20k".into(), true),
            ("/t?select=(a%20=%205)%20as%20k".into(), true),
            ("/t?select=count(*)&group=(a%20%3C%205)".into(), true),
            (format!("{level}.where=a%20%3E%205"), true),
            (format!("{level}.where=a%3D5"), true),
            (
                format!("{level}.select=sum(case%20when%20a%20%3E%205%20then%201%20end)%20as%20s"),
                true,
            ),
            (
                format!("{level}.select=count(*)&u.group=(a%20%3E%205)"),
                true,
            ),
            ("/t?a=lt.5".into(), false),
            ("/t?a=eq.5&b=eq.%3C".into(), false),
            ("/t?select=a,b&order=a".into(), false),
            ("/t?where=a".into(), false),
        ] {
            let head = format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n");
            let mut r = std::io::BufReader::new(head.as_bytes());
            let req = crate::http::read_request(&mut r, 1 << 20).ok().flatten();
            let req = req.unwrap_or_else(|| panic!("{target}"));
            let stmt = route(&db, &req).map(|r| r.statement);
            let stmt = stmt.unwrap_or_else(|e| panic!("{target}: {e}"));
            assert_eq!(routed_compares(&req, &stmt).any(), asked, "{target}");
        }
    }

    /// A request past its budget of values is 413, told by its words'
    /// beginning, and refused by its own size: no fsync of another's write
    /// waited for, and its body never read again into no budget at all.
    #[test]
    fn values_past_the_budget_are_413_and_read_nothing_of_the_database() {
        let past = {
            let _b = fennec_core::engine::Values::budget(3);
            json::parse_params("[1,2,3,4]").unwrap_err()
        };
        assert_eq!(status_of(&past), 413);
        assert!(past_values(&past));
        assert!(!past_values(&Error::Query(format!(
            "field `{}` is unknown",
            fennec_core::engine::PAST_VALUES
        ))));
        let head = "POST /t HTTP/1.1\r\nHost: x\r\nContent-Length: 9\r\n\r\n[1,2,3,4]";
        let mut r = std::io::BufReader::new(head.as_bytes());
        let Ok(Some(req)) = crate::http::read_request(&mut r, 1 << 20) else {
            panic!("a request of {} bytes", head.len())
        };
        assert!(!refusal_read(&req, &past));
        // A batch's line keeps the words' beginning.
        let batch = {
            let _b = fennec_core::engine::Values::budget(3);
            let Err(e) = parse_batch("{\"query\":\"get t\",\"params\":[1,2,3]}") else {
                panic!("a batch line of 4 values read under a budget of 3")
            };
            e
        };
        assert_eq!(status_of(&batch), 413, "{batch}");
        assert!(batch.to_string().ends_with("(batch line 1)"), "{batch}");
    }

    /// A compact refused for room on its volume is insufficient storage,
    /// told by its words; every other storage error stays a 500.
    #[test]
    fn a_compact_with_no_room_is_507() {
        let no_room = format!(
            "{}: its new file takes 1 bytes",
            fennec_core::engine::NO_ROOM
        );
        assert_eq!(status_of(&Error::Io(no_room)), 507);
        let full = Error::Io("No space left on device (os error 28)".into());
        assert_eq!(status_of(&full), 500);
    }

    /// The query string makes a tree as a text does, and is held to the
    /// same limit, refused in its words: a `not.` is a `not` over the
    /// test, read in a loop, and a pair an `and`. Read a call a `not.`,
    /// 14 000 of them in a head under 64 KiB ended a connection's 8 MiB in
    /// the routing; 11 000, and 20 000 pairs, in the statement's run.
    #[test]
    fn the_query_string_is_held_to_the_expression_limit() {
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(|| {
                let mut db = Database::new();
                for s in fennec_ql::parse(
                    "create collection a (n int, t text); put a {n: 1, t: 'x'}; \
                     create collection b (n int @hash); put b {n: 1}",
                )
                .unwrap()
                {
                    db.execute(&s).unwrap();
                }
                let nots = |k: usize| format!("/a?n={}eq.1", "not.".repeat(k));
                let pairs = |k: usize, pair: &str| format!("/a?{}", vec![pair; k].join("&"));
                // The test and 511 `not`s, 512 levels; 512 pairs, 511 `and`s
                // over their tests.
                for target in [nots(511), pairs(512, "n=1")] {
                    let stmt = routed(&db, &target).unwrap();
                    assert!(db.query(&stmt, &[]).is_ok(), "{}", &target[..20]);
                }
                for target in [
                    nots(512),
                    pairs(513, "n=1"),
                    nots(11_000),
                    nots(14_000),
                    pairs(20_000, "t"),
                    pairs(16_370, "n=1"),
                    // A lookup level's conditions are its own chain.
                    format!("/a?lookup=b&b.on=n&{}", vec!["b.n=1"; 513].join("&")),
                ] {
                    let Err(e) = routed(&db, &target) else {
                        panic!("routed: {}", &target[..20])
                    };
                    assert_eq!(e, format!("query error: {TOO_DEEP}"), "{}", &target[..20]);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A statement's request reads at once, as written, the parameters its
    /// last request read again -- a short text's hint on its parse-cache
    /// entry, a long one's by its hash -- and the hint holds where it is
    /// right, no lock taken to keep it again.
    #[test]
    fn a_statement_s_next_request_reads_its_lists_at_once() {
        let db = RwLock::new(Database::new());
        let create = fennec_ql::parse_one("create collection hinted (fs [float], v vector<2>)");
        db.write().unwrap().execute(&create.unwrap()).unwrap();
        let short = r#"{"query":"put hinted {id: 1, fs: $1, v: $2}","params":[[0.1],[0.5, 0.25]]}"#;
        let docs: Vec<String> = (0..60)
            .map(|d| format!("{{id: {}, fs: ${}, v: ${}}}", d + 2, 2 * d + 1, 2 * d + 2))
            .collect();
        let params = vec!["[0.1], [0.5, 0.25]"; 60];
        let long = format!(
            r#"{{"query":"put hinted [{}]","params":[{}]}}"#,
            docs.join(", "),
            params.join(", ")
        );
        assert!(long.len() > 2 * PARSED_LONGEST);
        let floats = Value::List(vec![Value::Float(0.1)]);
        for (body, places) in [(short, vec![0]), (&*long, (0..60).map(|d| 2 * d).collect())] {
            let q = parse_query(body).unwrap();
            assert!(q.seen.hint.is_none());
            assert!(matches!(q.params[0], Value::Vector(_)));
            let (_, params) = exactly(&db, body, q).unwrap();
            assert_eq!(params[0], floats);
            for _ in 0..2 {
                let q = parse_query(body).unwrap();
                assert_eq!(q.seen.hint.as_deref(), Some(&places[..]));
                assert_eq!(q.params[0], floats);
                assert!(matches!(q.params[1], Value::Vector(_)));
                let (_, params) = exactly(&db, body, q).unwrap();
                assert_eq!(params[0], floats);
            }
        }
    }

    /// A body holds its text, by either name, and its parameters, a list:
    /// a member beside them is named, both names of the text refused, in
    /// whatever order they come, and nothing is read as a parameter that
    /// is no list.
    #[test]
    fn a_body_holds_its_text_and_its_parameters_alone() {
        let why = |body: &str| match parse_query(body) {
            Ok(_) => panic!("read: {body}"),
            Err(e) => e.to_string(),
        };
        for (body, words) in [
            (
                r#"{"query":"del t","require":1}"#,
                "a body holds `query` and `params`, not `require`",
            ),
            (
                r#"{"dry_run":true,"query":"del t","params":[]}"#,
                "a body holds `query` and `params`, not `dry_run`",
            ),
            (
                r#"{"querry":"del t"}"#,
                "a body holds `query` and `params`, not `querry`",
            ),
            (
                r#"{"sql":"del t","query":"get t count"}"#,
                "a body names its statement once: `query` or `sql`",
            ),
            (
                r#"{"query":"get t count","params":[1],"sql":"del t"}"#,
                "a body names its statement once: `query` or `sql`",
            ),
            (r#"{"query":"","sql":null}"#, "`query` is required"),
            (r#"{"query":"get t","params":{"a":1}}"#, json::PARAMS_LIST),
            (r#"{"query":"get t","params":1}"#, json::PARAMS_LIST),
            (r#"{"params":[1]}"#, "`query` is required"),
            (r#"{}"#, "`query` is required"),
            (r#"{"query":1}"#, "`query` must be text"),
        ] {
            assert_eq!(why(body), format!("query error: {words}"), "{body}");
        }
        for (body, n) in [
            (r#"{"query":"get held_alone"}"#, 0),
            (r#"{"query":"get held_alone","params":null}"#, 0),
            (r#"{"params":[1,2],"query":"get held_alone"}"#, 2),
            (r#"{"sql":"get held_alone","params":[[1,2]]}"#, 1),
            // What is written out and asks for nothing is none given.
            (r#"{"query":"get held_alone","sql":"","params":{}}"#, 0),
            (r#"{"query":null,"sql":"get held_alone","params":[1]}"#, 1),
        ] {
            assert_eq!(parse_query(body).unwrap().params.len(), n, "{body}");
        }
    }

    /// A shape's `in` between this release and v0.2.0 and 1.0.0-rc.1, whose
    /// replicas quote no text of it: over every list of up to three of these
    /// texts, an older replica's is read here as its own server read it
    /// wherever that was right, and refused only where its brackets read two
    /// ways, or it is the empty text alone; and this release's replica's is
    /// read right always, going as an older one's goes wherever both servers
    /// read that right.
    #[test]
    fn a_shapes_list_goes_between_the_releases() {
        const TEXTS: [&str; 23] = [
            "a",
            "",
            "b c",
            "(",
            ")",
            "()",
            "(a)",
            "a (b)",
            "f(g(a)) (b)",
            "a (b",
            "a) b",
            "a) (b) c",
            "(a) (b",
            "b) (a",
            ")(",
            " a",
            "a\u{a0}",
            "\u{feff}a",
            "\"a\"",
            "a\"b",
            "a,b",
            "f(a,b)",
            "C:\\a\\",
        ];
        let here = |held: &str| -> Option<Vec<String>> {
            let values = listed(held, &DataType::Text, "t").ok()?;
            let text = |e| match e {
                Expr::Lit(Value::Text(t)) => t,
                e => panic!("{held}: {e:?}"),
            };
            Some(values.into_iter().map(text).collect())
        };
        let before = |held: &str| -> Vec<String> {
            let held = held.trim().trim_start_matches('(').trim_end_matches(')');
            held.split(',').map(|v| v.trim().to_string()).collect()
        };
        // A text with its own pairs of brackets, and what they hold, taken out.
        let odd = |text: &String| {
            let (mut left, mut from) = (text.clone(), 0);
            while let Some(closes) = left[from..].find(')').map(|at| from + at) {
                match left[from..closes].rfind('(') {
                    Some(opens) => left.replace_range(from + opens..=closes, ""),
                    None => from = closes + 1,
                }
            }
            left
        };
        // One text's bracket closed in a later one, or a list that seems to
        // end and another to begin.
        let reads_two_ways = |list: &[String]| {
            let left = list.iter().map(odd).collect::<Vec<_>>().join(",");
            let ends = |at: &str| at.trim_start_matches([',', ' ']).starts_with('(');
            (left.split_once('(')).is_some_and(|(_, after)| after.contains(')'))
                || left.split(')').skip(1).any(ends)
        };
        let one = TEXTS.map(|t| vec![t.to_string()]).to_vec();
        let longer = |lists: &[Vec<String>]| -> Vec<Vec<String>> {
            (lists.iter())
                .flat_map(|l| one.iter().map(move |t| [l.as_slice(), t].concat()))
                .collect()
        };
        let two = longer(&one);
        let (mut kept, mut two_ways) = (0, 0);
        for list in [&one, &two, &longer(&two)].into_iter().flatten() {
            // An older replica's, which only a quote at a text's start makes
            // another list of.
            let bare = format!("({})", list.join(","));
            let right = before(&bare) == *list;
            if !list.iter().any(|t| t.starts_with('"')) {
                let read = here(&bare);
                if right && *list == [""] {
                    assert_eq!(read, None, "{bare}");
                } else if right && reads_two_ways(list) {
                    assert_eq!(read, None, "{bare}");
                    two_ways += 1;
                } else if right {
                    assert_eq!(read.as_ref(), Some(list), "{bare}");
                    kept += 1;
                } else if list.iter().all(|t| !t.contains(',') && t.trim() == t) {
                    // A server of before cut a bracket at an end of it.
                    assert!(read.is_none() || read.as_ref() == Some(list), "{bare}");
                }
            }
            let shape = Value::Object(vec![
                ("collection".into(), Value::Text("t".into())),
                (
                    "where".into(),
                    Value::Object(vec![(
                        "t".into(),
                        Value::Object(vec![(
                            "in".into(),
                            Value::List(list.iter().cloned().map(Value::Text).collect()),
                        )]),
                    )]),
                ),
            ]);
            let spec = fennec_abi::sync::shape::spec(&shape).unwrap();
            let sent = spec.params[0].1.strip_prefix("in.").unwrap();
            assert_eq!(here(sent).as_ref(), Some(list), "{sent}");
            if right && here(&bare).as_ref() == Some(list) {
                assert_eq!(sent, bare);
            }
        }
        assert!(
            kept > 1_000 && two_ways > 10,
            "{kept} kept, {two_ways} read two ways"
        );
    }

    /// A list read at once as the hint asks, its `f32`s the integers
    /// written, is the vector the quick read makes of it, as it is with no
    /// hint: the value is the same either way, so is every answer.
    #[test]
    fn a_whole_list_read_at_once_is_the_quick_read_s_vector() {
        let db = RwLock::new(Database::new());
        let create = fennec_ql::parse_one("create collection hinted_whole (fs [float])");
        db.write().unwrap().execute(&create.unwrap()).unwrap();
        let body = |p: &str| format!(r#"{{"query":"put hinted_whole {{fs: $1}}","params":[{p}]}}"#);
        let (fresh, tenth) = (body("[1, 2]"), body("[0.1, 2]"));
        let q = parse_query(&fresh).unwrap();
        let (_, quick) = exactly(&db, &fresh, q).unwrap();
        assert_eq!(quick[0], Value::Vector(vec![1.0, 2.0]));
        let q = parse_query(&tenth).unwrap();
        exactly(&db, &tenth, q).unwrap();
        let q = parse_query(&fresh).unwrap();
        assert_eq!(q.seen.hint.as_deref(), Some(&[0][..]));
        assert_eq!(q.params[0], Value::List(vec![Value::Int(1), Value::Int(2)]));
        let (_, hinted) = exactly(&db, &fresh, q).unwrap();
        assert_eq!(hinted, quick);
        // Past 2^24 a list keeps the integer written either way.
        let past = body("[16777217]");
        let q = parse_query(&past).unwrap();
        let (_, hinted) = exactly(&db, &past, q).unwrap();
        assert_eq!(hinted[0], Value::List(vec![Value::Int(16_777_217)]));
    }

    /// A hint keeps no more than [`HINT_PLACES`] places, and a shard of
    /// long texts' hints no more than [`HINT_BUDGET`] together: a text
    /// naming more is read twice each request, as with no hint.
    #[test]
    fn a_hint_is_bounded_in_places_and_a_shard_in_bytes() {
        let db = RwLock::new(Database::new());
        let create = fennec_ql::parse_one("create collection hinted_many (fs [float])");
        db.write().unwrap().execute(&create.unwrap()).unwrap();
        let body = |n: usize| {
            let docs: Vec<String> = (1..=n).map(|d| format!("{{fs: ${d}}}")).collect();
            format!(
                r#"{{"query":"put hinted_many [{}]","params":[{}]}}"#,
                docs.join(", "),
                vec!["[0.1]"; n].join(", ")
            )
        };
        for (n, kept) in [(HINT_PLACES, true), (HINT_PLACES + 1, false)] {
            let b = body(n);
            for _ in 0..2 {
                let q = parse_query(&b).unwrap();
                let (_, params) = exactly(&db, &b, q).unwrap();
                assert_eq!(params[n - 1], Value::List(vec![Value::Float(0.1)]));
            }
            let q = parse_query(&b).unwrap();
            assert_eq!(
                q.seen.hint.as_ref().map(|h| h.len()),
                kept.then_some(n),
                "{n}"
            );
        }
        let mut shard = Hinted::default();
        let hint: Arc<[usize]> = (0..HINT_PLACES).collect::<Vec<_>>().into();
        for hash in 0..64 {
            shard.keep(hash, Some(Arc::clone(&hint)));
            assert!(shard.places <= HINT_BUDGET);
            assert_eq!(shard.places, shard.map.len() * HINT_PLACES);
        }
        shard.keep(63, None);
        assert_eq!(shard.places, shard.map.len() * HINT_PLACES);
    }

    /// A text is parsed once whether its body names parameters or not,
    /// before its text or after: each request after the first is handed
    /// the statement kept.
    #[test]
    fn a_text_is_parsed_once_however_its_body_is_written() {
        for body in [
            r#"{"query":"get kept_once_a where n = 1"}"#,
            r#"{"query":"get kept_once_b where n = $1","params":[1]}"#,
            r#"{"params":[1],"query":"get kept_once_c where n = $1"}"#,
            r#"{"sql":"get kept_once_d where n = $1","params":[1]}"#,
        ] {
            let first = parse_query(body).unwrap().stmt;
            let again = parse_query(body).unwrap().stmt;
            assert!(Arc::ptr_eq(&first, &again), "{body}");
        }
    }

    #[test]
    fn places_merge_ascending_each_once() {
        assert_eq!(merged(&[], &[]), None);
        assert_eq!(merged(&[1, 4], &[]).as_deref(), Some(&[1, 4][..]));
        assert_eq!(merged(&[], &[2]).as_deref(), Some(&[2][..]));
        assert_eq!(
            merged(&[1, 3, 5], &[0, 3, 6, 7]).as_deref(),
            Some(&[0, 1, 3, 5, 6, 7][..])
        );
    }
}
