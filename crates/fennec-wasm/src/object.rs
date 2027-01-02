//! A Durable Object's module (`make wasm-object`, the `object` feature): what
//! a `fennec-server` answers the body of an HTTP request, answered in the
//! module, and what a database is held to there.
//!
//! **The body goes in as it came and the answer comes out as it goes.** An
//! object that read a body in JavaScript and handed the module a text and its
//! parameters lost what JavaScript cannot hold: an int past 2^53 rounded on
//! its way in and on its way out, a list's `1.0` beside its `1`. Here the
//! module reads the bytes the client sent and writes those it is sent.
//!
//! **A small writer of its own.** `fennec-http`'s answers are written into a
//! connection's buffers, under locks, with a server's headers, spans and
//! counts; taken out of it for this, the server's hot path would have paid.
//! What decides an answer is the engine's and the parser's, shared already;
//! what is written again here is the envelope, and `parity.test.js`
//! (`integrations/cloudflare/`) sends one list of requests to both and holds
//! every status and every byte to the server's
//! (`docs/design/js-client.md#an-objects-own-module`).

use super::*;
use fennec_core::engine::{self, CallRead, Callee, Landing, Limit};
use fennec_core::named::{Args, Call};
use fennec_core::query::{spare, Expr, Params};
use fennec_core::schema::IndexKind;
use std::sync::atomic::AtomicU64;

// ------------------------------------------------------------ the limits

/// What `fennec_hold` holds a database to, each 0 for nothing.
#[derive(Clone, Default)]
pub(crate) struct Held {
    /// The bytes of a read's answer, a server's `--http-max-answer-bytes`.
    answer: usize,
    /// The rows one request's statements may examine, `--request-max-rows`.
    rows: usize,
    /// The bytes of the live records, every collection's.
    data: u64,
    /// Whose the keys kept are.
    tally: Arc<Mutex<Tally>>,
}

impl Held {
    /// The limits held over blocks landing on `db`, from as it stands: as it
    /// opens, at `fennec_hold`, and again after a load, whose database is
    /// another.
    pub(crate) fn on(&self, db: &mut Database) {
        db.set_limit(Some(live_limit(self.data, db)));
    }

    /// The most a read's answer may be.
    fn most(&self) -> usize {
        match self.answer {
            0 => usize::MAX,
            n => n,
        }
    }

    /// The most the keys kept may take, beside the bytes the database is held
    /// to: a quarter of them, a half of it the database's own token's and the
    /// other its callers' with claims, some 16 000 and 9 500 keys at 10 MB. Of
    /// that a tenth is one caller's at most, and always one answer as long as is
    /// kept: with one share for all, a few hundred calls of one caller filled it
    /// with their answers, and for a day no key was taken of another caller's or
    /// the owner's.
    fn keys(&self) -> Shares {
        let half = (self.data / 8).max(32 << 10);
        Shares {
            half,
            one: (half / 10).max(KEPT_BODY as u64 + 1024).min(half),
        }
    }
}

/// What the memory keeps free of what is held as a block that adds lands, and
/// what a load lists the ids in again ([`opens_again`]): the 4 MiB held aside,
/// the module's own 2, and what a load leaves in pieces, which came to 7.6 MB at
/// most over what it held at its height.
const TO_OPEN: usize = 8 << 20;

/// What of the memory is never a statement's: the reserve, and the module's own.
const ASIDE: usize = 6 << 20;

/// Whether what is stored, and `adds` bytes with it, would open again in as
/// much memory.
///
/// A load holds what is stored whole and makes the rest beside it, which is no
/// more than the module holds beside its own records: it makes no index but the
/// graphs, of the vectors a document holds last alone. So it takes what is held
/// now with the bytes stored in the place of the records held
/// (`Database::stored_and_held`), and never less than what is held: a compact
/// still has to be made of it. Counted as what is held alone, 3 000 rows of 768
/// dimensions written over 10 750 times, 42 MB stored, opened no more.
///
/// Beside that a load doubles its lists with all of it there, where the writes
/// doubled them with half, and lays the ids out again beside the ids, in the
/// pieces their doubling left (`Database::lists_again`): filled to the memory's
/// end by writes each answered 200, a database of 2 097 000 small rows did not
/// open in the 64 MiB it was written in, nor one of 1 899 000 with 8 bytes a row
/// kept.
fn opens_again(db: &Database, adds: u64) -> bool {
    #[cfg(target_arch = "wasm32")]
    let more = {
        let (stored, held) = db.stored_and_held(adds);
        db.lists_again().saturating_add(stored.saturating_sub(held))
    };
    // Natively the tests' alone, whose memory has no bound.
    #[cfg(not(target_arch = "wasm32"))]
    let more = {
        let _ = (db, adds);
        0
    };
    RESERVE.spares(TO_OPEN.saturating_add(more))
}

/// The bytes kept keys take (`_idempotency`).
fn keys_bytes(db: &Database) -> u64 {
    db.collection(KEYS)
        .map_or(0, |c| c.store.live_bytes() as u64)
}

/// The refusal of a block the memory has no room for, in the words a [`Limit`]
/// refuses with.
fn no_room_to_open() -> String {
    words(&engine::refused()).to_string()
}

/// A block that leaves the database past `most` bytes refused -- its live
/// records', its schemas' and its statements', 0 for no limit -- or its memory
/// without room to open it again ([`opens_again`]), but one that only takes away
/// ([`Landing::grows`]); and one that leaves no more bytes than there were is
/// not past them: a database over its limit, as one restored so, is deleted
/// from, dropped from and set to less, its way back under. The keys are counted apart
/// ([`Held::keys`]): counted here, a user's calls that changed nothing, each
/// under a key of its own, filled the database, and its owner, with no row to
/// delete, could write none for a day.
fn live_limit(most: u64, db: &Database) -> Limit {
    let rows = |db: &Database| db.live_bytes().saturating_sub(keys_bytes(db));
    let declared = AtomicU64::new(db.declared_bytes());
    let last = AtomicU64::new(rows(db) + declared.load(Relaxed));
    // The bytes the rows came to where their indexes were last found to have no
    // room, and what the module held then: not built again, for a second and more,
    // at each write after it, while the rows are no fewer and the memory no freer.
    #[cfg(target_arch = "wasm32")]
    let unread = (AtomicU64::new(u64::MAX), AtomicU64::new(0));
    Arc::new(move |db: &Database, landing: &Landing| {
        // Counted again only where one changed: a walk of every field.
        let now = match declares(landing) {
            true => db.declared_bytes(),
            false => declared.load(Relaxed),
        };
        let live = rows(db) + now;
        if landing.grows && most > 0 && live > most && live > last.load(Relaxed) {
            // A quota's refusal names its kind before its words, which a
            // server answers apart (`fennec_http::quota::split`).
            return Err(format!(
                "{BYTES}the write would take the database past its limit of {most} bytes: \
                 delete rows, or raise the limit"
            ));
        }
        #[cfg(target_arch = "wasm32")]
        if landing.grows {
            let used = RESERVE.used.load(Relaxed) as u64;
            let still = live >= unread.0.load(Relaxed)
                && used.saturating_add(1 << 20) > unread.1.load(Relaxed);
            // In a larger memory too, where its own could be read.
            let aside = TO_OPEN - ASIDE + RESERVE.beyond.load(Relaxed);
            if still || !db.readable(aside) {
                if !still {
                    unread.0.store(live, Relaxed);
                    unread.1.store(used, Relaxed);
                }
                return Err(
                    "the module's memory has no room for the indexes the rows would be \
                     read by: delete rows, or raise the memory"
                        .into(),
                );
            }
        }
        if landing.grows && !opens_again(db, landing.adds) {
            return Err(no_room_to_open());
        }
        declared.store(now, Relaxed);
        last.store(live, Relaxed);
        Ok(())
    })
}

/// Whether a block changed what is declared.
fn declares(landing: &Landing) -> bool {
    #[cfg(target_arch = "wasm32")]
    return landing.declares;
    // Natively the tests' alone, whose blocks do not say.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = landing;
        true
    }
}

/// How the engine's refusal of a block past the bytes begins.
const BYTES: &str = "bytes: ";

/// Holds the database to `answer` bytes a read's answer, `rows` rows a
/// request's statements examine and `data` bytes of live records, each 0 for
/// none: a read's rows and a request's are held in `fennec_request`, the
/// bytes at every block that lands, whichever call made it. Asked again, the
/// limits are these alone.
#[no_mangle]
pub extern "C" fn fennec_hold(handle: u32, answer: f64, rows: f64, data: f64) {
    with_slot(handle, |s| {
        // Saturated, as a cast of a float is: a `usize` is all the module's
        // memory, and none is ever past it.
        s.held = Held {
            answer: answer as usize,
            rows: rows as usize,
            data: data as u64,
            tally: Arc::default(),
        };
        s.held.on(&mut s.db);
    });
}

/// Says the bytes the database is to open in, and those the module's memory can
/// truly grow to, which its host makes and the module cannot ask. A write is
/// held to the first ([`opens_again`]), a read and a compact to the second: a
/// database that no longer opens in its own memory is compacted in a larger one,
/// and asked by its own that compact was refused, the database left there. And
/// `a` to `d`, a number drawn at random, which the module cannot draw: what its
/// maps hash by, so that no caller can write keys that share a hash
/// (`maps::keyed`). Said before a database is opened.
#[no_mangle]
pub extern "C" fn fennec_bound(bytes: f64, room: f64, a: u32, b: u32, c: u32, d: u32) {
    RESERVE.bound.store(bytes as usize, Relaxed);
    RESERVE.beyond.store((room - bytes) as usize, Relaxed);
    #[cfg(target_arch = "wasm32")]
    fennec_core::maps::keyed::draw([a, b, c, d]);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (a, b, c, d);
}

/// What a database opened in this module begins with: held to nothing, the
/// reader of its stored statements installed, which an open and a definition
/// read them with. `db`'s blocks are asked of the memory from the first.
pub(crate) fn opened(db: &mut Database) -> Held {
    fennec_ql::install();
    #[cfg(target_arch = "wasm32")]
    engine::set_asks(
        |n| RESERVE.fits(n.saturating_add(ASIDE)),
        || RESERVE.take(core::arch::wasm32::memory_size(0)),
    );
    let held = Held::default();
    held.on(db);
    held
}

// ------------------------------------------------------------ the answer

/// The bytes in front of an answer's body: its length after the first four,
/// then its status (`u16`), what [`WROTE`], [`REPLAYED`] and [`SEQ`] say (a
/// byte, and one of 0), and the change it was answered at (`f64`).
const HEAD: usize = 16;

/// Something landed, for the host to store before the answer goes.
const WROTE: u8 = 1;
/// The answer is the one kept for its key, a server's `Idempotent-Replayed`.
const REPLAYED: u8 = 2;
/// The answer names the change it was answered at, a server's `Fennec-Seq`.
const SEQ: u8 = 4;

/// An answer: its body behind [`HEAD`] bytes of room, so that it is written
/// where it is handed over.
struct Answer {
    status: u16,
    body: String,
    seq: bool,
    replayed: bool,
}

/// A body begun, room for what goes in front of it.
fn begun() -> String {
    "\0".repeat(HEAD)
}

impl Answer {
    fn json(status: u16, body: String) -> Answer {
        Answer {
            status,
            body,
            seq: false,
            replayed: false,
        }
    }

    /// The answer naming the change the database stands at, as a server's
    /// write and a call do.
    fn at_change(mut self) -> Answer {
        self.seq = self.status < 300;
        self
    }

    /// `{"error":...}` under `status`.
    fn refused(status: u16, why: &str) -> Answer {
        let mut out = begun();
        out.push_str("{\"error\":");
        json::escape_into(&mut out, why);
        out.push('}');
        Answer::json(status, out)
    }

    /// The buffer the host reads, `seq` the change the database stands at.
    fn handed(self, wrote: bool, seq: u64) -> *mut u8 {
        let mut bytes = self.body.into_bytes();
        let len = bytes.len().saturating_sub(4) as u32;
        let mut flags = 0;
        for (yes, flag) in [(wrote, WROTE), (self.replayed, REPLAYED), (self.seq, SEQ)] {
            if yes {
                flags |= flag;
            }
        }
        let mut head = [0u8; HEAD];
        head[..4].copy_from_slice(&len.to_le_bytes());
        head[4..6].copy_from_slice(&self.status.to_le_bytes());
        head[6] = flags;
        head[8..].copy_from_slice(&(seq as f64).to_le_bytes());
        bytes[..HEAD].copy_from_slice(&head);
        // A box of exactly its length, which `fennec_free` frees with the
        // layout it was made with, as `fennec_drain`'s.
        Box::into_raw(bytes.into_boxed_slice()).cast::<u8>()
    }
}

/// An engine error's HTTP status, `fennec_http::api::status_of`'s.
fn status_of(e: &Error) -> u16 {
    match e {
        Error::NotFound(_) => 404,
        Error::Exists(_) | Error::Duplicate(_) => 409,
        Error::Unmet(_) => 412,
        Error::Query(m) if m.starts_with(json::PAST_ANSWER) => 413,
        Error::Type(_) | Error::Query(_) => 400,
        Error::Corrupt(_) | Error::Io(_) | Error::Plugin(_) => 500,
        Error::ReadOnly(_) | Error::Denied(_) => 403,
        Error::Quota(_) => 507,
    }
}

/// `e`'s words as a server says them, `fennec_http::api::words`'s: without
/// their kind, which an answer's status says, but for a name that is not
/// there, or is there already, told after it. A statement that is broken and
/// a write that would wake one are told in a sentence, and those are as they
/// are; a server's third, of a write a statement bound to it refused, is a
/// scoped token's, and a caller with claims is told of its call alone
/// ([`told`]).
fn words(e: &Error) -> std::borrow::Cow<'_, str> {
    // Looked for in the bytes: `str::contains` of a text brings the panic of a
    // `str` sliced off a boundary into the module (tools/module_bytes.py).
    let broken = |m: &str| m.as_bytes().windows(12).any(|w| w == b" is broken: ");
    match e {
        Error::NotFound(m) | Error::Exists(m) if !broken(m) => e.to_string().into(),
        _ => e.message().into(),
    }
}

/// `e` as a server answers it: its words, a `require`'s reason and a quota's
/// name beside them.
fn refusal(e: &Error) -> Answer {
    let words = &*words(e);
    let quota = words
        .strip_prefix(BYTES)
        .filter(|_| matches!(e, Error::Quota(_)));
    let mut a = Answer::refused(status_of(e), quota.unwrap_or(words));
    a.body.pop();
    if let Some(r) = e.reason() {
        a.body.push_str(",\"reason\":");
        json::escape_into(&mut a.body, r);
    }
    if quota.is_some() {
        a.body.push_str(",\"quota\":\"bytes\"");
    }
    a.body.push('}');
    a
}

/// A `/batch` stopped at line `at` by `e`, `completed` lines of it left
/// made: the kind said before the words there, as a server says it.
fn stopped(e: &Error, completed: usize, at: usize) -> Answer {
    stopped_as(status_of(e), &e.to_string(), e.reason(), completed, at)
}

fn stopped_as(
    status: u16,
    words: &str,
    reason: Option<&str>,
    completed: usize,
    at: usize,
) -> Answer {
    // Without a 507's kind, a quota's as a server has it and the memory's too:
    // `quota: the module's memory ..` named a quota where there is none.
    let words = words.strip_prefix("quota: ").unwrap_or(words);
    let quota = words.strip_prefix(BYTES);
    let mut a = Answer::refused(status, quota.unwrap_or(words));
    a.body.pop();
    if quota.is_some() {
        a.body.push_str(",\"quota\":\"bytes\"");
    }
    a.body
        .push_str(&format!(",\"completed\":{completed},\"at\":{at}"));
    if let Some(r) = reason {
        a.body.push_str(",\"reason\":");
        json::escape_into(&mut a.body, r);
    }
    a.body.push('}');
    a
}

/// Why an answer was not written: past the bytes it may take, or the memory
/// had no room for it.
enum Unwritten {
    Past,
    NoRoom,
}

/// `rs` as JSON after what `out` holds, which holds at most `most` bytes in
/// all.
fn rows_into(
    out: &mut String,
    rs: &fennec_core::query::ResultSet,
    most: usize,
) -> std::result::Result<(), Unwritten> {
    if !json::rows_array_within(out, rs, most) {
        return Err(Unwritten::Past);
    }
    // Let go of where the memory had no room for it: what was begun is
    // never empty.
    match out.is_empty() {
        true => Err(Unwritten::NoRoom),
        false => Ok(()),
    }
}

/// What a statement answered, as `/query` answers it: rows held to `most`
/// bytes of body.
fn rendered(r: &Response, most: usize) -> std::result::Result<Answer, Unwritten> {
    let mut out = begun();
    match r {
        Response::Rows(rs) => {
            let most = most.saturating_add(HEAD);
            if rs.facets.is_empty() {
                rows_into(&mut out, rs, most)?;
            } else {
                out.push_str("{\"rows\":");
                rows_into(&mut out, rs, most)?;
                json::facets_into(&mut out, rs);
                out.push('}');
            }
            if out.len() > most {
                return Err(Unwritten::Past);
            }
        }
        Response::Affected(n) => out.push_str(&format!("{{\"affected\":{n}}}")),
        Response::Ok(m) => {
            out.push_str("{\"message\":");
            json::escape_into(&mut out, m);
            out.push('}');
        }
        Response::Schemas(list) => schemas_into(&mut out, list),
    }
    Ok(Answer::json(200, out))
}

/// A line's answer in a `/batch`'s, held to `most` bytes of `out`.
fn line_into(out: &mut String, r: &Response, most: usize) -> std::result::Result<(), Unwritten> {
    match r {
        Response::Rows(rs) => {
            out.push_str("{\"rows\":");
            rows_into(out, rs, most)?;
            json::facets_into(out, rs);
            out.push('}');
        }
        Response::Affected(n) => out.push_str(&format!("{{\"affected\":{n}}}")),
        Response::Ok(m) => {
            out.push_str("{\"message\":");
            json::escape_into(out, m);
            out.push('}');
        }
        Response::Schemas(list) => {
            out.push_str("{\"collections\":");
            schemas_into(out, list);
            out.push('}');
        }
    }
    match out.len() > most {
        true => Err(Unwritten::Past),
        false => Ok(()),
    }
}

/// The collections as `collections` answers them, `GET /`'s and every
/// client's reading of a schema.
fn schemas_into(out: &mut String, list: &[Schema]) {
    let text = |out: &mut String, member: &str, s: &str| {
        out.push_str(member);
        json::escape_into(out, s);
    };
    out.push('[');
    for (i, s) in list.iter().enumerate() {
        text(
            out,
            if i > 0 { ",{\"name\":" } else { "{\"name\":" },
            &s.name,
        );
        out.push_str(",\"fields\":[");
        for (j, f) in s.fields.iter().enumerate() {
            text(
                out,
                if j > 0 { ",{\"name\":" } else { "{\"name\":" },
                &f.name,
            );
            text(out, ",\"type\":", &f.ty.name());
            out.push_str(",\"index\":");
            match &f.index {
                IndexKind::None => out.push_str("null"),
                IndexKind::Hash { unique: false } => text(out, "", "hash"),
                IndexKind::Hash { unique: true } => text(out, "", "unique"),
                IndexKind::Sorted { ttl: None } => text(out, "", "sorted"),
                IndexKind::Sorted { ttl: Some(ms) } => text(
                    out,
                    "",
                    &format!("ttl({})", fennec_core::schema::ttl_text(*ms)),
                ),
                IndexKind::Vector(v) => text(
                    out,
                    "",
                    &format!(
                        "hnsw({}, m={}, ef_search={}{})",
                        v.metric.name(),
                        v.m,
                        v.ef_search,
                        v.quant_arg()
                    ),
                ),
                IndexKind::Text(t) => text(out, "", &format!("text({})", t.args())),
                IndexKind::Inverted => text(out, "", "inverted"),
                IndexKind::Geo => text(out, "", "geo"),
            }
            if let Some(t) = f.beside {
                text(out, ",\"also\":", &format!("text({})", t.args()));
            }
            out.push_str(match f.required {
                true => ",\"required\":true",
                false => ",\"required\":false",
            });
            if let Some(c) = f.collate {
                text(out, ",\"collate\":", c.name());
            }
            if f.nocase {
                out.push_str(",\"nocase\":true");
            }
            out.push('}');
        }
        out.push(']');
        json::composites_into(out, s);
        out.push('}');
    }
    out.push(']');
}

// ----------------------------------------------------------- the request

/// A `/query`'s body, or a line of a `/batch`'s: its statement and its
/// parameters.
struct Asked<'a> {
    body: &'a str,
    text: String,
    stmt: Statement,
    params: Vec<Value>,
    /// The places its text names of a list handed with it.
    named: Params,
}

/// The `params` of a body's members, taken from them: a list, or nothing.
fn listed(members: &mut Vec<(String, Value)>) -> Result<Vec<Value>> {
    let given = members.iter().position(|(k, _)| k == "params");
    match given.map(|i| members.remove(i).1) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(none)) if none.is_empty() => Ok(Vec::new()),
        Some(Value::List(items)) => Ok(items),
        Some(_) => Err(Error::Query(json::PARAMS_LIST.into())),
    }
}

/// The bytes a copy of `v` takes.
fn weighs(v: &Value) -> usize {
    match v {
        Value::Text(t) => whole(t.len()),
        Value::Vector(x) => whole(std::mem::size_of_val(x.as_slice())),
        Value::List(items) => {
            whole(std::mem::size_of_val(items.as_slice())) + items.iter().map(weighs).sum::<usize>()
        }
        Value::Object(members) => {
            let each = members.iter().map(|(k, v)| whole(k.len()) + weighs(v));
            whole(std::mem::size_of_val(members.as_slice())) + each.sum::<usize>()
        }
        _ => 0,
    }
}

/// The refusal of what takes `times` pieces of `n` bytes more than is held, where
/// the memory has no room for them: by what is held, and as pieces, made, looked
/// at, or the compiler makes none, and let go of, since a memory at its bound may
/// hold them in no piece as long. What the reserve holds is not asked for.
fn holds(n: usize, times: usize) -> Result<()> {
    let all = n.saturating_mul(times);
    if all < RESERVE_LEN / 4 * 3 {
        return Ok(());
    }
    let piece = |_| {
        let mut c: Vec<u8> = Vec::new();
        c.try_reserve_exact(n).is_ok().then_some(c)
    };
    let held = RESERVE.spares(all.saturating_add(ASIDE)) && {
        let pieces: Option<Vec<_>> = (0..times).map(piece).collect();
        std::hint::black_box(&pieces).is_some()
    };
    match held {
        true => Ok(()),
        false => Err(no_room()),
    }
}

/// A parse's refusal as a server words it, its kind said twice. The memory's
/// own, which no server's parse makes, is told as one: a 507, not a 400 of the
/// text's.
fn unparsed(e: Error) -> Error {
    match e {
        Error::Quota(_) => e,
        e => Error::Query(e.to_string()),
    }
}

impl<'a> Asked<'a> {
    /// `fennec_http::api::parse_query`, without the server's cache of texts:
    /// `query`, or else `sql`, and `params`, a list whose elements keep their
    /// types, and nothing beside them. An option it does not know would be a
    /// write made without it: `"require": 1` beside a `del` deleted every row.
    fn read(body: &'a str) -> Result<Asked<'a>> {
        let mut members = json::parse_object_listing(body, "params")?;
        let params = listed(&mut members)?;
        let unread = |(k, _): &&(String, Value)| !matches!(k.as_str(), "query" | "sql");
        if let Some((name, _)) = members.iter().find(unread) {
            return Err(Error::Query(format!(
                "a body holds `query` and `params`, not `{name}`"
            )));
        }
        // Both its names, one of them null or empty, as a client that writes
        // out both sends it.
        if members.len() > 1 {
            members.retain(|(_, v)| {
                !matches!(v, Value::Null) && !matches!(v, Value::Text(t) if t.is_empty())
            });
        }
        if members.len() > 1 {
            let why = "a body names its statement once: `query` or `sql`";
            return Err(Error::Query(why.into()));
        }
        let text = match members.pop() {
            Some((_, Value::Text(t))) => t,
            Some(_) => return Err(Error::Query("`query` must be text".into())),
            None => return Err(Error::Query("`query` is required".into())),
        };
        let (stmt, named) = fennec_ql::parser::parse_one_naming(&text).map_err(unparsed)?;
        // As `fennec_abi::prepare`: refused where reading it gave the
        // reserve up, the statement never run.
        #[cfg(target_arch = "wasm32")]
        engine::read_on()?;
        Ok(Asked {
            body,
            text,
            stmt,
            params,
            named,
        })
    }

    /// `fennec_http::api::alone`: a text sent alone, its list its own, a value
    /// for each place it names and none besides but an empty list. One a replica
    /// sent (`replicas`, [`Sent::replicas`]) is asked for a missing value alone.
    fn alone(&mut self, db: &Database, replicas: bool) -> Result<()> {
        match replicas {
            true => self.named.found(self.params.len())?,
            false => {
                let stmts = std::slice::from_ref(&self.stmt);
                fennec_ql::held(&self.text, stmts, self.named, &self.params)?;
            }
        }
        self.exactly(db)
    }

    /// Whether the memory holds the copies a statement makes of its values,
    /// refused before it runs where it does not. A call holds three beside the
    /// body's -- an argument as its kind reads it, bound to its name, and as its
    /// field keeps it -- and another statement as many as it says
    /// (`engine::copies`): each made whole, with nothing asked between. The 16
    /// bytes a value takes are eight times a body of `1,1,1`: under 1 MB of it
    /// stopped a full module. Asked once its key was looked for: the asking may
    /// give the reserve up, and a module short of it finds no key.
    fn copies(&self) -> Result<()> {
        if self.body.len() < 64 << 10 {
            return Ok(());
        }
        let of = match &self.stmt {
            Statement::Call(_) => vec![3; self.params.len()],
            stmt => engine::copies(stmt, self.params.len()),
        };
        // The most any is copied, and what a copy of each that is takes.
        let times = of.iter().copied().max().unwrap_or(0);
        let some = of.iter().zip(&self.params).filter(|(n, _)| **n > 0);
        let n: usize = some.map(|(_, v)| weighs(v)).sum();
        holds(n, times)
    }

    /// The lists of numbers a json field is handed read again as they were
    /// written, `fennec_http::api::exactly`: from the text, and from the
    /// body's parameters.
    fn exactly(&mut self, db: &Database) -> Result<()> {
        let vectored =
            self.stmt.reads_vectors() || self.params.iter().any(fennec_core::query::holds_vector);
        if !vectored {
            return Ok(());
        }
        let mut need = db.exactly(&self.stmt);
        need.settle(&self.params);
        if need.text {
            let mut read = fennec_ql::parse_exact(&self.text).map_err(unparsed)?;
            match read.len() {
                1 => self.stmt = read.remove(0),
                n => {
                    let why = format!("expected a single statement, found {n}");
                    return Err(unparsed(Error::Query(why)));
                }
            }
        }
        if !need.params.is_empty() {
            for (i, v) in json::exact_params(self.body, Some("params"), &need.params)? {
                if let Some(p) = self.params.get_mut(i) {
                    *p = v;
                }
            }
        }
        Ok(())
    }

    /// The refusal of a change to a collection of the database's own,
    /// `fennec_http::access::own_refused`.
    fn own_refused(&self) -> Result<()> {
        let name = match &self.stmt {
            Statement::Put { collection, .. }
            | Statement::Update { collection, .. }
            | Statement::Delete { collection, .. }
            | Statement::CreateIndex { collection, .. }
            | Statement::CreateComposite { collection, .. }
            | Statement::DropComposite { collection, .. }
            | Statement::AlterCollection { collection, .. } => collection,
            Statement::CreateCollection { schema, .. } => &schema.name,
            Statement::DropCollection { name, .. } => name,
            Statement::Compact(Some(name)) => name,
            _ => return Ok(()),
        };
        match fennec_core::declared::own(name) {
            true => Err(Error::Denied(format!(
                "`{name}` is the server's own: a collection whose name starts with `_` is \
                 made, changed and written by the server alone, and its token reads it"
            ))),
            false => Ok(()),
        }
    }

    /// Each field it orders beside a value of its own kind, or its refusal:
    /// asked as it comes to run, where a server asks it, of the statement as
    /// it was sent. A call is asked by the engine, as its body runs.
    fn kinds_held(&self, db: &Database) -> Result<()> {
        db.kinds_held(&self.stmt, &self.params)
    }

    /// Whether it only reads, a call by its statement -- one no statement
    /// here can run too, which is refused as it is judged.
    fn reads(&self, db: &Database) -> bool {
        db.reads(&self.stmt)
    }

    /// What it answers, over `&Database`: a read or a call of one.
    fn query(&self, db: &Database) -> Result<Response> {
        match &self.stmt {
            Statement::Call(c) => db.read_call(&db.callee(c, &self.params)?),
            s => db.query(s, &self.params),
        }
    }
}

/// `POST /query` over `db`: what `fennec_http`'s `run_query` answers the
/// server's own token, or a caller of `claims`, and whether a compact ran.
fn query(db: &mut Database, held: &Held, body: &str, sent: &Sent) -> (Answer, bool) {
    let request = ("/query", body);
    let mut asked = match Asked::read(body) {
        Ok(a) => a,
        Err(e) => return (refused_unread(db, sent, None, request, refusal(&e)), false),
    };
    let fits = asked.alone(db, sent.replicas());
    let claims = sent.claims.as_ref();
    let caller = claims.map(|c| bound(db, &mut asked.stmt, c)).transpose();
    let caller = match (fits, caller) {
        (Ok(()), Ok(c)) => c,
        (Ok(()), Err(a)) => return (a, false),
        (Err(e), c) => {
            drop(asked);
            let caller = c.ok().flatten();
            let a = refused_unread(db, sent, caller.as_ref(), request, refusal(&e));
            return (a, false);
        }
    };
    let key = match (&sent.key, asked.stmt.is_read_only()) {
        (Some(given), false) => match Key::of(sent, given, caller.as_ref(), request) {
            Ok(k) => Some(k),
            Err(a) => return (a, false),
        },
        // A read is the same sent twice, and keeps no key.
        _ => None,
    };
    if key.is_some() && !asked.stmt.fits_block() {
        let why = "a compact cannot be put back, and takes no Idempotency-Key";
        return (Answer::refused(400, why), false);
    }
    if let Err(e) = asked.own_refused() {
        return (refusal(&e), false);
    }
    // A call's that reads too: one a writing call kept, its statement since
    // made to read.
    if let Some(a) = key.as_ref().and_then(|k| k.answered(db)) {
        return (a, false);
    }
    if let Err(e) = asked.copies() {
        return (refusal(&e), false);
    }
    let _rows = engine::examined_at_most(held.rows);
    if let Statement::Call(c) = &asked.stmt {
        if asked.reads(db) {
            let r = judged(db, c, &asked.params, caller.is_some()).and_then(|callee| {
                read_call(db, &callee, held.most()).map_err(|e| told(e, c, caller.is_some()))
            });
            return (r.unwrap_or_else(|e| refusal(&e)), false);
        }
    }
    if asked.stmt.is_read_only() {
        let kinds = asked.kinds_held(db);
        let a = kinds.and_then(|_| read(db, &asked, held.most()));
        return (a.unwrap_or_else(|e| refusal(&e)), false);
    }
    if !asked.stmt.fits_block() {
        let r = db.execute_with(&asked.stmt, &asked.params);
        let compacted = r.is_ok();
        let a = r.and_then(|r| written(rendered(&r, usize::MAX), usize::MAX));
        return (a.map_or_else(|e| refusal(&e), Answer::at_change), compacted);
    }
    let a = landed(db, held, key.as_ref(), |db| {
        if let (Statement::Call(c), true) = (&asked.stmt, caller.is_some()) {
            judged(db, c, &asked.params, true)?;
        }
        asked.kinds_held(db)?;
        let r = db.execute_with(&asked.stmt, &asked.params);
        let r = match (&asked.stmt, r) {
            (Statement::Call(c), Err(e)) => return Err(told(e, c, caller.is_some())),
            (_, r) => r?,
        };
        // Before it lands: a write whose answer the memory has no room for
        // is put back, never one that stands and is not answered.
        rendered(&r, usize::MAX).map_err(|_| engine::refused())
    });
    (a.unwrap_or_else(|e| refusal(&e)), false)
}

/// `refused`, what a body is told that does not read -- a text that does not
/// parse, a list that is not what its texts name, values the memory has no room
/// for again -- or the answer its key kept, where it kept one of this very
/// request (`fennec_http`'s `refused_unread`): its write landed, by a release
/// before or while there was room, the answer was lost on the way, and told that
/// it was refused, whoever sent it again had a write they were never told of.
/// Another request's key says nothing of this one.
///
/// A caller's with claims is looked for once its statement is read, and `None`
/// is refused as it is: which claims it reads is part of its request
/// ([`Key::of`]), and without them the key looked for would be the owner's.
///
/// Called with what the body was read into let go of: the reserve it gave up is
/// taken back, since a module short of it reads nothing, the key either.
fn refused_unread(
    db: &Database,
    sent: &Sent,
    caller: Option<&Caller>,
    request: (&str, &str),
    refused: Answer,
) -> Answer {
    let Some(given) = sent.key.as_deref() else {
        return refused;
    };
    if sent.claims.is_some() && caller.is_none() {
        return refused;
    }
    #[cfg(target_arch = "wasm32")]
    RESERVE.take(core::arch::wasm32::memory_size(0));
    let key = Key::of(sent, given, caller, request).ok();
    match key.and_then(|k| k.answered(db)) {
        Some(kept) if kept.replayed => kept,
        _ => refused,
    }
}

/// `run`'s writes as one block, `key`'s row and its answer among them, landed
/// or put back whole.
fn landed(
    db: &mut Database,
    held: &Held,
    key: Option<&Key>,
    run: impl FnOnce(&mut Database) -> Result<Answer>,
) -> Result<Answer> {
    db.begin()?;
    let r = run(db).and_then(|a| {
        if let Some(k) = key {
            k.keep(db, held, &a)?;
        }
        db.commit()?;
        Ok(a)
    });
    match r {
        Ok(a) => Ok(a.at_change()),
        Err(e) => {
            db.rollback();
            Err(e)
        }
    }
}

/// A read's answer, a plain `get`'s written straight from the stored
/// documents: decoded first, a `get` of every row held them all as values
/// before the first byte showed it past `most`.
fn read(db: &Database, asked: &Asked, most: usize) -> Result<Answer> {
    let mut out = begun();
    let within = most.saturating_add(HEAD);
    match db.query_json_within(&asked.stmt, &asked.params, &mut out, within) {
        Ok(Some(_)) => Ok(Answer::json(200, out)),
        Ok(None) => written(rendered(&db.query(&asked.stmt, &asked.params)?, most), most),
        Err(e) => Err(named(e, most)),
    }
}

/// A call whose statement reads, its last statement's rows as [`read`]'s.
fn read_call(db: &Database, callee: &Callee, most: usize) -> Result<Answer> {
    let mut out = begun();
    let within = most.saturating_add(HEAD);
    match db.read_call_json_within(callee, &mut out, within) {
        Ok(CallRead::Json(_)) => Ok(Answer::json(200, out).at_change()),
        Ok(CallRead::Answer(r)) => written(rendered(&r, most), most).map(Answer::at_change),
        Err(e) => Err(named(e, most)),
    }
}

/// An answer past its bytes refused naming `most`, the ceiling its host set,
/// where the engine was handed one with [`HEAD`]'s room in it.
fn named(e: Error, most: usize) -> Error {
    match &e {
        Error::Query(m) if m.starts_with(json::PAST_ANSWER) => json::past_answer(most),
        _ => e,
    }
}

fn written(r: std::result::Result<Answer, Unwritten>, most: usize) -> Result<Answer> {
    r.map_err(|why| match why {
        Unwritten::Past => json::past_answer(most),
        Unwritten::NoRoom => no_room(),
    })
}

/// The refusal of an answer the module's memory has no room for.
#[cfg(target_arch = "wasm32")]
fn no_room() -> Error {
    engine::no_room_to_read()
}

/// Natively a `String` has the room or the process none.
#[cfg(not(target_arch = "wasm32"))]
fn no_room() -> Error {
    engine::refused()
}

/// `POST /batch` over `db`: what `fennec_http`'s `handle_batch` answers, and
/// whether a compact ran. A line's answer is written as it runs, where a
/// server writes them all once the last ran: the rows of a hundred reads held
/// beside one another were a hundred answers' in one module's memory. A line
/// past the ceiling is refused once every line ran, so that one the engine
/// refuses after it is told first, as a server tells it.
fn batch(db: &mut Database, held: &Held, body: &str, sent: &Sent) -> (Answer, bool) {
    let request = ("/batch", body);
    let lines = match lines(db, body, sent.replicas()) {
        Ok(l) => l,
        Err((a, true)) => return (refused_unread(db, sent, None, request, a), false),
        Err((a, false)) => return (a, false),
    };
    let reads = lines.iter().all(|l| l.reads(db));
    // A batch of reads makes nothing to make once: its key is not asked.
    let key = match (&sent.key, reads) {
        (Some(given), false) => match Key::of(sent, given, None, request) {
            Ok(k) => Some(k),
            Err(a) => return (a, false),
        },
        _ => None,
    };
    let block = lines.iter().all(|l| l.stmt.fits_block());
    if key.is_some() && !block {
        let why = "a batch holding a compact is not one block, and takes no Idempotency-Key";
        return (Answer::refused(400, why), false);
    }
    if let Some(a) = key.as_ref().and_then(|k| k.answered(db)) {
        return (a, false);
    }
    if let Err(e) = lines.iter().try_for_each(|l| l.copies()) {
        return (refusal(&e), false);
    }
    let _rows = engine::examined_at_most(held.rows);
    let mut out = Lines::begun(lines.len(), held.most());
    if reads {
        // Every line's before the first runs; one that writes is asked each
        // as it comes to it, what a line before it declares among them.
        for (at, l) in lines.iter().enumerate() {
            if let Err(e) = l.kinds_held(db) {
                return (stopped(&e, 0, at), false);
            }
        }
        for (at, l) in lines.iter().enumerate() {
            match l.query(db) {
                Ok(r) => out.push(at, &r, true),
                Err(e) => return (stopped(&e, 0, at), false),
            }
        }
        return (out.answer(0), false);
    }
    if block {
        if let Err(e) = db.begin() {
            return (refusal(&e), false);
        }
    }
    let mut compacted = false;
    for (at, l) in lines.iter().enumerate() {
        let kinds = l.kinds_held(db);
        match kinds.and_then(|_| db.execute_with(&l.stmt, &l.params)) {
            Ok(r) => {
                compacted |= !l.stmt.fits_block();
                // A line that reads is held to the ceiling, a call by the
                // statement it named as it ran; a write's rows are what it
                // landed, answered whole.
                let reads = match &l.stmt {
                    Statement::Call(c) => db.call_reads(c).unwrap_or(false),
                    s => s.is_read_only(),
                };
                out.push(at, &r, reads);
            }
            Err(e) if block => {
                db.rollback();
                return (stopped(&e, 0, at), false);
            }
            Err(e) => return (stopped(&e, at, at), compacted),
        }
    }
    let last = lines.len().saturating_sub(1);
    if block && matches!(out.unwritten, Some((_, Unwritten::NoRoom))) {
        db.rollback();
        return (stopped(&engine::refused(), 0, last), false);
    }
    let a = out.answer(lines.len());
    if block {
        let kept = match &key {
            Some(k) => k.keep(db, held, &a),
            None => Ok(()),
        };
        if let Err(e) = kept.and_then(|_| db.commit()) {
            db.rollback();
            let a = match &e {
                Error::Quota(_) => stopped(&e, 0, last),
                e => refusal(e),
            };
            return (a, false);
        }
    }
    (a.at_change(), compacted)
}

/// A `/batch`'s lines, each a `/query`'s body, read whole before any runs,
/// none missing a value it names nor handed one that no line names
/// ([`unnamed`]). Each in a box: a list of them doubled whole asked the memory
/// for 20 MB at 16 384 lines, and trapped where it had none, while a line read
/// past its end is refused in words (`read_on`).
///
/// A refusal says whether the batch was read, one that was not being asked for
/// the answer its key kept ([`refused_unread`]).
fn lines<'a>(
    db: &Database,
    body: &'a str,
    replicas: bool,
) -> std::result::Result<Vec<Box<Asked<'a>>>, (Answer, bool)> {
    let unread = |a: Answer| (a, true);
    let mut out = Vec::new();
    for (i, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        out.push(Box::new(Asked::read(line).map_err(|e| {
            let why = match e {
                Error::Query(m) => m,
                // The memory's own refusal, told as one.
                e @ Error::Quota(_) => return unread(refusal(&e)),
                e => e.to_string(),
            };
            unread(Answer::refused(
                400,
                &format!("batch line {}: {why}", i + 1),
            ))
        })?));
    }
    if out.is_empty() {
        return Err(unread(Answer::refused(400, "empty batch")));
    }
    for (at, l) in out.iter().enumerate() {
        let found = l.named.found(l.params.len());
        found.map_err(|e| unread(stopped(&e, 0, at)))?;
    }
    if !replicas && !out.iter().all(|l| l.named.all(l.params.len())) {
        // What they are told apart with: a table, up to 57 bytes a line in one
        // piece and half as much again as it doubles, and beside it 36 a line and
        // the places of its list. A module of 64 MiB nearly full, which had read
        // 29 000 lines of 0.95 MB, stopped as the table outgrew the reserve.
        let apart: usize = out.iter().map(|l| 128 + whole(l.params.len())).sum();
        holds(apart / 2, 2).map_err(|e| unread(refusal(&e)))?;
        let refused = unnamed(body, &out);
        // Asked before what was found is told: a text read again with no room
        // for it names nothing.
        #[cfg(target_arch = "wasm32")]
        engine::read_on().map_err(|e| unread(refusal(&e)))?;
        if let Some((at, e)) = refused {
            return Err(unread(stopped(&e, 0, at)));
        }
    }
    for l in &mut out {
        // What was read reads again, but where the memory has no room for it.
        l.exactly(db).map_err(|e| unread(refusal(&e)))?;
    }
    for l in &out {
        l.own_refused().map_err(|e| (refusal(&e), false))?;
    }
    Ok(out)
}

/// Which line of a batch, from 0, is refused for a value that neither its text
/// names nor another line's handed an equal list, and why
/// (`fennec_http::api::miscounted`): `put docs $1` handed two documents, the
/// list one `[ ]` short, wrote the first and said nothing of the second.
fn unnamed(body: &str, lines: &[Box<Asked>]) -> Option<(usize, Error)> {
    let held: Vec<fennec_ql::Line> = (lines.iter())
        .map(|l| fennec_ql::Line {
            text: &l.text,
            stmt: &l.stmt,
            named: l.named,
            params: &l.params,
        })
        .collect();
    // As the body writes it, where its numbers were read into `f32`s.
    let written = |at: usize| {
        let line = lines.get(at)?.body;
        listed(&mut json::parse_object_listing_exact(line, "params").ok()?).ok()
    };
    let (at, i) = fennec_ql::unnamed(&held, &written)?;
    let l = held.get(at)?;
    let why = spare(l.params.len(), i, std::slice::from_ref(l.stmt), true);
    // Told by the line of the body, from 1, as one that does not parse is.
    let each = body.lines().enumerate();
    let mut each = each.filter(|(_, l)| !l.trim().is_empty());
    let line = each.nth(at).map_or(at, |(n, _)| n) + 1;
    Some((at, Error::Query(format!("batch line {line}: {why}"))))
}

/// A `/batch`'s answer as it is written, `fennec_http::api::render_batch`:
/// the lines that read held to `most` bytes of it with its frame, the others'
/// bytes left out of the count.
struct Lines {
    body: String,
    most: usize,
    free: usize,
    /// Whether any line was held, and the last that was, which a frame past
    /// `most` is told at.
    held: Option<usize>,
    /// The first line not written, and why.
    unwritten: Option<(usize, Unwritten)>,
}

/// The room a line of a `/batch`'s answer finds for what is not its rows: a
/// count, a message and what stands around them.
const FRAME: usize = 4096;

impl Lines {
    fn begun(n: usize, most: usize) -> Lines {
        let mut body = begun();
        body.push_str(&format!("{{\"ok\":{n},\"results\":["));
        Lines {
            body,
            most,
            free: HEAD,
            held: None,
            unwritten: None,
        }
    }

    fn push(&mut self, at: usize, r: &Response, held: bool) {
        if self.unwritten.is_some() {
            return;
        }
        // Asked for before the comma, which would double a full one.
        if self.body.try_reserve(FRAME).is_err() {
            self.unwritten = Some((at, Unwritten::NoRoom));
            return;
        }
        if at > 0 {
            self.body.push(',');
        }
        let start = self.body.len();
        let room = match held {
            true => self.most.saturating_add(self.free),
            false => usize::MAX,
        };
        if let Err(why) = line_into(&mut self.body, r, room) {
            self.unwritten = Some((at, why));
            return;
        }
        match held {
            true => self.held = Some(at),
            false => self.free += self.body.len() - start,
        }
    }

    /// The answer, `made` lines of the batch left made where it is one that
    /// writes: a read line past the ceiling ends it with 413, the writes said
    /// made (`fennec_http`'s `landed_past`).
    fn answer(mut self, made: usize) -> Answer {
        let at = match (self.unwritten, self.held) {
            (Some((at, Unwritten::NoRoom)), _) => {
                return stopped(&no_room(), made, at);
            }
            (Some((at, Unwritten::Past)), _) => at,
            (None, held) => {
                self.body.push_str("]}");
                match held {
                    Some(at) if self.body.len() - self.free > self.most => at,
                    _ => return Answer::json(200, self.body).at_change(),
                }
            }
        };
        let why = json::past_answer(self.most);
        if made == 0 {
            return stopped(&why, 0, at);
        }
        let words = format!(
            "{why}. The batch's {made} statements were made, its writes landed, before the \
             rows of its line {at} were written: only those rows were not sent"
        );
        stopped_as(413, &words, None, made, at)
    }
}

// ------------------------------------------------------------ the claims

/// What came with a body: the request's `Idempotency-Key`, and the claims of
/// a token the host verified.
struct Sent {
    key: Option<String>,
    claims: Option<Vec<(String, Value)>>,
    now: i64,
}

impl Sent {
    /// `[u32 the key's length, or u32::MAX][the key][the claims, JSON]`, and
    /// nothing for neither.
    fn read(mut bytes: &[u8], now: i64) -> Result<Sent> {
        let mut key = None;
        if let Some((n, rest)) = bytes.split_first_chunk::<4>() {
            bytes = rest;
            let n = u32::from_le_bytes(*n);
            if n != u32::MAX {
                let (k, rest) = bytes
                    .split_at_checked(n as usize)
                    .ok_or_else(|| Error::Query("malformed key".into()))?;
                key = Some(String::from_utf8_lossy(k).into_owned());
                bytes = rest;
            }
        }
        let claims = match bytes.is_empty() {
            true => None,
            false => match json::parse_json(&String::from_utf8_lossy(bytes))? {
                Value::Object(members) => Some(members),
                _ => return Err(Error::Query("the claims are an object".into())),
            },
        };
        Ok(Sent { key, claims, now })
    }

    /// Whether it is a write a replica queued, by the key it made for it
    /// (`fennec_http::idempotent::a_replicas`): what its lists hold to spare is
    /// not asked.
    fn replicas(&self) -> bool {
        let key = self.key.as_deref();
        key.is_some_and(|k| k.starts_with("fennec-"))
    }
}

/// A caller with claims as its keys are kept for: its issuer and its subject,
/// in words no two callers share, and the claims its statement reads, which
/// are the request's as its body is: under one name with them, one key of one
/// caller ran two statements that read different claims, each a 200, where a
/// server answers the second 422.
struct Caller {
    subject: std::result::Result<(), &'static str>,
    name: String,
    reads: String,
}

/// `stmt` bound to `claims`, or its refusal: a caller with claims sends one
/// call, its arguments `$1` or none, and says no claims of its own. Decided on
/// the statement read, never on its text, which a comment, a second member or
/// a quote may write around. Its arguments in a parameter alone: written into
/// the text, an app that put a user's words there would have written them into
/// the statement.
fn bound(
    db: &Database,
    stmt: &mut Statement,
    claims: &[(String, Value)],
) -> std::result::Result<Caller, Answer> {
    let Statement::Call(c) = stmt else {
        return Err(Answer::refused(403, ONE_CALL));
    };
    if c.claims.is_some() || !matches!(c.args, Args::None | Args::Param(0)) {
        return Err(Answer::refused(403, ONE_CALL));
    }
    let held = |name: &str| claims.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    let said = |mut names: Vec<&str>| {
        names.sort_unstable();
        names.dedup();
        let mut out = String::new();
        for n in names {
            json::escape_into(&mut out, n);
            match held(n) {
                Some(v) => {
                    out.push('=');
                    json::value_into(&mut out, v);
                }
                None => out.push('!'),
            }
            out.push('\n');
        }
        out
    };
    let name = said(vec!["iss", "sub"]);
    let read = db.statements().get(&c.name).and_then(|s| s.tree.clone());
    let read = read.iter().flat_map(|d| d.claims.iter().map(|c| c.claim()));
    let reads = said(read.collect());
    let subject = match held("sub") {
        Some(Value::Text(_)) => Ok(()),
        Some(Value::Null) | None => Err(NO_SUBJECT),
        Some(_) => Err(SUB_NOT_TEXT),
    };
    let claims = claims.iter();
    let claims = claims.map(|(k, v)| (k.clone(), Expr::Lit(v.clone())));
    c.claims = Some(Args::Named(claims.collect()));
    Ok(Caller {
        subject,
        name,
        reads,
    })
}

/// What a caller with claims is refused for anything but a call.
const ONE_CALL: &str = "a caller with claims sends one `call <name> $1` to /query, or `call \
     <name>`, its arguments in `params` and no `as` of its own, and nothing beside it";

/// A call judged as `fennec_http::access::judged` judges a scoped token's
/// where its caller has claims: a statement the writes, the clock or a hook
/// run is a missing one to it, and a broken one says nothing of the schema.
fn judged(db: &Database, c: &Call, params: &[Value], claimed: bool) -> Result<Callee> {
    if !claimed {
        return db.callee(c, params);
    }
    if db.statements().get(&c.name).is_some_and(|s| !s.called()) {
        return Err(Error::NotFound(format!("statement `{}`", c.name)));
    }
    db.callee(c, params).map_err(|e| match e {
        Error::Exists(_) => Error::Exists(format!(
            "statement `{}` is broken: it runs again once it is defined again",
            c.name
        )),
        e => e,
    })
}

/// What a call's body refused, as a caller with claims is told it
/// (`fennec_http::access::told_call`): its kind and a guard's reason alone,
/// never the collections, the fields and the values it met.
fn told(e: Error, c: &Call, claimed: bool) -> Error {
    if !claimed {
        return e;
    }
    let ran = |what: &str| format!("statement `{}` {what}", c.name);
    let own = |m: &str| {
        m.starts_with("a call examines at most")
            || m.starts_with("a request examines at most")
            || m.starts_with(json::PAST_ANSWER)
    };
    match e {
        Error::Unmet(_) => Error::Unmet(match e.reason() {
            Some(r) => format!("{r} (`{}` was put back)", c.name),
            None => ran("was put back: a guard of it was not met"),
        }),
        Error::Duplicate(_) => Error::Duplicate(ran("met a unique value taken")),
        Error::Query(m) if own(&m) => Error::Query(m),
        Error::Query(_) | Error::Type(_) | Error::NotFound(_) | Error::Exists(_) => {
            Error::Query(ran("could not run"))
        }
        Error::Denied(_) => Error::Denied(ran("was refused")),
        e => e,
    }
}

// -------------------------------------------------------------- the keys

/// How long a key's answer is kept, a server's `--idempotency-ttl` unless
/// told: a day.
const KEPT_MS: i64 = 24 * 3600 * 1000;

/// An answer longer than this is kept as its status and a note saying so.
const KEPT_BODY: usize = 64 << 10;

const KEYS: &str = fennec_core::declared::IDEMPOTENCY;
const NO_SUBJECT: &str = "an Idempotency-Key needs a token with a subject (`sub`)";
const SUB_NOT_TEXT: &str = "an Idempotency-Key needs a token with a subject, and the token's \
     `sub` claim must be a string (RFC 7519): a numeric id goes in as its digits, \"42\"";

/// A request's key and what it came with, `fennec_http::idempotent`'s.
struct Key {
    name: Value,
    request: i64,
    /// The time the request is answered at, which the key is stamped and
    /// judged by.
    now: i64,
}

impl Key {
    /// The key as a server keeps it: the server's own token's behind `0xff`,
    /// so a file moved to one replays what was made here. A caller's with
    /// claims behind `0xfe`, where a server writes 16 bytes of a digest of the
    /// claims its policy names: an object has no policy, and writes the
    /// caller itself, ended by a byte no text holds.
    fn of(
        sent: &Sent,
        given: &str,
        caller: Option<&Caller>,
        (target, body): (&str, &str),
    ) -> std::result::Result<Key, Answer> {
        if given.is_empty() || given.len() > 255 {
            let why = "an Idempotency-Key is 1 to 255 bytes";
            return Err(Answer::refused(400, why));
        }
        if given.chars().any(char::is_control) {
            let why = "an Idempotency-Key holds no control character";
            return Err(Answer::refused(400, why));
        }
        let mut name = Vec::new();
        match caller {
            None => name.push(0xff),
            Some(c) => {
                c.subject.map_err(|why| Answer::refused(400, why))?;
                name.push(0xfe);
                name.extend_from_slice(c.name.as_bytes());
                name.push(0xff);
            }
        }
        name.extend_from_slice(given.as_bytes());
        // FNV-1a over the request, as a server hashes it, and over the claims
        // its statement reads.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let reads = caller.map(|c| c.reads.as_str());
        for part in ["POST", target, body].into_iter().chain(reads) {
            for b in part.bytes().chain([0xff]) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        Ok(Key {
            name: Value::Bytes(name),
            request: h as i64,
            now: sent.now,
        })
    }

    /// The answer kept for the key, or the refusal of one another request
    /// sent.
    fn answered(&self, db: &Database) -> Option<Answer> {
        db.collection(KEYS).ok()?;
        let r = db.query(stmt(0), std::slice::from_ref(&self.name));
        let Ok(Response::Rows(rs)) = r else {
            return None;
        };
        let [Value::Int(request), Value::Int(status), Value::Text(body), Value::Timestamp(at)] =
            rs.rows.first()?.values.as_slice()
        else {
            return None;
        };
        if self.now.saturating_sub(*at) >= KEPT_MS {
            return None;
        }
        if *request != self.request {
            let why = "this Idempotency-Key came with another request: a key is for one method, \
                       path and body, to the byte, and a retry with a new time in its body is \
                       another request";
            return Some(Answer::refused(422, why));
        }
        let mut out = begun();
        out.push_str(body);
        let mut a = Answer::json(*status as u16, out).at_change();
        a.replayed = true;
        Some(a)
    }

    /// `a` kept as the key's answer, in the block its write is in, or the
    /// write refused with it where the keys take all they may ([`Held::keys`])
    /// or the memory all it has.
    fn keep(&self, db: &mut Database, held: &Held, a: &Answer) -> Result<()> {
        ensure(db)?;
        let before = keys_bytes(db);
        let body = a.body.get(HEAD..).unwrap_or_default();
        let row = [
            self.name.clone(),
            Value::Int(self.request),
            Value::Int(a.status.into()),
            Value::Text(match body.len() <= KEPT_BODY {
                true => body.to_string(),
                false => format!(
                    "{{\"idempotent\":\"the first answer was {} bytes, more than is kept\"}}",
                    body.len()
                ),
            }),
            Value::Timestamp(self.now),
        ];
        // One past its time that a sweep has not reached is written over.
        db.execute_with(stmt(1), &row[..1])?;
        db.execute_with(stmt(2), &row)?;
        if held.data > 0 {
            let Value::Bytes(name) = &self.name else {
                return Err(Error::Type("a key's name is bytes".into()));
            };
            let mut tally = held.tally.lock().unwrap_or_else(|e| e.into_inner());
            tally.take(db, name, before, held.keys())?;
        }
        match opens_again(db, body.len() as u64) {
            true => Ok(()),
            false => Err(engine::refused()),
        }
    }
}

/// What the kept keys may take: the owner's half, and as much its callers' with
/// claims; and one caller's part of theirs ([`Held::keys`]).
struct Shares {
    half: u64,
    one: u64,
}

/// Whose the bytes of the kept keys are: counted by a walk of them at the first
/// key kept since the database was opened, some 4 ms for 19 000, kept as each is,
/// and counted again where the keys take other than it left them at -- the ones
/// past their day swept away, a write put back with its key.
#[derive(Default)]
struct Tally {
    /// What the keys took as it was counted last ([`keys_bytes`]), or none.
    seen: Option<u64>,
    owner: u64,
    callers: u64,
    /// Each caller's, by a hash of who it is, in its order: a caller's name a
    /// key long, 19 000 of them were 2 MB beside the keys.
    each: Vec<(u64, u64)>,
}

impl Tally {
    /// Who a key named `name` is of: none for the database's own token.
    fn whose(name: &[u8]) -> Option<u64> {
        let who = match name.first() {
            Some(0xff) => return None,
            // Up to the byte that ends it ([`Key::of`]).
            Some(0xfe) => name.split(|b| *b == 0xff).next().unwrap_or(name),
            // A server's, in a file moved here: sixteen bytes of a digest.
            _ => name.get(..16).unwrap_or(name),
        };
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in who {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
        Some(h)
    }

    /// `n` bytes more of `whose` keys, or fewer.
    fn add(&mut self, whose: Option<u64>, n: i64) {
        let Some(who) = whose else {
            self.owner = self.owner.saturating_add_signed(n);
            return;
        };
        self.callers = self.callers.saturating_add_signed(n);
        match self.each.binary_search_by_key(&who, |e| e.0) {
            Ok(at) => self.each[at].1 = self.each[at].1.saturating_add_signed(n),
            Err(at) => self.each.insert(at, (who, n.max(0) as u64)),
        }
    }

    /// The keys counted anew, each its whole frame: together what
    /// [`keys_bytes`] says.
    fn count(&mut self, db: &Database) -> Result<()> {
        *self = Tally::default();
        let c = db.collection(KEYS)?;
        let Some(pos) = c.schema.field_pos("key") else {
            return Ok(());
        };
        let wide = |n: u64| i64::from((64 - (n | 1).leading_zeros()).div_ceil(7));
        for id in c.store.ids() {
            let len = c.store.raw(id)?.map_or(0, <[u8]>::len);
            if let Some(Value::Bytes(of)) = c.store.read_field(id, pos)? {
                let frame = 1 + wide(id) + wide(len as u64) + len as i64;
                self.add(Tally::whose(&of), frame);
            }
        }
        Ok(())
    }

    /// The key `name` just kept, the keys having taken `before` bytes: its write
    /// refused with it past its owner's share or its caller's part.
    fn take(&mut self, db: &Database, name: &[u8], before: u64, most: Shares) -> Result<()> {
        let (now, whose) = (keys_bytes(db), Tally::whose(name));
        // Less where it took the place of one past its day.
        let more = now as i64 - before as i64;
        match self.seen == Some(before) {
            true => self.add(whose, more),
            false => self.count(db)?,
        }
        self.seen = Some(now);
        let (half, one) = match whose {
            None => (self.owner, 0),
            Some(who) => {
                let at = self.each.binary_search_by_key(&who, |e| e.0);
                (self.callers, at.map_or(0, |at| self.each[at].1))
            }
        };
        let past = if half > most.half {
            match whose {
                None => format!("the database's own token keeps {} bytes", most.half),
                Some(_) => format!("callers with claims keep {} bytes", most.half),
            }
        } else if one > most.one {
            format!("one caller keeps {} bytes", most.one)
        } else {
            return Ok(());
        };
        self.add(whose, -more);
        self.seen = Some(before);
        Err(Error::Quota(format!(
            "{BYTES}{past} of Idempotency-Keys, each for a day, and there is no room for this one: \
             send the write without a key, or raise the limit"
        )))
    }
}

/// The statements the keys take, parsed once.
fn stmt(which: usize) -> &'static Statement {
    const SQL: [&str; 3] = [
        "get _idempotency select request, status, body, at where key = $1",
        "del _idempotency where key = $1",
        "put _idempotency {key: $1, request: $2, status: $3, body: $4, at: $5}",
    ];
    static PARSED: std::sync::OnceLock<Vec<Statement>> = std::sync::OnceLock::new();
    // Not `expect`: it writes the error as `Debug` does, 7 KB of the standard
    // library's with it (docs/design/browser-module.md#one-copy-of-a-generic).
    let read = |s: &&str| match fennec_ql::parse_one(s) {
        Ok(stmt) => stmt,
        Err(_) => unreachable!("the keys' statements parse"),
    };
    &PARSED.get_or_init(|| SQL.iter().map(read).collect())[which]
}

/// The keys' collection as a server makes it and keeps it
/// (`fennec_http::idempotent`): made where it is missing or its layout is an
/// older one's, its expiry moved where a server kept them for another time.
fn ensure(db: &mut Database) -> Result<()> {
    let field = |c: &Schema, name: &str, ty: DataType| {
        c.field(name).filter(|f| f.ty == ty).map(|f| f.index.ttl())
    };
    let held = db.collection(KEYS).ok().map(|c| {
        field(&c.schema, "key", DataType::Bytes)?;
        field(&c.schema, "at", DataType::Timestamp)?
    });
    let ttl = fennec_core::schema::ttl_text(KEPT_MS as u64);
    let text = match held {
        Some(Some(t)) if t == KEPT_MS as u64 => return Ok(()),
        Some(Some(_)) => format!("alter collection {KEYS} alter field at @ttl({ttl})"),
        made => {
            if made.is_some() {
                let drop = format!("drop collection {KEYS}");
                db.execute_with(&fennec_ql::parse_one(&drop)?, &[])?;
            }
            format!(
                "create collection {KEYS} (key bytes @hash, request int, status int, body \
                 text, at timestamp @ttl({ttl}))"
            )
        }
    };
    db.execute_with(&fennec_ql::parse_one(&text)?, &[])?;
    Ok(())
}

// ------------------------------------------------------------ the exports

/// Answers an HTTP request's body as a `fennec-server` answers its own token
/// (`kind` 0, `POST /query`; 1, `POST /batch`): the buffer [`HEAD`] describes,
/// its body the server's bytes. `sent` is what came with it
/// ([`Sent::read`]), null for nothing; `now` the time it is answered at, as
/// `fennec_query`'s. Status 0 where nothing was asked of a database, the body
/// the error's words: no database holds the handle, or `sent` does not read.
///
/// # Safety
/// `body_ptr` and `sent_ptr` must be valid and of the given lengths.
#[no_mangle]
pub unsafe extern "C" fn fennec_request(
    handle: u32,
    kind: u32,
    body_ptr: *const u8,
    body_len: usize,
    sent_ptr: *const u8,
    sent_len: usize,
    now: f64,
) -> *mut u8 {
    let bytes = |ptr: *const u8, len: usize| match ptr.is_null() || len == 0 {
        true => &[][..],
        // SAFETY: not null and not empty, so valid for `len` bytes, as the
        // contract says: the host's `fennec_alloc(len)` buffer, written and
        // alive across the call, `len` at most `isize::MAX`.
        false => unsafe { std::slice::from_raw_parts(ptr, len) },
    };
    let body = bytes(body_ptr, body_len);
    let unasked = |e: Error| Answer::refused(0, &e.to_string()).handed(false, 0);
    let sent = match Sent::read(bytes(sent_ptr, sent_len), now as i64) {
        Ok(s) => s,
        Err(e) => return unasked(e),
    };
    let answered = with_slot(handle, |s| {
        let (db, held) = (&mut s.db, s.held.clone());
        db.set_clock(now.is_finite().then_some(now as i64));
        let before = db.change_seq();
        let (a, compacted) = match std::str::from_utf8(body) {
            Err(_) => (Answer::refused(400, "the body is not UTF-8"), false),
            Ok(body) if kind == 0 => query(db, &held, body, &sent),
            // Two calls in one block, each refused by the other's guards and
            // holding the other's writes, are no answer a caller with claims
            // can be given; a server takes one alone in a batch of one.
            Ok(_) if sent.claims.is_some() => (Answer::refused(403, ONE_CALL), false),
            Ok(body) => batch(db, &held, body, &sent),
        };
        let seq = db.change_seq();
        // A compact writes no change, and leaves an image to store.
        a.handed(compacted || seq != before, seq)
    });
    answered.unwrap_or_else(|| unasked(Error::NotFound(format!("handle {handle}"))))
}

/// `POST /_schema/plan?mode=follow`: `db` compared with a description as
/// another's, whose owner makes what it lacks -- the collections alone, as a
/// server compares them, a description it does not read refused in the
/// server's words.
pub(crate) fn followed(db: &Database, request: &str) -> String {
    use fennec_core::declared::{plan, Mode};
    let compared = || {
        let d = fennec_abi::read_for(db, request)?;
        let names = db.collection_names();
        let mut held = Vec::new();
        for n in &names {
            held.push(&*db.collection(n)?.schema);
        }
        Ok(plan(&held, &d.collections, Mode::Follow))
    };
    match compared() {
        Ok(plan) => fennec_abi::Outcome {
            plan,
            ..Default::default()
        }
        .json(),
        Err(e) => {
            let mut out = String::from("{\"kind\":\"error\",\"message\":");
            json::escape_into(&mut out, &words(&e));
            out.push('}');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer as its host reads it: status, flags, change and body, its
    /// buffer freed as its length says.
    fn ask(h: u32, kind: u32, body: &[u8], sent: &[u8]) -> (u16, u8, f64, String) {
        let at = 86_400_000.0;
        // SAFETY: two slices' pointers and lengths, alive across the call;
        // then a buffer `Answer::handed` made, its length's four bytes and
        // that many after them, copied and freed once with its whole length.
        let all = unsafe {
            let p = fennec_request(
                h,
                kind,
                body.as_ptr(),
                body.len(),
                sent.as_ptr(),
                sent.len(),
                at,
            );
            let mut len = [0u8; 4];
            std::ptr::copy_nonoverlapping(p, len.as_mut_ptr(), 4);
            let len = u32::from_le_bytes(len) as usize;
            let all = std::slice::from_raw_parts(p, 4 + len).to_vec();
            fennec_free(p, 4 + len);
            all
        };
        let seq = f64::from_le_bytes(all[8..HEAD].try_into().unwrap());
        let body = String::from_utf8(all[HEAD..].to_vec()).unwrap();
        (
            u16::from_le_bytes([all[4], all[5]]),
            all[6] | all[7],
            seq,
            body,
        )
    }

    /// What `integrations/cloudflare/module.js` hands beside a body (`carried`).
    fn beside(key: Option<&str>, claims: &str) -> Vec<u8> {
        let len = key.map_or(u32::MAX, |k| k.len() as u32);
        let mut out = len.to_le_bytes().to_vec();
        out.extend(key.unwrap_or_default().bytes().chain(claims.bytes()));
        out
    }

    /// A body, its key and its claims go through the export as a host hands
    /// them, and the answer comes back behind its head: natively, each
    /// pointer's use read by Miri (`make miri`), where `parity.test.js` holds
    /// the bytes of many more to a server's in the module. What a host hands
    /// wrong -- no such handle, a key longer than what came, claims that are
    /// no object -- is status 0, and no database is asked anything.
    #[test]
    fn a_request_goes_through_the_export() {
        let h = fennec_open();
        let q = |body: &str| ask(h, 0, body.as_bytes(), &[]);
        let made = q(r#"{"query":"create collection t (a int)"}"#);
        assert_eq!((made.0, made.1), (200, WROTE | SEQ), "{}", made.3);
        let put = r#"{"query":"insert t {a: $1}","params":[9007199254740993]}"#;
        let first = ask(h, 0, put.as_bytes(), &beside(Some("k"), ""));
        assert_eq!((first.0, first.1), (200, WROTE | SEQ), "{}", first.3);
        assert!(first.2 > made.2, "a write's change: {} {}", first.2, made.2);
        let again = ask(h, 0, put.as_bytes(), &beside(Some("k"), ""));
        assert_eq!(again, (200, REPLAYED | SEQ, first.2, first.3));
        let rows = q(r#"{"query":"get t"}"#);
        assert_eq!((rows.0, rows.1), (200, 0));
        assert_eq!(rows.3, r#"[{"id":1,"a":9007199254740993}]"#);
        let two = b"{\"query\":\"get t count\"}\n{\"query\":\"get t select a\"}";
        let r = ask(h, 1, two, &[]);
        let want =
            r#"{"ok":2,"results":[{"rows":[{"count":1}]},{"rows":[{"a":9007199254740993}]}]}"#;
        assert_eq!((r.0, r.1, r.3.as_str()), (200, SEQ, want));
        // A list a value short or long of its text's, and an order asked of
        // another kind, are refused before a row is read.
        for (kind, query, params, said) in [
            (0, "del t", "1", "$1"),
            (0, "del t where a = $1 or a = $2", "1", "$2"),
            (0, "del t where a > $1", "\"5\"", "is text"),
            (1, "del t where a > $1", "", "$1"),
            (1, "del t where a > $1", "\"5\"", "is text"),
        ] {
            let body = format!(r#"{{"query":"{query}","params":[{params}]}}"#);
            let r = ask(h, kind, body.as_bytes(), &[]);
            assert_eq!((r.0, r.1 & WROTE), (400, 0), "{body}: {}", r.3);
            assert!(r.3.contains(said), "{body}: {}", r.3);
        }
        assert_eq!(ask(h, 0, b"\xff", &[]).0, 400);
        let claimed = beside(None, r#"{"sub":"ann"}"#);
        assert_eq!(ask(h, 0, br#"{"query":"get t"}"#, &claimed).0, 403);

        let mut short = beside(Some("key"), "");
        short.pop();
        for sent in [short, beside(None, "[1]"), beside(None, "{")] {
            let r = ask(h, 0, put.as_bytes(), &sent);
            assert_eq!((r.0, r.1), (0, 0), "{}", r.3);
        }
        assert_eq!(
            ask(h, 0, br#"{"query":"get t count"}"#, &[]).3,
            r#"[{"count":1}]"#
        );
        fennec_close(h);
        let r = ask(h, 0, br#"{"query":"get t"}"#, &[]);
        assert_eq!(
            (r.0, r.3),
            (0, format!(r#"{{"error":"not found: handle {h}"}}"#))
        );
    }

    /// A description holding a definition whose text is refused since it was
    /// made is followed by the object that holds that very one, and refused by
    /// one that does not, as a server answers each.
    #[test]
    fn a_definition_refused_since_is_followed_where_it_is_held() {
        let text = "create statement masked after del todos where old.id # 4 = 0\n \
                    as insert hidden {x: old.id}";
        assert!(fennec_ql::definition(text).is_err());
        let schema = "create collection hidden (x int);\ncreate collection todos (title text);\n";
        let mut said = String::from("{\"format\":1,\"fennecql\":");
        json::escape_into(&mut said, &format!("{schema}{text}"));
        said.push('}');
        let mut db = engine::Database::new();
        for s in fennec_ql::parse(schema).unwrap() {
            db.execute(&s).unwrap();
        }
        let r = followed(&db, &said);
        assert!(r.contains("error") && r.contains("begins a comment"), "{r}");
        let (_, held) = fennec_ql::stored_definition(text).unwrap();
        let made = fennec_core::query::Statement::CreateStatement(Box::new(held));
        db.execute(&made).unwrap();
        let r = followed(&db, &said);
        assert!(
            r.contains(r#""statements":[],"refusals":[]"#) && !r.contains("error"),
            "{r}"
        );
    }

    /// A write a replica queued, told by the key it made for it, is asked for a
    /// missing value and no more, alone and in a batch, as a server asks it
    /// (`fennec_http::idempotent::a_replicas`): its text's list is its app's, or
    /// of a text sent in parts. `parity.test.js` sends no such key.
    #[test]
    fn a_replicas_write_is_not_asked_what_its_list_holds_to_spare() {
        let h = fennec_open();
        let q = |body: &str| ask(h, 0, body.as_bytes(), &[]);
        assert_eq!(q(r#"{"query":"create collection t (a int)"}"#).0, 200);
        let spare = br#"{"query":"insert t {a: $1}","params":[1,"memo"]}"#;
        let short = br#"{"query":"insert t {a: $2}","params":[1]}"#;
        for kind in [0, 1] {
            for key in [None, Some("order-7"), Some("Fennec-7"), Some("a fennec-7")] {
                let r = ask(h, kind, spare, &beside(key, ""));
                assert_eq!((r.0, r.1 & WROTE), (400, 0), "{key:?}: {}", r.3);
                assert!(r.3.contains("does not name `$2`"), "{key:?}: {}", r.3);
            }
            let key = |what: &str| format!("fennec-9b2f6c1e-{what}-{kind}");
            let r = ask(h, kind, spare, &beside(Some(&key("spare")), ""));
            assert_eq!((r.0, r.1), (200, WROTE | SEQ), "{}", r.3);
            let r = ask(h, kind, short, &beside(Some(&key("short")), ""));
            assert_eq!((r.0, r.1 & WROTE), (400, 0), "{}", r.3);
            assert!(r.3.contains("parameter $2 is not bound"), "{}", r.3);
        }
        assert_eq!(q(r#"{"query":"get t count"}"#).3, r#"[{"count":2}]"#);
        fennec_close(h);
    }

    /// The bytes a database is held to: a write past them put back, and what
    /// takes away or leaves no more than there was let through -- from over
    /// them too, where a database was held to less than it holds.
    #[test]
    fn a_database_past_its_bytes_is_deleted_from() {
        let h = fennec_open();
        let q = |body: &str| ask(h, 0, format!(r#"{{"query":"{body}"}}"#).as_bytes(), &[]).0;
        assert_eq!(q("create collection t (a int, s text)"), 200);
        for a in 0..20 {
            assert_eq!(
                q(&format!("insert t {{a: {a}, s: 'twenty bytes of text'}}")),
                200
            );
        }
        // The collection's own beside 200 of rows.
        fennec_hold(h, 0.0, 0.0, 200.0 + 1024.0 + 2.0 * 129.0);
        assert_eq!(q("insert t {a: 20, s: 'x'}"), 507);
        assert_eq!(
            q("set t {s: 'longer than the twenty bytes it was'} where a = 1"),
            507
        );
        assert_eq!(q("set t {s: 'less'} where a = 1"), 200);
        assert_eq!(q("del t where a > 2"), 200);
        assert_eq!(q("insert t {a: 20, s: 'x'}"), 200);
        fennec_hold(h, 0.0, 0.0, 0.0);
        for a in 0..20 {
            assert_eq!(
                q(&format!("insert t {{a: {a}, s: 'twenty bytes of text'}}")),
                200
            );
        }
        fennec_close(h);
    }
}
