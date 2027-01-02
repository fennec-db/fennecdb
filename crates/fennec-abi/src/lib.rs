//! What fennecdb's C ABIs answer with: the browser module's (`fennec-wasm`)
//! and the native library's (`fennec-ffi`), from one code, so that a page and
//! an app handed the same text get the same bytes back.
//!
//! A statement comes in as text, its parameters as JSON, and the parameters
//! that are vectors apart from them as `f32`s ([`with_vectors`]); the answer
//! goes out as the JSON `fennec_core::json` writes. What differs between the
//! two is around this, not in it: the module holds a database on its one
//! thread and is handed the time, the library holds one behind a lock and
//! takes the read side for a read ([`read_only`], [`query`]) and the write
//! side for the rest ([`execute`]).
//!
//! The functions the module calls once are `#[inline(always)]`: written in
//! the module's own crate they were one function, and out of it the
//! optimizer at `opt-level = "z"` kept each out of line -- the module grew
//! 762 bytes. Inlined it is 161 bytes larger and 216 smaller in brotli,
//! which is what a page downloads.

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

use fennec_core::collate;
use fennec_core::engine::Places;
use fennec_core::json;
use fennec_core::prelude::*;

/// A text and its parameters, read and not yet run.
pub struct Prepared {
    pub stmts: Vec<Statement>,
    pub params: Vec<Value>,
}

/// Why a statement was not answered.
pub enum Refused {
    /// The error, how many of the text's statements ran before it and
    /// stayed, -- for a text of several -- which one it stopped at, from
    /// 0, as a `/batch` answers `at`, and the statement bound to the
    /// writes that refused it with the words it is told after
    /// (`Database::refused_by`): an app holds its database's authority, and
    /// is told the `binding` as a server's token is.
    Error(Error, usize, Option<usize>, Bound),
    /// A json field, a point or a list of numbers is handed a list of
    /// numbers that came over as `f32`s: the places of those parameters,
    /// written as the answer lists them, for the caller to send them again
    /// as JSON.
    Exact(String),
}

/// The statement bound to the writes that refused a text, and the words its
/// refusal is told after ([`Refused::Error`]): natively, boxed, so that a
/// refusal no binding made carries a null word.
#[cfg(not(target_arch = "wasm32"))]
pub type Bound = Option<Box<(String, String)>>;

/// In the browser module, which runs no binding, nothing: a word of every
/// refusal and its moves were 0.2 KB of the module (`make size-report`).
#[cfg(target_arch = "wasm32")]
pub type Bound = ();

/// A refusal no binding made.
#[cfg(not(target_arch = "wasm32"))]
pub const UNBOUND: Bound = None;
#[cfg(target_arch = "wasm32")]
pub const UNBOUND: Bound = ();

impl From<Error> for Refused {
    #[inline(always)]
    fn from(e: Error) -> Refused {
        Refused::Error(e, 0, None, UNBOUND)
    }
}

/// Reads the text and its parameters, with no database at hand: a caller
/// behind a lock does it before taking one. The list is the text's own, and
/// holds a value for each place it names and none besides (`fennec_ql::held`),
/// asked here, before any way a text goes on from: a lone `compact`, which
/// the native library runs beside the database, was handed any.
#[inline(always)]
pub fn prepare(sql: &str, params_src: &str, vectors: &[u8]) -> Result<Prepared> {
    prepare_of(sql, params_src, vectors, false)
}

/// [`prepare`], `shared` where the text is a batch's statement whose list may
/// hold what another names. Said by who runs the batch and looks at its lists,
/// never read off an open block: one holding a `compact` opens none.
#[inline(always)]
pub fn prepare_of(sql: &str, params_src: &str, vectors: &[u8], shared: bool) -> Result<Prepared> {
    let params = json::parse_params(params_src).and_then(|p| with_vectors(p, vectors))?;
    let (stmts, named) = fennec_ql::parse_naming(sql)?;
    match shared {
        true => named.found(params.len())?,
        false => fennec_ql::held(sql, &stmts, named, &params)?,
    }
    // In the browser module, refused where the reading gave the reserve up
    // after the readers' last look: the call asks it back before it runs
    // the statement, which would then read on with no reserve.
    #[cfg(target_arch = "wasm32")]
    fennec_core::engine::read_on()?;
    Ok(Prepared { stmts, params })
}

/// The places a text [`prepare_of`] read names, from 0, each as often as it
/// is written: `{"kind":"ok","names":[0,2]}`, what the page asks of a batch's
/// texts to look at its lists whole (`fennec_ql::unnamed`).
pub fn names(sql: &str, p: &Prepared) -> String {
    let mut out = String::from("{\"kind\":\"ok\",\"names\":[");
    // Parsed before: its tokens are read.
    for (i, n) in (fennec_ql::places(sql, &p.stmts).unwrap_or_default())
        .iter()
        .enumerate()
    {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&n.to_string());
    }
    out.push_str("]}");
    out
}

/// The top bit of a vector's place ([`with_vectors`]): its sender marks so a
/// vector each of whose `f32`s is the number it was handed -- a typed `f32`
/// array, or numbers each an `f32` holds exactly (`0.5`, an int short of
/// 2^24) -- which a list of numbers then takes as it came
/// ([`exact_noting`]). One unmarked may be the `f32`s of numbers its sender
/// rounded, `0.1` or 16777217, and is asked for again as JSON: the bindings
/// mark what they can, so an `[int]` of small ints goes over in one call, as
/// before lists were read as written, rather than two or as digits.
pub const EXACT: u32 = 1 << 31;

/// The most a replica takes of one answer -- a request's body, a refused
/// stream's, one event of a stream -- and the most fennec-server writes in
/// one event of a stream: 128 MiB, one figure. Past it an answer is none
/// (`sync::ANSWER_PAST`) and an event ends its stream (`sync::EVENT_PAST`),
/// so the server's largest is under it: a seed's part is a mebibyte and a
/// row; a change past it goes as a seed in parts; a row whose JSON passes
/// it -- one put's control bytes are written six bytes each, and `set`s
/// grow a row past any body -- is not sent, the stream ended at it with an
/// `error` naming the row; a replica's own requests are a write and the
/// schema, answered in kilobytes. Read whole, a broken or
/// hostile server or a proxy's page grew one answer until the app ran out
/// of memory. Every transport holds it -- each binding reads an answer to
/// it before it feeds the sync, `FennecSync` and `sseEvents` too, Go's and
/// .NET's subscriptions an event
/// (docs/design/native-and-sync.md#answers-held-to-a-figure).
pub const ANSWER_MOST: usize = 128 << 20;

/// The parameters with each vector handed over as `f32`s put in its place:
/// for each, its place among the parameters -- [`EXACT`] set where it is
/// marked -- and its length as two little-endian `u32`s, then its values,
/// where the JSON holds `null`. Written out as text and read back, a page of
/// 200 768-dim vectors spent most of its time on the numbers' digits, both
/// sides of the call.
pub fn with_vectors(mut params: Vec<Value>, mut bytes: &[u8]) -> Result<Vec<Value>> {
    while let Some((&[a0, a1, a2, a3, n0, n1, n2, n3], rest)) = bytes.split_first_chunk() {
        let at = (u32::from_le_bytes([a0, a1, a2, a3]) & !EXACT) as usize;
        let n = u32::from_le_bytes([n0, n1, n2, n3]) as usize;
        let body = n.checked_mul(4).and_then(|len| rest.split_at_checked(len));
        let slot = params.get_mut(at).filter(|p| p.is_null());
        let (Some((body, rest)), Some(slot)) = (body, slot) else {
            break;
        };
        *slot = Value::Vector(fennec_core::codec::f32s(body));
        bytes = rest;
    }
    match bytes.is_empty() {
        true => Ok(params),
        false => Err(Error::Query(String::from("malformed vector parameters"))),
    }
}

/// Whether the parameter at `at` was handed over as `f32`s ([`with_vectors`]).
#[inline(always)]
pub fn apart(bytes: &[u8], at: usize) -> bool {
    apart_as(bytes, at).is_some()
}

/// Whether the parameter at `at` was handed over as `f32`s, and if so
/// whether marked [`EXACT`].
#[inline(always)]
pub fn apart_as(mut bytes: &[u8], at: usize) -> Option<bool> {
    while let Some((&[a0, a1, a2, a3, n0, n1, n2, n3], rest)) = bytes.split_first_chunk() {
        let word = u32::from_le_bytes([a0, a1, a2, a3]);
        if (word & !EXACT) as usize == at {
            return Some(word & EXACT != 0);
        }
        let n = u32::from_le_bytes([n0, n1, n2, n3]) as usize;
        bytes = rest.get(n.saturating_mul(4)..).unwrap_or_default();
    }
    None
}

/// A list of numbers a json field is handed, or a path compared with, read
/// again as written: from the text, from the parameters' JSON, and from
/// neither where it came over as `f32`s -- the caller is told which to send
/// as JSON ([`Refused::Exact`]), before anything runs. Asks the schemas
/// alone, so a reader holds the read lock for it.
#[inline(always)]
pub fn exact(
    db: &Database,
    p: &mut Prepared,
    sql: &str,
    params_src: &str,
    vectors: &[u8],
) -> std::result::Result<(), Refused> {
    exact_noting(db, p, sql, params_src, vectors, &mut false)
}

/// [`exact`], noting in `anew` whether it read the text or the parameters
/// again: documents built from them before are not these
/// (`execute_ready`). Told in the answer, a `bool` beside the error, the
/// browser module's `fennec_query` grew 48 bytes for an answer it drops; a
/// store it never reads goes.
#[inline(always)]
pub fn exact_noting(
    db: &Database,
    p: &mut Prepared,
    sql: &str,
    params_src: &str,
    vectors: &[u8],
    anew: &mut bool,
) -> std::result::Result<(), Refused> {
    let vectored = p.stmts.iter().any(|s| s.reads_vectors())
        || p.params.iter().any(fennec_core::query::holds_vector);
    if !vectored {
        return Ok(());
    }
    // A statement alone, as nearly every call is, asked here natively:
    // where it needs nothing read again, as a vector's put does, that is
    // all -- at a look into a collection with no list of numbers
    // (`Database::exactly_needs`) -- and the rest is out of line. Inline
    // whole it grew the native library's call past what its caller
    // inlined, some 80 instructions a call (`tools/instr/trace.py`). The
    // browser module keeps one body (`engine::Places` says what the split
    // cost it).
    #[cfg(not(target_arch = "wasm32"))]
    let first = match p.stmts.as_slice() {
        [s] => match db.exactly_needs(s) {
            None => return Ok(()),
            need => need,
        },
        _ => None,
    };
    #[cfg(target_arch = "wasm32")]
    let first = None;
    exact_needed(db, p, sql, params_src, vectors, anew, first)
}

/// [`exact_noting`] past its quick answer, `first` the first statement's
/// [`Exactly`](fennec_core::engine::Exactly) where it was asked.
#[cfg_attr(not(target_arch = "wasm32"), inline(never))]
#[cfg_attr(target_arch = "wasm32", inline(always))]
fn exact_needed(
    db: &Database,
    p: &mut Prepared,
    sql: &str,
    params_src: &str,
    vectors: &[u8],
    anew: &mut bool,
    mut first: Option<fennec_core::engine::Exactly>,
) -> std::result::Result<(), Refused> {
    let mut text = false;
    let mut as_json = String::new();
    // Neither allocates for the few places a statement names
    // (`engine::Places`): asked of every call handing a vector.
    let mut needed = Places::default();
    let mut trusted = Places::default();
    for s in &p.stmts {
        let mut need = first.take().unwrap_or_else(|| db.exactly(s));
        text |= need.text;
        // A vector its sender marked exact is the numbers it was handed: a
        // list of numbers takes it as it came, and nothing of it is asked
        // for again -- one of whole `f32`s short of 2^24 as the vector it
        // is, the engine's own (`settle` drops it), any other made the list
        // of its numbers below. Every other handed over apart is the `f32`s
        // of numbers the page may have rounded (`1.00000001` is 1 as an
        // `f32`): a list of numbers asks for it as JSON, as a json field
        // does, whatever it holds.
        need.apart(&|i| apart_as(vectors, i) == Some(false));
        need.settle(&p.params);
        for &i in need.params.iter() {
            if need.lists.binary_search(&i).is_ok() && apart_as(vectors, i) == Some(true) {
                trusted.note(i);
                continue;
            }
            needed.note(i);
            if apart(vectors, i) {
                if !as_json.is_empty() {
                    as_json.push(',');
                }
                as_json.push_str(&i.to_string());
            }
        }
    }
    if !as_json.is_empty() {
        return Err(Refused::Exact(as_json));
    }
    // After every statement was asked: one that hands it a json field
    // asked for it as JSON above. A whole `f32` is an int, as JSON says it.
    for &i in trusted.iter() {
        if let Some(Value::Vector(v)) = p.params.get(i) {
            let listed = v
                .iter()
                .map(
                    |&f| match f.abs() < 9.223_372e18 && (f as i64) as f32 == f {
                        true => Value::Int(f as i64),
                        false => Value::Float(f as f64),
                    },
                )
                .collect();
            p.params[i] = Value::List(listed);
        }
    }
    if text {
        p.stmts = fennec_ql::parse_exact(sql)?;
    }
    // Every one read again, as it always was: a vector goes over apart,
    // so what the JSON holds is small, and a reader of the named ones alone
    // was 1.6 KB of the browser module. Those named alone taken from it:
    // the rest are as the quick read made them whatever another needed, so
    // a whole list of numbers is the vector it is with nothing beside it
    // read again, and every use of it answers alike.
    if !needed.is_empty() {
        let mut written = json::parse_params_exact(params_src)?;
        for &i in needed.iter() {
            if let (Some(p), Some(w)) = (p.params.get_mut(i), written.get_mut(i)) {
                *p = std::mem::replace(w, Value::Null);
            }
        }
    }
    *anew = text || !needed.is_empty();
    Ok(())
}

/// Runs the statements as one block: their writes -- a create, a drop or
/// a create index among them, as a page or an app setting itself up sends
/// -- land together or not at all, and one refused for collation data puts
/// back the ones before it, so the page runs the whole text again. A text
/// with a compact runs a statement at a time, each write on its own a
/// block. The answer is the last statement's; a refusal of a text of
/// several names the statement that stopped it, as a `/batch`'s does: a
/// ledger's debit and credit are both `set accounts`, and the error alone
/// could not tell them apart -- the page ran the text's prefixes again,
/// each ended by a statement that always fails, to find which.
#[inline(always)]
pub fn execute(db: &mut Database, p: &Prepared) -> std::result::Result<Response, Refused> {
    run_text(db, p, |db, s, params, _| db.execute_with(s, params))
}

/// [`execute`] with the documents of its `put`s as [`Database::prepare`]
/// built them beside the readers, under the read lock: the native library's
/// write of many documents, which held the write lock while they were
/// built. `ready` holds, after, what the text wrote, for the caller to let
/// go of once the lock is. Native only: the browser module has one thread,
/// and no reader to let in.
#[cfg(not(target_arch = "wasm32"))]
pub fn execute_ready(
    db: &mut Database,
    p: &Prepared,
    ready: &mut fennec_core::engine::Prepared,
) -> std::result::Result<Response, Refused> {
    run_text(db, p, |db, s, params, i| {
        db.execute_ready(s, params, ready, i)
    })
}

/// [`execute`]'s run, each statement through `run` with its place.
#[inline(always)]
fn run_text(
    db: &mut Database,
    p: &Prepared,
    mut run: impl FnMut(&mut Database, &Statement, &[Value], usize) -> Result<Response>,
) -> std::result::Result<Response, Refused> {
    let block = p.stmts.len() > 1 && p.stmts.iter().all(|s| s.fits_block());
    if block {
        db.begin()?;
    }
    let several = p.stmts.len() > 1;
    let mut last = Response::Ok(String::from("empty"));
    for (ran, s) in p.stmts.iter().enumerate() {
        let at = several.then_some(ran);
        let held = db.kinds_held(s, &p.params);
        match held.and_then(|()| run(db, s, &p.params, ran)) {
            Ok(r) => last = r,
            Err(e) if block => {
                let refused = refusal(db, e, 0, at);
                db.rollback();
                return Err(refused);
            }
            Err(e) => return Err(refusal(db, e, ran, at)),
        }
    }
    if block {
        db.commit()?;
    }
    Ok(last)
}

/// A statement's refusal `e`, with the statement bound to the writes that
/// refused it (`Database::refused_by`), read before its block is put back:
/// none in the browser module, which runs no binding.
#[inline(always)]
fn refusal(db: &Database, e: Error, ran: usize, at: Option<usize>) -> Refused {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = db;
        Refused::Error(e, ran, at, UNBOUND)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let bound = (db.refused_by(&e)).map(|(name, words)| Box::new((name.to_string(), words)));
        Refused::Error(e, ran, at, bound)
    }
}

/// Whether every statement only reads, for a caller that can then take a
/// lock others read beside. A call is never one by its statement: whether
/// it reads is its definition's, asked under a lock ([`reads`]).
pub fn read_only(p: &Prepared) -> bool {
    p.stmts.iter().all(|s| s.is_read_only())
}

/// Whether every statement runs over `&Database` as `db` stands: a read,
/// or a call whose statement reads ([`Database::reads`]), for [`query`]
/// to answer. Asked under the read lock the text then runs under, so that
/// no `drop` and `create` lands between; a text holding no call is
/// answered by [`read_only`] with no lock.
pub fn reads(db: &Database, p: &Prepared) -> bool {
    p.stmts.iter().all(|s| db.reads(s))
}

/// What [`execute`] holds each statement to as it comes to it, for a caller
/// running them otherwise -- [`query`], a pin, a sync's write -- whose
/// statements change no schema, so that all are asked first: each field
/// compared with its own kind (`Database::kinds_held`).
pub fn checked(db: &Database, p: &Prepared) -> std::result::Result<(), Refused> {
    for (at, s) in p.stmts.iter().enumerate() {
        if let Err(e) = db.kinds_held(s, &p.params) {
            let at = (p.stmts.len() > 1).then_some(at);
            return Err(Refused::Error(e, 0, at, UNBOUND));
        }
    }
    Ok(())
}

/// [`execute`] over statements that only read ([`read_only`]), through
/// `&Database`: the same answers, under a lock shared with other readers.
pub fn query(db: &Database, p: &Prepared) -> std::result::Result<Response, Refused> {
    let several = p.stmts.len() > 1;
    let mut last = Response::Ok(String::from("empty"));
    for (ran, s) in p.stmts.iter().enumerate() {
        match db.query(s, &p.params) {
            Ok(r) => last = r,
            Err(e) => return Err(Refused::Error(e, ran, several.then_some(ran), UNBOUND)),
        }
    }
    Ok(last)
}

/// The answer as JSON: `{"kind":"rows"|"affected"|"ok"|"schemas"|"error", ...}`.
#[inline(always)]
pub fn answer(r: &std::result::Result<Response, Refused>) -> String {
    match r {
        Ok(r) => json::response_to_string(r),
        // The places to send as JSON, for the caller to send them so.
        Err(Refused::Exact(places)) => format!(
            "{{\"kind\":\"error\",\"message\":\"a field keeping numbers as written is handed \
             a list of them sent over as f32s\",\"exact\":[{places}]}}"
        ),
        // Native alone: the module runs no binding, and carried this arm's
        // words for nothing (`make size-report`).
        #[cfg(not(target_arch = "wasm32"))]
        Err(Refused::Error(e, _, at, Some(bound))) => refused_bound(e, *at, bound),
        Err(Refused::Error(e, ran, at, _)) => refused(e, *ran, *at),
    }
}

/// An error a statement bound to the writes refused, as JSON: the
/// engine's words after the binding's, its `reason` as ever, and
/// `binding` naming it, as a server answers its own token
/// (`docs/design/named-statements.md`, *When a binding refuses*). Native
/// alone: the module runs no binding, and a native build holds every
/// chunk, so none is named here.
#[cold]
#[inline(never)]
#[cfg(not(target_arch = "wasm32"))]
fn refused_bound(e: &Error, at: Option<usize>, (name, words): &(String, String)) -> String {
    let mut out = String::from("{\"kind\":\"error\",\"message\":");
    json::escape_into(&mut out, &format!("{words}{e}"));
    if let Some(r) = e.reason() {
        out.push_str(",\"reason\":");
        json::escape_into(&mut out, r);
    }
    out.push_str(",\"binding\":");
    json::escape_into(&mut out, name);
    if let Some(at) = at {
        out.push_str(",\"at\":");
        out.push_str(&at.to_string());
    }
    out.push('}');
    out
}

/// An error as JSON, and when what refused the statement was collation data
/// the module has not been handed, which (`"chunks"`) and how many of the
/// statements before it ran (`"ran"`, left out when none did): the client
/// runs one again by itself only when nothing before it had. A native
/// build carries every chunk, and never names one. `at` is the statement
/// of a text of several that stopped it (`"at"`, from 0). Not inlined: the
/// module answers through it twice, a statement's and `fennec_schema`'s.
pub fn refused(e: &Error, ran: usize, at: Option<usize>) -> String {
    let mut out = json::error_to_string(e);
    if let Some(at) = at {
        out.pop();
        out.push_str(",\"at\":");
        out.push_str(&at.to_string());
        out.push('}');
    }
    let missing = collate::take_missing();
    // The time zones' table is handed as the collation data is, under the
    // name `zones` after theirs.
    let zones = fennec_core::tz::take_missing();
    if missing != 0 || zones {
        out.pop();
        out.push_str(",\"chunks\":[");
        let mut first = true;
        for name in collate::chunk_names(missing).chain(zones.then_some("zones")) {
            if !first {
                out.push(',');
            }
            first = false;
            json::escape_into(&mut out, name);
        }
        out.push(']');
        if ran > 0 {
            out.push_str(&format!(",\"ran\":{ran}"));
        }
        out.push('}');
    }
    out
}

/// What has changed since `since`:
/// `{"seq":N,"horizon":M,"collections":["a","b"]}`.
///
/// When `collections` is **null**, the cursor fell behind the ring, or a
/// collection written since was dropped, and it cannot be known which
/// collection changed: the caller must treat everything as stale.
/// Collection granularity is enough for live queries -- re-running a local
/// query is already sub-millisecond, and incremental bookkeeping does not
/// pay for itself on that budget.
///
/// This is how a caller learns what a statement wrote, rather than the
/// answer of a query carrying it: asked once after a burst of writes
/// rather than built into every answer, it costs a write nothing, and a
/// binding with no live query never asks. A block's writes reach the ring
/// as it lands, so one put back names nothing.
#[inline(always)]
pub fn changes(db: &Database, since: u64) -> String {
    let mut s = format!(
        "{{\"seq\":{},\"horizon\":{},\"collections\":",
        db.change_seq(),
        db.change_horizon()
    );
    match db.changed_collections_since(since) {
        None => s.push_str("null"),
        Some(names) => {
            s.push('[');
            for (i, n) in names.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                json::escape_into(&mut s, n);
            }
            s.push(']');
        }
    }
    s.push('}');
    s
}

// ------------------------------------------------------------------ schema

/// What [`schema`] found and did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub plan: declared::Plan,
    /// The migrations recorded (or, planned, to be), by number from 1.
    pub migrations: Vec<usize>,
    /// Whether those migrations' statements ran (or would run): a database
    /// made from the description holds what they lead to already, and
    /// records them without running them.
    pub ran: bool,
    /// Whether anything was written.
    pub applied: bool,
}

impl Outcome {
    /// `{"kind":"schema","applied":..,"ran":..,"migrations":[..],
    /// "statements":[..],"refusals":[..]}`
    pub fn json(&self) -> String {
        let yes = |b: bool| if b { "true" } else { "false" };
        let mut out = String::from("{\"kind\":\"schema\",\"applied\":");
        out.push_str(yes(self.applied));
        out.push_str(",\"ran\":");
        out.push_str(yes(self.ran));
        out.push_str(",\"migrations\":[");
        for (i, n) in self.migrations.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&n.to_string());
        }
        out.push_str("],");
        self.plan.json_into(&mut out);
        out.push('}');
        out
    }
}

use fennec_core::declared;

/// A description read, its collections out of their FennecQL text where
/// it holds them so (`"fennecql"`).
pub fn read(request: &str) -> Result<declared::Declared> {
    let mut d = declared::parse(request)?;
    if let Some(text) = d.text.take() {
        fennec_ql::schema_into(&mut d, &text)?;
    }
    // The bindings a JSON description lists beside their collections, as
    // `GET /_schema` writes them: native alone, since the module reads a
    // description as FennecQL.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    fennec_ql::bound_into(&mut d)?;
    Ok(d)
}

/// [`read`], for the database that `held` answers for: a definition refused
/// now is taken where it holds that very one ([`holds`]), so that what it says
/// of itself reads, and is planned as nothing to do.
#[cfg(feature = "statements")]
pub fn read_held(request: &str, held: fennec_ql::Held) -> Result<declared::Declared> {
    let mut d = declared::parse(request)?;
    if let Some(text) = d.text.take() {
        fennec_ql::schema_held(&mut d, &text, held)?;
    }
    fennec_ql::bound_held(&mut d, held)?;
    Ok(d)
}

/// Whether `db` holds the named statement `name` under `digest`.
#[cfg(feature = "statements")]
pub fn holds(db: &Database, name: &str, digest: u64) -> bool {
    (db.statements().get(name)).is_some_and(|s| s.digest == digest)
}

/// [`read`], for `db`.
pub fn read_for(db: &Database, request: &str) -> Result<declared::Declared> {
    #[cfg(feature = "statements")]
    return read_held(request, &|name, digest| holds(db, name, digest));
    #[cfg(not(feature = "statements"))]
    {
        let _ = db;
        read(request)
    }
}

/// Every collection the database holds, its own among them: borrowed,
/// where cloned they were drop glue and a clone of the browser module's own.
fn schemas(db: &Database) -> Vec<&Schema> {
    let mut out = Vec::new();
    for n in &db.collection_names() {
        if let Ok(c) = db.collection(n) {
            out.push(&*c.schema);
        }
    }
    out
}

/// `(n, text)` of each migration `_migrations` records, ascending.
/// Read through the write path's `execute_with`, the one a schema change
/// takes anyway: through `query`, the browser module grew 0.8 KB for it.
fn recorded(db: &mut Database) -> Result<Vec<(i64, String)>> {
    if db.collection(declared::MIGRATIONS).is_err() {
        return Ok(Vec::new());
    }
    let stmt = fennec_ql::parse_one("get _migrations select n, text order n")?;
    let mut out = Vec::new();
    if let Response::Rows(rs) = db.execute_with(&stmt, &[])? {
        for r in rs.rows {
            if let [Value::Int(n), Value::Text(t)] = r.values.as_slice() {
                out.push((*n, t.clone()));
            }
        }
    }
    Ok(out)
}

/// Runs FennecQL inside the block [`schema`] holds open: a compact, which
/// cannot be put back, is refused.
fn exec(db: &mut Database, text: &str, params: &[Value]) -> Result<()> {
    for s in fennec_ql::parse(text)? {
        if !s.fits_block() {
            return Err(Error::Query(
                "a migration cannot compact: a compact is not put back with the rest".into(),
            ));
        }
        db.kinds_held(&s, params)?;
        db.execute_with(&s, params)?;
    }
    Ok(())
}

/// A migration's error, saying which migration it was: a query error
/// whatever it was, the migration's being the statement that failed.
fn in_migration(n: usize, e: Error) -> Error {
    Error::Query(format!("migration {n}: {e}"))
}

/// The database compared with a schema declared in code -- a description
/// (`fennec_core::declared`), with its migrations -- and brought to it as
/// `mode` says. Under [`true`] the migrations not yet recorded
/// run in order, each recorded in `_migrations` with `now`, and then what
/// only adds is applied, all of it one block; anything refused puts the
/// block back, so a database is either brought to the code or left as it
/// was. A database holding none of its own collections yet is made from
/// the description, and its migrations recorded without running: they lead
/// from schemas it never had. Not `apply`, it says what an apply would do
/// and writes nothing: the migrations still to run run in a block put back,
/// so the plan is the one they lead to.
///
/// A database another owns -- a server a replica follows -- is compared by
/// [`follow`], apart: the browser module, which applies, carries none of it.
pub fn schema(db: &mut Database, request: &str, apply: bool, now: Option<i64>) -> Result<Outcome> {
    let d = read_for(db, request)?;
    let texts = declared::migration_texts(&d)?;
    let done = declared::applied(&recorded(db)?, &texts)?;
    let pending = done..texts.len();
    let fresh = done == 0 && db.collection_names().iter().all(|n| declared::own(n));
    if pending.is_empty() {
        let mut plan = declared::plan(&schemas(db), &d.collections, declared::Mode::Apply);
        declared::plan_statements(&mut plan, db.statements(), &d, declared::Mode::Apply);
        if !apply || !plan.refusals.is_empty() || plan.statements.is_empty() {
            return Ok(Outcome {
                plan,
                ..Outcome::default()
            });
        }
    }
    db.begin()?;
    let mut run = || -> Result<declared::Plan> {
        if !pending.is_empty() {
            exec(db, declared::MIGRATIONS_DDL, &[])?;
        }
        for i in pending.clone() {
            // A migration writes what its text says, waking no statement
            // bound to what it writes (`Database::unbound`).
            if !fresh {
                db.unbound(|db| exec(db, &texts[i], &[]))
                    .map_err(|e| in_migration(i + 1, e))?;
            }
            let at = now.map_or(Value::Null, Value::Timestamp);
            let row = [Value::Int(i as i64 + 1), Value::Text(texts[i].clone()), at];
            exec(db, "put _migrations {n: $1, text: $2, at: $3}", &row)?;
        }
        let mut plan = declared::plan(&schemas(db), &d.collections, declared::Mode::Apply);
        declared::plan_statements(&mut plan, db.statements(), &d, declared::Mode::Apply);
        if apply && plan.refusals.is_empty() {
            for s in &plan.statements {
                exec(db, s, &[])?;
            }
        }
        Ok(plan)
    };
    let plan = match run() {
        Ok(plan) => plan,
        Err(e) => {
            db.rollback();
            return Err(e);
        }
    };
    let applied = apply && plan.refusals.is_empty();
    match applied {
        true => db.commit()?,
        false => db.rollback(),
    }
    let mut migrations = Vec::new();
    for i in pending {
        migrations.push(i + 1);
    }
    Ok(Outcome {
        plan,
        migrations,
        ran: !fresh,
        applied,
    })
}

/// The database's schema as a description -- what a server answers
/// `GET /_schema` with -- or, `fennecql`, as the statements that make it,
/// `{"format":1,"fennecql":".."}` as `?as=fennecql` answers: fennec studio
/// over a database in the page shows a collection by these, written by the
/// engine as a server writes them, rather than again in the page.
pub fn describe(db: &Database, fennecql: bool) -> String {
    let schemas = schemas(db);
    if !fennecql {
        return declared::describe(&schemas);
    }
    let mut out = String::from("{\"format\":1,\"fennecql\":");
    json::escape_into(&mut out, &declared::fennecql(&schemas));
    out.push('}');
    out
}

/// The database compared with a description as another's: everything the
/// code declares must be there as declared, what is there beside it is its
/// owner's, nothing runs -- and the migrations are not read, since only the
/// owner runs them. Through `&Database`: a reader beside the others.
pub fn follow(db: &Database, request: &str) -> Result<Outcome> {
    let d = read_for(db, request)?;
    let mut plan = declared::plan(&schemas(db), &d.collections, declared::Mode::Follow);
    declared::plan_statements(&mut plan, db.statements(), &d, declared::Mode::Follow);
    Ok(Outcome {
        plan,
        ..Outcome::default()
    })
}

/// The migrations of `texts` that `db` has not recorded, from the first,
/// and whether [`schema`] runs them: not on a database holding none of its
/// own collections yet, made from the description, where they are
/// recorded unrun -- `schema`'s own `pending` and `!fresh`, which a test
/// holds this to. A server asks it under the lock its plan or apply takes,
/// to refuse a migration still to run that writes a collection of its own
/// before anything runs, and none it ran before. Native alone, and apart
/// from `schema`: read through it, the browser module grew 135 bytes, 62
/// with it inlined, for a check the module never makes; and here, below
/// every function the module holds, so their panics' lines stay the same.
#[cfg(not(target_arch = "wasm32"))]
pub fn unrecorded(db: &mut Database, texts: &[String]) -> Result<(std::ops::Range<usize>, bool)> {
    let done = declared::applied(&recorded(db)?, texts)?;
    let fresh = done == 0 && db.collection_names().iter().all(|n| declared::own(n));
    Ok((done..texts.len(), !fresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(db: &mut Database, sql: &str, params: &str, vectors: &[u8]) -> String {
        let r = prepare(sql, params, vectors)
            .map_err(Refused::from)
            .and_then(|mut p| {
                exact(db, &mut p, sql, params, vectors)?;
                execute(db, &p)
            });
        answer(&r)
    }

    /// A vector handed over as `f32`s lands where the JSON holds its `null`,
    /// and a list that does not fit the parameters is refused whole.
    #[test]
    fn vectors_beside_the_json() {
        let mut db = Database::new();
        run(&mut db, "create collection t (a int, e vector<2>)", "", &[]);
        let vector = |at: u32, n: u32, xs: &[f32]| {
            let mut b = [at.to_le_bytes(), n.to_le_bytes()].concat();
            xs.iter().for_each(|x| b.extend(x.to_le_bytes()));
            b
        };
        let good = vector(1, 2, &[0.5, 0.25]);
        let r = run(&mut db, "put t {a: $1, e: $2}", "[7, null]", &good);
        assert!(r.contains("\"affected\""), "{r}");
        let r = run(&mut db, "get t select a, e", "", &[]);
        assert!(r.contains(r#"{"a":7,"e":[0.5,0.25]}"#), "{r}");
        for bad in [
            vector(0, 2, &[0.5, 0.25]),
            vector(2, 2, &[0.5, 0.25]),
            vector(1, 3, &[0.5, 0.25]),
            vector(u32::MAX, u32::MAX, &[]),
            [good.clone(), vec![1]].concat(),
            good[..6].to_vec(),
        ] {
            let r = run(&mut db, "put t {a: $1, e: $2}", "[7, null]", &bad);
            assert!(r.contains("malformed vector parameters"), "{r}");
        }
    }

    /// An `[int]` and a `[float]` keep their numbers through the module's
    /// and the native library's path: read once where the quick read's
    /// `f32`s are the integers written -- an embedding beside them handed
    /// over apart -- and again, those parameters alone, where they are not.
    #[test]
    fn a_list_of_numbers_keeps_its_numbers() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection t (xs [int], fs [float], e vector<2>)",
            "",
            &[],
        );
        let apart = {
            let mut b = [2u32.to_le_bytes(), 2u32.to_le_bytes()].concat();
            [0.1f32, 0.2].iter().for_each(|x| b.extend(x.to_le_bytes()));
            b
        };
        let put = "put t {xs: $1, fs: $2, e: $3}";
        let anew = |db: &Database, params: &str| {
            let mut p = prepare(put, params, &apart).unwrap();
            let mut anew = false;
            let ran = exact_noting(db, &mut p, put, params, &apart, &mut anew);
            assert!(ran.is_ok(), "{params}");
            (anew, p.params)
        };
        let (again, params) = anew(&db, "[[1, -2], [3], null]");
        assert!(!again);
        assert!(matches!(params[0], Value::Vector(_)));
        let (again, params) = anew(&db, "[[16777217], [0.1], null]");
        assert!(again);
        assert_eq!(params[0], Value::List(vec![Value::Int(16_777_217)]));
        assert_eq!(params[1], Value::List(vec![Value::Float(0.1)]));
        assert!(matches!(params[2], Value::Vector(_)));
        for params in ["[[1, -2], [3], null]", "[[16777217], [0.1], null]"] {
            let r = run(&mut db, put, params, &apart);
            assert!(r.contains("\"affected\""), "{r}");
        }
        let r = run(&mut db, "get t select xs, fs order id", "", &[]);
        assert!(
            r.contains(r#"[{"xs":[1,-2],"fs":[3]},{"xs":[16777217],"fs":[0.1]}]"#),
            "{r}"
        );
    }

    /// A vector its sender marked [`EXACT`] -- each `f32` the number it was
    /// handed -- is taken as it came by an `[int]`, a `[float]` and a
    /// `[timestamp]`, nothing asked for again; one unmarked, as an older
    /// binding hands it, is asked for as JSON, as is a marked one a json
    /// field is handed, which keeps an int apart from a float. An element
    /// its type refuses is refused naming it, as from JSON.
    #[test]
    fn a_vector_marked_exact_is_taken_by_a_list_of_numbers() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection t (xs [int], fs [float], ts [timestamp], j json)",
            "",
            &[],
        );
        let vector = |at: u32, v: &[f32]| {
            let mut b = [at.to_le_bytes(), (v.len() as u32).to_le_bytes()].concat();
            v.iter().for_each(|x| b.extend(x.to_le_bytes()));
            b
        };
        let marked = [
            vector(EXACT, &[1.0, -2.0, 1_073_741_824.0]),
            vector(1 | EXACT, &[0.5, 0.25, 3.0]),
            vector(2 | EXACT, &[86_400_000.0]),
        ]
        .concat();
        let put = "put t {xs: $1, fs: $2, ts: $3}";
        let mut p = prepare(put, "[null, null, null]", &marked).unwrap();
        let mut anew = false;
        assert!(exact_noting(&db, &mut p, put, "[null, null, null]", &marked, &mut anew).is_ok());
        assert!(!anew);
        let r = run(&mut db, put, "[null, null, null]", &marked);
        assert_eq!(r, r#"{"kind":"affected","count":1}"#);
        let r = run(&mut db, "get t select xs, fs, ts", "", &[]);
        assert!(
            r.contains(
                r#"[{"xs":[1,-2,1073741824],"fs":[0.5,0.25,3],"ts":["1970-01-02T00:00:00Z"]}]"#
            ),
            "{r}"
        );
        let asked = |at: usize| {
            format!(
                r#"{{"kind":"error","message":"a field keeping numbers as written is handed a list of them sent over as f32s","exact":[{at}]}}"#
            )
        };
        assert_eq!(
            run(&mut db, "put t {xs: $1}", "[null]", &vector(0, &[1.0])),
            asked(0)
        );
        assert_eq!(
            run(&mut db, "put t {j: $1}", "[null]", &vector(EXACT, &[1.0])),
            asked(0)
        );
        let r = run(
            &mut db,
            "put t {xs: $1}",
            "[null]",
            &vector(EXACT, &[1.0, 0.5]),
        );
        assert!(r.contains("field `xs`, element 1"), "{r}");
    }

    /// A vector handed over as `f32`s holding a `NaN` or an infinity --
    /// marked exact or not -- is refused naming the field or the query and
    /// the element, as one read from JSON past an `f32`'s range is, where a
    /// vector field or `near` takes it: stored, it went out as `null`. The
    /// largest `f32` and the smallest subnormal are taken.
    #[test]
    fn a_vector_handed_over_holding_no_number_is_refused_naming_it() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection t (e vector<3> @hnsw(cosine), h vector<3, f16>)",
            "",
            &[],
        );
        let vector = |at: u32, v: &[f32]| {
            let mut b = [at.to_le_bytes(), (v.len() as u32).to_le_bytes()].concat();
            v.iter().for_each(|x| b.extend(x.to_le_bytes()));
            b
        };
        let range = "a vector's component is a number at most 3.4028235e38 either side of 0";
        for (bits, at) in [
            ([f32::NAN, 0.5, 0.25], 0),
            ([0.5, f32::INFINITY, 0.25], 1),
            ([0.5, 0.25, f32::from_bits(0xff80_0000)], 2),
        ] {
            for place in [0, EXACT] {
                let r = run(&mut db, "put t {e: $1}", "[null]", &vector(place, &bits));
                let says = format!("field `e`, element {at}: {range}");
                assert!(r.contains(&says), "{r}");
                let r = run(&mut db, "put t {h: $1}", "[null]", &vector(place, &bits));
                let says = format!(
                    "field `h`, element {at}: an f16 vector's component is a number at most 65504"
                );
                assert!(r.contains(&says), "{r}");
                let near = "get t near e $1 limit 1";
                let r = run(&mut db, near, "[null]", &vector(place, &bits));
                let says = format!("the query vector for `e`, element {at}: {range}");
                assert!(r.contains(&says), "{r}");
            }
        }
        // From JSON, a number past an `f32`'s range is refused alike.
        let r = run(&mut db, "put t {e: $1}", "[[0.5, 1e39, 0]]", &[]);
        assert!(r.contains(&format!("field `e`, element 1: {range}")), "{r}");
        let ends = vector(EXACT, &[f32::MAX, -f32::MAX, f32::from_bits(1)]);
        let r = run(&mut db, "put t {e: $1}", "[null]", &ends);
        assert_eq!(r, r#"{"kind":"affected","count":1}"#);
        let r = run(&mut db, "get t select e", "", &[]);
        assert!(
            r.contains(
                r#"[{"e":[340282350000000000000000000000000000000,-340282350000000000000000000000000000000,0.000000000000000000000000000000000000000000001]}]"#
            ),
            "{r}"
        );
    }

    /// A collection gaining an `[int]` by `alter collection` after a text
    /// ran asks for that text's list as JSON at its next call, the answer
    /// at a look gone with it (`Database::exactly_needs`); losing it, the
    /// vector beside it goes over apart again, nothing asked.
    #[test]
    fn a_list_of_numbers_added_or_dropped_is_asked_of_at_once() {
        let mut db = Database::new();
        run(&mut db, "create collection t (n int, e vector<2>)", "", &[]);
        let vector = |at: u32, v: &[f32]| {
            let mut b = [at.to_le_bytes(), (v.len() as u32).to_le_bytes()].concat();
            v.iter().for_each(|x| b.extend(x.to_le_bytes()));
            b
        };
        let affected = r#"{"kind":"affected","count":1}"#;
        let (put, list) = ("put t {n: 1, e: $1}", "put t {e: $1, xs: $2}");
        let both = [vector(0, &[0.5, 0.25]), vector(1, &[3.0])].concat();
        let asked = r#"{"kind":"error","message":"a field keeping numbers as written is handed a list of them sent over as f32s","exact":[1]}"#;
        assert_eq!(run(&mut db, put, "[null]", &both[..16]), affected);
        // No such field yet: refused as it runs, nothing asked for.
        let unknown = |r: String| r.contains(r#""kind":"error""#) && !r.contains("exact");
        assert!(unknown(run(&mut db, list, "[null, null]", &both)));
        run(&mut db, "alter collection t add field xs [int]", "", &[]);
        assert_eq!(run(&mut db, list, "[null, null]", &both), asked);
        let marked = [vector(0, &[0.5, 0.25]), vector(1 | EXACT, &[3.0])].concat();
        assert_eq!(run(&mut db, list, "[null, null]", &marked), affected);
        assert_eq!(run(&mut db, put, "[null]", &both[..16]), affected);
        run(&mut db, "alter collection t drop field xs", "", &[]);
        assert!(unknown(run(&mut db, list, "[null, null]", &both)));
        assert_eq!(run(&mut db, put, "[null]", &both[..16]), affected);
        let r = run(&mut db, "get t select n order id", "", &[]);
        assert!(r.contains(r#"[{"n":1},{"n":null},{"n":1},{"n":1}]"#), "{r}");
    }

    /// A number past an int's range is refused naming its field, never
    /// clamped to the nearest int -- a text's literal, a parameter's JSON, a
    /// document's and a list's element alike, the module's and the native
    /// library's answer -- and the ends are taken. A list handed over as
    /// `f32`s is asked for as JSON: its sender may have rounded it, and an
    /// `f32` holds no int's ends.
    #[test]
    fn an_int_past_its_range_is_refused_naming_the_field() {
        let mut db = Database::new();
        run(&mut db, "create collection t (n int, xs [int])", "", &[]);
        let refused = |field: &str| {
            let at = match field {
                "xs" => "`, element 0",
                _ => "`",
            };
            format!(
                r#"{{"kind":"error","message":"type error: field `{field}{at}: an int is from -9223372036854775808 to 9223372036854775807"}}"#
            )
        };
        let asked = r#"{"kind":"error","message":"a field keeping numbers as written is handed a list of them sent over as f32s","exact":[0]}"#;
        for n in [
            "1e300",
            "-1e300",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            let r = run(&mut db, "put t {n: $1}", &format!("[{n}]"), &[]);
            assert_eq!(r, refused("n"), "{n}");
            let r = run(&mut db, "put t $1", &format!(r#"[{{"n": {n}}}]"#), &[]);
            assert_eq!(r, refused("n"), "{n}");
        }
        assert_eq!(run(&mut db, "put t {n: -1e300}", "", &[]), refused("n"));
        let apart = |x: f32| {
            let mut b = [0u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
            b.extend(x.to_le_bytes());
            b
        };
        let r = run(&mut db, "put t {xs: $1}", "[null]", &apart(1e20));
        assert_eq!(r, asked);
        assert_eq!(
            run(&mut db, "put t {xs: $1}", "[[1e20]]", &[]),
            refused("xs")
        );
        assert_eq!(run(&mut db, "put t {xs: [-1e20]}", "", &[]), refused("xs"));
        for xs in ["[-9223372036854775808]", "[9223372036854775807]"] {
            let r = run(&mut db, &format!("put t {{xs: {xs}}}"), "", &[]);
            assert!(r.contains("\"affected\""), "{r}");
            let r = run(&mut db, "put t {xs: $1}", &format!("[{xs}]"), &[]);
            assert!(r.contains("\"affected\""), "{r}");
        }
        for x in [-(2f32.powi(63)), 2f32.powi(63), 16_777_216.0, 0.5] {
            let r = run(&mut db, "put t {xs: $1}", "[null]", &apart(x));
            assert_eq!(r, asked);
        }
        let r = run(&mut db, "get t select xs order id", "", &[]);
        let (min, max) = (
            r#"{"xs":[-9223372036854775808]}"#,
            r#"{"xs":[9223372036854775807]}"#,
        );
        let want = format!("[{min},{min},{max},{max}]");
        assert!(r.contains(&want), "{r}");
        for n in ["9223372036854775807", "-9223372036854775808"] {
            let r = run(&mut db, "put t {n: $1}", &format!("[{n}]"), &[]);
            assert!(r.contains("\"affected\""), "{r}");
            let r = run(&mut db, &format!("put t {{n: {n}}}"), "", &[]);
            assert!(r.contains("\"affected\""), "{r}");
        }
        let r = run(&mut db, "get t where n != null select n order id", "", &[]);
        assert!(
            r.contains(
                r#"[{"n":9223372036854775807},{"n":9223372036854775807},{"n":-9223372036854775808},{"n":-9223372036854775808}]"#
            ),
            "{r}"
        );
    }

    /// A `require` that says why: the answer's `reason`, beside `at` for a
    /// text of several, as a server's 412 says it; none where it said none.
    /// The module's and the native library's answer alike.
    #[test]
    fn an_unmet_require_answers_its_reason() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection t (a int); put t {a: 1}",
            "",
            &[],
        );
        let r = run(
            &mut db,
            "set t {a: 2} where a = 5 require 1 else 'no five'",
            "",
            &[],
        );
        assert_eq!(
            r,
            r#"{"kind":"error","message":"unmet: no five (`set t` wrote 0 rows, and requires 1)","reason":"no five"}"#
        );
        let sql = "set t {a: 3}; get t where a = 9 require 1 else 'it''s gone'";
        let r = run(&mut db, sql, "", &[]);
        assert!(r.ends_with(r#","reason":"it's gone","at":1}"#), "{r}");
        // The block put back, and read under the shared lock the same.
        assert!(run(&mut db, "get t select a", "", &[]).contains(r#"[{"a":1}]"#));
        let p = prepare("get t where a = 9 require 1 else 'none'", "", &[]).unwrap();
        assert!(answer(&query(&db, &p)).ends_with(r#","reason":"none"}"#));
        let r = run(&mut db, "del t where a = 9 require 1", "", &[]);
        assert!(
            r.starts_with(r#"{"kind":"error""#) && !r.contains("reason"),
            "{r}"
        );
    }

    /// A statement bound to the writes that refused one is named to the
    /// app, which holds its database's authority as a server's token does:
    /// `binding` beside the engine's words after the binding's, its
    /// `reason` as ever, and `at` in a text of several, whose block is put
    /// back whole. A refusal no binding made carries none.
    #[test]
    fn a_binding_s_refusal_names_it() {
        fennec_ql::install();
        let mut db = Database::new();
        for sql in [
            "create collection orders (status text); create collection ledger (o int @hash)",
            "create statement voided after set orders where new.status = 'void' as begin
               get ledger select o where o = new.id limit 1 require 1 else 'no ledger line';
               insert ledger {o: new.id}
             end",
            "put orders {status: 'open'}",
        ] {
            let r = run(&mut db, sql, "", &[]);
            assert!(!r.contains("error"), "{sql}: {r}");
        }
        let r = run(&mut db, "set orders {status: 'void'} where id = 1", "", &[]);
        assert!(
            r.starts_with(
                r#"{"kind":"error","message":"bound statement `voided`, after `set` on `orders`, refused this write: unmet: no ledger line"#
            ),
            "{r}"
        );
        assert!(
            r.ends_with(r#","reason":"no ledger line","binding":"voided"}"#),
            "{r}"
        );
        let sql = "put orders {status: 'open'}; set orders {status: 'void'} where id = 1";
        let r = run(&mut db, sql, "", &[]);
        assert!(r.ends_with(r#","binding":"voided","at":1}"#), "{r}");
        assert!(run(&mut db, "get orders count", "", &[]).contains(":1"));
        let r = run(
            &mut db,
            "set orders {status: 'x'} where id = 1 require 2",
            "",
            &[],
        );
        assert!(!r.contains("binding"), "{r}");
    }

    /// A read answered under the shared lock is the answer `execute` gives.
    #[test]
    fn a_read_is_answered_as_by_execute() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection t (a int, e vector<2> @hnsw(l2)); put t [{a: 1, e: [1, 0]}, {a: 2, e: [0, 1]}]",
            "",
            &[],
        );
        let sql = "get t near e $1 limit 2; get t select a order a desc";
        let p = prepare(sql, "[[1, 0]]", &[]).unwrap();
        assert!(read_only(&p));
        let shared = answer(&query(&db, &p));
        assert_eq!(shared, run(&mut db, sql, "[[1, 0]]", &[]));
        assert!(shared.contains(r#"[{"a":2},{"a":1}]"#), "{shared}");
    }

    #[test]
    fn changes_name_what_landed() {
        let mut db = Database::new();
        run(&mut db, "create collection t (a int)", "", &[]);
        assert!(changes(&db, 0).contains("\"collections\":[\"t\"]"));
        let seq = db.change_seq();
        // A text whose last statement fails is put back whole: nothing to name.
        run(&mut db, "create collection u (a int)", "", &[]);
        let r = run(&mut db, "put t {a: 1}; put u {a: \"x\"}", "", &[]);
        assert!(r.contains("error"), "{r}");
        assert!(changes(&db, seq + 1).contains("\"collections\":[]"));
    }

    fn described(collections: &str, migrations: &str) -> String {
        format!(r#"{{"format":1,"collections":{collections},"migrations":{migrations}}}"#)
    }

    const TODOS: &str = r#"[{"name":"todos","fields":[{"name":"title","type":"text","required":true},{"name":"done","type":"bool","index":{"kind":"hash"}}]}]"#;

    /// The native library's way in wakes a statement bound to a write, in
    /// its block; a declared schema's migration writes what its text says
    /// and wakes none (`Database::unbound`).
    #[test]
    fn a_binding_wakes_at_the_native_way_in_and_a_migration_writes_unbound() {
        fennec_ql::install();
        const ITEMS: &str = r#"[{"name":"items","fields":[{"name":"n","type":"int"}]},{"name":"log","fields":[{"name":"n","type":"int"}]}]"#;
        let mut db = Database::new();
        schema(&mut db, &described(ITEMS, "[]"), true, None).unwrap();
        let ok = |r: String| assert!(!r.contains("error"), "{r}");
        ok(run(
            &mut db,
            "create statement mk after insert items as insert log {n: new.n}",
            "",
            &[],
        ));
        ok(run(&mut db, "insert items {n: 1}", "", &[]));
        let logged = |db: &mut Database| run(db, "get log count", "", &[]);
        assert!(
            logged(&mut db).contains(r#"{"count":1}"#),
            "{}",
            logged(&mut db)
        );
        let req = described(ITEMS, r#"["insert items {n: 2}"]"#);
        let o = schema(&mut db, &req, true, Some(9)).unwrap();
        assert!(o.applied && o.ran, "{o:?}");
        let items = run(&mut db, "get items count", "", &[]);
        assert!(items.contains(r#"{"count":2}"#), "{items}");
        assert!(
            logged(&mut db).contains(r#"{"count":1}"#),
            "{}",
            logged(&mut db)
        );
    }

    /// A database made from the description; opened again, nothing to do.
    #[test]
    fn a_description_makes_a_database_and_then_nothing() {
        let mut db = Database::new();
        let req = described(
            TODOS,
            r#"["alter collection todos rename field name to title"]"#,
        );
        let o = schema(&mut db, &req, true, Some(5)).unwrap();
        assert!(o.applied && !o.ran, "{o:?}");
        assert_eq!(o.migrations, [1]);
        assert_eq!(
            o.plan.statements,
            ["create collection todos (title text required, done bool @hash)"]
        );
        // Recorded, not run: the field it renames never was.
        assert_eq!(
            recorded(&mut db).unwrap(),
            [(
                1,
                "alter collection todos rename field name to title".into()
            )]
        );
        let seq = db.change_seq();
        let o = schema(&mut db, &req, true, Some(6)).unwrap();
        assert_eq!(o, Outcome::default());
        assert_eq!(db.change_seq(), seq);
    }

    /// A field added in the code is added; a field dropped is refused,
    /// with nothing written, until a migration says what it means.
    #[test]
    fn additions_apply_and_a_drop_waits_for_its_migration() {
        let mut db = Database::new();
        schema(&mut db, &described(TODOS, "[]"), true, None).unwrap();
        run(&mut db, "put todos {title: \"a\", done: false}", "", &[]);
        let more = r#"[{"name":"todos","fields":[{"name":"name","type":"text","required":true},{"name":"done","type":"bool","index":{"kind":"hash"}},{"name":"at","type":"timestamp","index":{"kind":"sorted"}}]}]"#;
        let seq = db.change_seq();
        let o = schema(&mut db, &described(more, "[]"), true, None).unwrap();
        assert!(!o.applied);
        let kinds: Vec<_> = o.plan.refusals.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, ["required_added", "field_not_declared"]);
        assert_eq!(db.change_seq(), seq);
        // The rename, as a migration: run once, recorded, and the rest applied.
        let req = described(
            more,
            r#"["alter collection todos rename field title to name"]"#,
        );
        let plan = schema(&mut db, &req, false, None).unwrap();
        assert!(
            !plan.applied && plan.ran && plan.plan.refusals.is_empty(),
            "{plan:?}"
        );
        assert_eq!(
            plan.plan.statements,
            ["alter collection todos add field at timestamp @sorted"]
        );
        assert_eq!(db.change_seq(), seq, "a plan writes nothing");
        let o = schema(&mut db, &req, true, Some(7)).unwrap();
        assert!(o.applied && o.ran, "{o:?}");
        let r = run(&mut db, "get todos select name, at", "", &[]);
        assert!(r.contains(r#"{"name":"a","at":null}"#), "{r}");
        assert_eq!(
            schema(&mut db, &req, true, Some(8)).unwrap(),
            Outcome::default()
        );
        // A migration changed after it ran is refused.
        let changed = described(
            more,
            r#"["alter collection todos rename field title to nom"]"#,
        );
        let e = schema(&mut db, &changed, true, None).unwrap_err();
        assert!(
            e.to_string().contains("not the one the database applied"),
            "{e}"
        );
    }

    /// A rebuild makes a field again as declared, its values kept.
    #[test]
    fn a_rebuild_changes_an_index() {
        let mut db = Database::new();
        let tags =
            r#"[{"name":"tags","fields":[{"name":"name","type":"text","index":{"kind":"hash"}}]}]"#;
        schema(&mut db, &described(tags, "[]"), true, None).unwrap();
        run(&mut db, "put tags [{name: \"b\"}, {name: \"a\"}]", "", &[]);
        let sorted = tags.replace(r#""kind":"hash""#, r#""kind":"sorted""#);
        let o = schema(&mut db, &described(&sorted, "[]"), true, None).unwrap();
        assert_eq!(o.plan.refusals[0].kind, "index_changed");
        let req = described(
            &sorted,
            r#"[{"rebuild":{"collection":"tags","field":"name"}}]"#,
        );
        let o = schema(&mut db, &req, true, None).unwrap();
        assert!(o.applied, "{o:?}");
        let r = run(&mut db, "explain get tags where name > \"a\"", "", &[]);
        assert!(r.contains("ordered index on name"), "{r}");
        let r = run(&mut db, "get tags select name order name", "", &[]);
        assert!(r.contains(r#"[{"name":"a"},{"name":"b"}]"#), "{r}");
        let again = schema(&mut db, &req, true, None).unwrap();
        assert_eq!(again, Outcome::default());
    }

    /// Followed, nothing is written and only what the code lacks is told.
    #[test]
    fn a_followed_database_is_compared_only() {
        let mut db = Database::new();
        run(
            &mut db,
            "create collection todos (title text required, done bool @hash, extra int)",
            "",
            &[],
        );
        let o = follow(&db, &described(TODOS, "[]")).unwrap();
        assert_eq!(o, Outcome::default());
        let more = TODOS.replace(
            r#"{"name":"done""#,
            r#"{"name":"due","type":"timestamp"},{"name":"done""#,
        );
        let o = follow(&db, &described(&more, "[]")).unwrap();
        assert_eq!(o.plan.refusals[0].kind, "field_missing");
        assert!(o.plan.statements.is_empty() && !o.applied);
    }

    /// integrations/schema-golden.json, which every SDK that declares a
    /// schema is held to (`web/schema-golden.mjs` writes it): each
    /// declaration's description reads, and each plan is the one the
    /// engine makes here, natively, of the same database and description.
    #[test]
    fn the_schema_golden_file_is_the_engines() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../integrations/schema-golden.json"
        );
        let golden = json::parse_json(&std::fs::read_to_string(path).unwrap()).unwrap();
        let list = |key: &str| match golden.member(key) {
            Some(Value::List(l)) => l.clone(),
            _ => panic!("no {key}"),
        };
        let text = |v: &Value, key: &str| {
            v.member(key)
                .and_then(Value::as_text)
                .unwrap_or("")
                .to_string()
        };
        let (mut read, mut planned) = (0, 0);
        for case in list("declarations") {
            let Some(c) = case.member("collection") else {
                continue;
            };
            let one = format!(r#"{{"format":1,"collections":[{}]}}"#, json::to_string(c));
            let d =
                declared::parse(&one).unwrap_or_else(|e| panic!("{}: {e}", text(&case, "name")));
            // Described again, it reads as the same collection; written as
            // FennecQL, the declaration's text and the engine's both read as it.
            assert_eq!(
                declared::parse(&declared::describe(&d.collections))
                    .unwrap()
                    .collections,
                d.collections
            );
            let written = fennec_ql::schema_text(&text(&case, "fennecql")).unwrap();
            assert_eq!(written, d.collections, "{}", text(&case, "name"));
            assert_eq!(
                fennec_ql::schema_text(&declared::fennecql(&d.collections)).unwrap(),
                d.collections
            );
            read += 1;
        }
        // A schema written as FennecQL: what an empty database is made with, or the refusal.
        let mut texts = 0;
        for case in list("texts") {
            let name = text(&case, "name");
            let request = format!(
                r#"{{"format":1,"fennecql":{}}}"#,
                json::to_string(case.member("fennecql").unwrap())
            );
            match (
                schema(&mut Database::new(), &request, false, None),
                case.member("error"),
            ) {
                (Ok(o), None) => {
                    let made = json::parse_json(&o.json()).unwrap();
                    assert_eq!(
                        made.member("statements"),
                        case.member("statements"),
                        "{name}"
                    );
                }
                (Err(e), Some(want)) => {
                    assert_eq!(e.to_string(), want.as_text().unwrap(), "{name}")
                }
                (got, _) => panic!("{name}: {got:?}"),
            }
            texts += 1;
        }
        for case in list("plans") {
            let name = text(&case, "name");
            let mut db = Database::new();
            if let Some(Value::List(statements)) = case.member("db") {
                for s in statements {
                    let r = run(&mut db, s.as_text().unwrap(), "", &[]);
                    assert!(!r.contains("\"error\""), "{name}: {r}");
                }
            }
            let seq = db.change_seq();
            let description = json::to_string(case.member("description").unwrap());
            let o = schema(&mut db, &description, false, None);
            // The same schema as FennecQL text plans the same.
            let mut as_text = format!(
                r#"{{"format":1,"fennecql":{}"#,
                json::to_string(case.member("fennecql").unwrap())
            );
            if let Some(m) = case
                .member("description")
                .and_then(|d| d.member("migrations"))
            {
                as_text.push_str(&format!(r#","migrations":{}"#, json::to_string(m)));
            }
            as_text.push('}');
            let t = schema(&mut db, &as_text, false, None);
            assert_eq!(db.change_seq(), seq, "{name}: a plan writes nothing");
            match (o, t, case.member("error")) {
                (Err(e), Err(f), Some(want)) => {
                    assert_eq!(e.to_string(), want.as_text().unwrap(), "{name}");
                    assert_eq!(f.to_string(), e.to_string(), "{name}");
                }
                (Ok(o), Ok(t), None) => {
                    assert_eq!(t, o, "{name}");
                    let made = json::parse_json(&o.json()).unwrap();
                    let mut want = case.member("plan").unwrap().clone();
                    if let Value::Object(m) = &mut want {
                        m.push(("applied".into(), Value::Bool(false)));
                        m.push(("kind".into(), Value::Text("schema".into())));
                        m.sort_by(|a, b| a.0.cmp(&b.0));
                    }
                    assert_eq!(made, want, "{name}");
                }
                (o, t, _) => panic!("{name}: {o:?} / {t:?}"),
            }
            planned += 1;
        }
        assert!(texts > 10, "{texts} texts");
        assert!(
            read > 10 && planned > 10,
            "{read} declarations, {planned} plans"
        );
    }

    /// A schema's named statements planned against the database's by their
    /// trees: one it lacks its `create`, one written otherwise and the same
    /// nothing, one changed its `create or replace` where it keeps the
    /// contract and a refusal where not; following, each held to be there
    /// and the same. Applied, the plan defines what it planned.
    #[test]
    fn a_schemas_statements_are_planned_by_their_trees() {
        fennec_ql::install();
        let collections = "create collection accounts (owner text @hash, balance int);\n";
        let mine = "create statement mine() claims (sub text) as \
                    get accounts select id where owner = $jwt.sub";
        let request = |statements: &str| {
            let text = format!("{collections}{statements}");
            let mut r = String::from(r#"{"format": 1, "fennecql": "#);
            fennec_core::json::escape_into(&mut r, &text);
            r.push('}');
            r
        };
        let mut db = Database::new();
        exec(&mut db, collections, &[]).unwrap();
        let plan = |db: &Database, s: &str| schema_plan(db, &request(s));
        assert_eq!(plan(&db, mine).statements, [mine]);
        let followed = follow(&db, &request(mine)).unwrap().plan;
        assert_eq!(followed.refusals[0].kind, "statement_missing");
        // Applied, the plan defines it.
        schema(&mut db, &request(mine), true, None).unwrap();
        assert!(db.statements().get("mine").is_some());
        let written_otherwise = mine.replace(" as ", "\n  -- the caller's\n  as ");
        assert_eq!(plan(&db, &written_otherwise), declared::Plan::default());
        let kept = mine.replace("select id", "select id order id");
        assert_eq!(
            plan(&db, &kept).statements,
            [kept.replace("create statement", "create or replace statement")]
        );
        assert_eq!(
            follow(&db, &request(&kept)).unwrap().plan.refusals[0].kind,
            "statement_changed"
        );
        let wider = mine.replace("select id", "select id, balance");
        let p = plan(&db, &wider);
        assert!(p.statements.is_empty());
        assert_eq!(p.refusals[0].kind, "statement_contract_changed");
        assert_eq!(p.refusals[0].collection, "mine");
    }

    /// [`schema`]'s plan, nothing applied.
    fn schema_plan(db: &Database, request: &str) -> declared::Plan {
        let d = read(request).unwrap();
        let mut plan = declared::plan(&schemas(db), &d.collections, declared::Mode::Apply);
        declared::plan_statements(&mut plan, db.statements(), &d, declared::Mode::Apply);
        plan
    }

    /// [`unrecorded`] is [`schema`]'s own reading of the record: the
    /// migrations it runs (or records unrun) and whether it runs them, on
    /// a database holding none of its own collections, one holding some
    /// and nothing recorded, and one with a migration recorded.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unrecorded_is_what_schema_runs() {
        // The first `n` migrations, and the collections they lead to.
        let described = |n: usize| {
            let all = [
                "alter collection t add field b int",
                "create collection u (x int)",
            ];
            let made = [
                "create collection t (a int, b int)",
                "create collection u (x int)",
            ];
            let texts: Vec<String> = all[..n].iter().map(|t| format!("{t:?}")).collect();
            format!(
                r#"{{"format":1,"fennecql":"{}","migrations":[{}]}}"#,
                made[..n].join("; "),
                texts.join(",")
            )
        };
        let mut fresh = Database::new();
        let mut held = Database::new();
        run(&mut held, "create collection t (a int)", "", &[]);
        let mut moved = Database::new();
        run(&mut moved, "create collection t (a int)", "", &[]);
        assert!(
            schema(&mut moved, &described(1), true, None)
                .unwrap()
                .applied
        );
        for (db, want) in [
            (&mut fresh, (0..2, false)),
            (&mut held, (0..2, true)),
            (&mut moved, (1..2, true)),
        ] {
            let d = read(&described(2)).unwrap();
            let texts = declared::migration_texts(&d).unwrap();
            let (pending, runs) = unrecorded(db, &texts).unwrap();
            assert_eq!((pending.clone(), runs), want);
            let o = schema(db, &described(2), false, None).unwrap();
            let numbers: Vec<usize> = pending.map(|i| i + 1).collect();
            assert_eq!((o.migrations, o.ran), (numbers, runs));
        }
    }
}
// No files in the browser, nor a command line: compiled out of the module
// rather than left for the linker to drop, since dead code still moved its
// inlining.
#[cfg(not(target_arch = "wasm32"))]
pub mod given;
#[cfg(not(target_arch = "wasm32"))]
pub mod held;
#[cfg(not(target_arch = "wasm32"))]
pub mod lock;
#[cfg(feature = "sync")]
pub mod sync;
