//! A replica that syncs with a server, as a state machine with no I/O of
//! its own: what the native bindings' `Fennec.sync` runs, each over its
//! platform's HTTP client.
//!
//! ## Why the network is the binding's
//!
//! iOS (ATS) and Android refuse cleartext HTTP by default, and a server is
//! reached through TLS in front of it (Caddy, Cloudflare). fennecdb's own
//! HTTP client has no TLS and should not grow one: the platform's client
//! has the system's trust store, its proxies, its power management and its
//! certificate pinning. So the requests and the change stream are made by
//! `URLSession`, `HttpURLConnection` and `dart:io`'s `HttpClient`, and
//! everything else -- what to ask, what an answer means, what is written --
//! is here, once, with one suite of tests (`tests/sync.rs`).
//!
//! ## Events in, actions out
//!
//! A binding feeds what happened -- an answer to a request
//! ([`Sync::response`]), a stream's status, bytes and end ([`Sync::opened`],
//! [`Sync::bytes`], [`Sync::closed`]), a timer it was asked for
//! ([`Sync::timer`]), the network or a new token ([`Sync::signal`]) -- and
//! performs what [`Sync::actions`] hands back, a JSON array:
//!
//! - `{"do":"request","id":N,"method":"GET"|"POST","url":..,"headers":{..},"body":..}`
//! - `{"do":"stream","id":N,"url":..,"headers":{..}}`: an SSE stream, its
//!   bytes fed as they come
//! - `{"do":"cancel","id":N}`: the stream ends
//! - `{"do":"wait","id":N,"ms":M}`: a timer
//! - `{"do":"token","code":..,"had_token":B,"attempt":N}`: the server said
//!   401, and nothing is sent until a token is handed over. `code` is the
//!   one the server named, null for none -- [`TOKEN_EXPIRED`] where the
//!   token's `exp` passed; `had_token` whether the refused request carried
//!   a token at all; `attempt` the asks in a row since the server last took
//!   the token held, 2 and on where the one handed over at the last ask was
//!   refused too, an expiry starting it at 1 again for the token the server
//!   took last or the first handed over since ([`Sync::want_token`]). A
//!   binding asks its issuer for a token at every one, whatever the code:
//!   the server keeps no list of revoked tokens, so only the issuer knows a
//!   session ended. Past 1 the action comes after a wait, 1 s doubling to
//!   60 s ([`TOKEN_BACKOFF_MS`]), which the same token handed over again
//!   does not end; a refusal of a token since replaced is sent again with
//!   the new one, never asked about. One ask is out at a time: a binding
//!   answers it with `{"token":..}`, or with `{"token_failed":".."}` where
//!   its provider threw or handed over none -- the status's `token` says
//!   so -- and only then does `{"online":true}` ask again. Nothing bounds a
//!   provider's time, which may be a sign-in's: one that never returns is
//!   called no second time, and a token the app hands over itself gets the
//!   sync going
//! - `{"do":"changed"}`: the replica changed, live queries look again
//! - `{"do":"refused","status":S,"message":..,"query":..,"quota":..,"reason":..}`:
//!   the server refused a write, which was put back; `quota` is there where
//!   a tenant's quota refused it (a 507 of `bytes` or `rows`), `reason`
//!   where a `require <n> else '<reason>'` did (a 412)
//! - `{"do":"status"}`: [`Sync::status`] has something new to say
//!
//! A write through `fennec_query` on a synced handle comes here
//! ([`Sync::write`]): applied to the replica at once, and sent after.
//!
//! ## What the file holds
//!
//! The replica's collections, and three of the sync's own, written in the
//! same blocks as what they describe, so a crash leaves the two agreeing:
//! `_sync_shapes` (each shape's cursor and whether it was seeded),
//! `_sync_queue` (the writes the server has not answered, each with its
//! idempotency key and what puts it back) and `_sync_temps` (the rows an
//! optimistic insert made under a temporary id, until the server's copy
//! arrives). A replica opened again resumes from its cursors, and sends its
//! queue first, under the keys it was written with. A seed sent in parts
//! has each part but the last in `_sync_seed` until the last lands them
//! all in one block ([`Sync::seed`]): nothing reads a shape half seeded,
//! and nothing holds the seed whole.

pub mod account;
pub mod shape;
pub mod sse;

use crate::Prepared;
use fennec_core::json;
use fennec_core::prelude::*;
use fennec_core::query::{eval, EvalCtx, Require, RowAccess};
use fennec_ql::lexer::Tok;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Where the temporary ids of optimistic rows start: far from a server's,
/// as `web/fennec.js` has it.
pub const TEMP_BASE: i64 = 1 << 52;

/// Past the last of them: 2^32 are more than a replica makes, and ids a
/// clock gave a server's rows, `ms * 4096 + n`, lie between here and 2^53.
const TEMP_END: i64 = TEMP_BASE + (1 << 32);

/// The code fennec-server tells a token past its `exp` by, on a request's
/// 401 and on the `error` event that ends a stream at the `exp`
/// (fennec-http's `access::EXPIRED_CODE`): an app refreshes the token
/// silently at it. A 401 naming no code is no sign-out either -- a key
/// since removed, an older server's expiry and none sent are cured by a
/// fresh token, a key not fetched yet and an `nbf` not reached by waiting
/// -- so the code tells an app what it can be sure of, never that it must
/// sign out.
pub const TOKEN_EXPIRED: &str = "token_expired";

/// Backoff: from this, doubling, up to [`BACKOFF_MAX_MS`], with 30% jitter
/// so a server back up is not met by every client at once.
const BACKOFF_MS: u64 = 250;
/// Public for `crates/fennec-sim`, which holds every wait the core asks
/// for to it.
#[doc(hidden)]
pub const BACKOFF_MAX_MS: u64 = 15_000;

/// How long a stream stays open before its count of attempts starts
/// again: one keep-alive, which the server writes once 20 s passed with
/// nothing else (`--http-keepalive`'s default). Started again at the head,
/// as it was, a shape the server refuses only once the stream is open -- a
/// seed's look past a limit, a storage error, a proxy that answers 200 and
/// cuts -- opened again every 250 ms for as long as the cause lasted, and
/// the whole shape was seeded each time; at a seed or a change it looped
/// the same (`web/http.js`'s `live()` reset there and did). A stream that
/// stays open this long proved itself whatever it was sent, a resumed one
/// sent nothing at all among them. The timer is asked for only where the
/// count stands past 0, so a stream opened at the first try asks for none,
/// and one that ended before it runs out leaves it to run out unheard.
/// Public for `crates/fennec-sim`, which holds every wait to the backoff's
/// ceiling but this one.
#[doc(hidden)]
pub const PROVED_MS: u64 = 20_000;

/// The wait before a token is asked for again where the one handed over at
/// the last ask was refused too: from this, doubling, up to
/// [`TOKEN_BACKOFF_MAX_MS`], 30% jitter on top. A token minted at once is
/// refused for what minting does not change -- a key the server has not
/// fetched yet (a refresh job runs every few minutes), an `nbf` its clock
/// has not reached (seconds), an audience or issuer it does not take (for
/// good) -- so a second is the soonest one is worth asking for, and each
/// ask costs the issuer a token: past a minute between, a fleet of devices
/// meets an issuer's rate limit before a fix lands. The network's 250 ms
/// to 15 s would ask four times a minute for as long as it lasts, and
/// without any wait a provider that hands over a token at every ask looped
/// at the network's speed. The jitter is the network's: a rotation refuses
/// every device at once.
const TOKEN_BACKOFF_MS: u64 = 1_000;
/// Public for `crates/fennec-sim`, as [`BACKOFF_MAX_MS`] is.
#[doc(hidden)]
pub const TOKEN_BACKOFF_MAX_MS: u64 = 60_000;

/// The longest a server's `retry_after` is waited: past it the sync comes
/// back and is told again. A bound, since the browser's `setTimeout` fires
/// at once past 2^31 ms and the JS layer keeps the same rule.
const RETRY_AFTER_MAX_MS: u64 = 3_600_000;

pub use crate::ANSWER_MOST;

/// What an answer past [`ANSWER_MOST`] is told as: no answer, status 0.
pub const ANSWER_PAST: &str = "an answer past 128 MiB";

/// What a stream ended at an event past [`ANSWER_MOST`] says.
pub const EVENT_PAST: &str = "an event past 128 MiB";

/// The sync's own collections, and the statements over them, parsed once.
const STATE: &[&str] = &[
    "create collection if not exists _sync_shapes (collection text, shape text, cursor int, seeded bool)",
    "create collection if not exists _sync_queue (path text, body text, key text, undo text, label text)",
    "create collection if not exists _sync_temps (collection text, key text, op int, until int)",
    "create collection if not exists _sync_seed (collection text, part int, rows text)",
    "create collection if not exists _sync_history (collection text, history text)",
    "create collection if not exists _sync_account (account text)",
    "create collection if not exists _sync_schema (collection text, made text, sure bool)",
];
const PUT_SHAPE: usize = 0;
const PUT_OP: usize = 1;
const DEL_OP: usize = 2;
const PUT_TEMP: usize = 3;
const DEL_TEMP: usize = 4;
const PUT_PART: usize = 5;
const GET_PART: usize = 6;
const DEL_PARTS: usize = 7;
const PUT_HISTORY: usize = 8;
const PUT_ACCOUNT: usize = 9;
const PUT_SCHEMA: usize = 10;
const STATEMENTS: &[&str] = &[
    "put _sync_shapes {id: $1, collection: $2, shape: $3, cursor: $4, seeded: $5}",
    "put _sync_queue {id: $1, path: $2, body: $3, key: $4, undo: $5, label: $6}",
    "del _sync_queue where id = $1",
    "put _sync_temps {id: $1, collection: $2, key: $3, op: $4, until: $5}",
    "del _sync_temps where id = $1",
    "put _sync_seed {id: $1, collection: $2, part: $3, rows: $4}",
    "get _sync_seed where id = $1 select rows",
    "del _sync_seed where collection = $1",
    "put _sync_history {id: $1, collection: $2, history: $3}",
    "put _sync_account {id: 1, account: $1}",
    "put _sync_schema {id: $1, collection: $2, made: $3, sure: $4}",
];

/// Whether a collection is the sync's own.
fn own(name: &str) -> bool {
    use fennec_core::declared::{
        SYNC_ACCOUNT, SYNC_HISTORY, SYNC_QUEUE, SYNC_SCHEMA, SYNC_SEED, SYNC_SHAPES, SYNC_TEMPS,
    };
    matches!(
        name,
        SYNC_SHAPES
            | SYNC_QUEUE
            | SYNC_TEMPS
            | SYNC_SEED
            | SYNC_HISTORY
            | SYNC_ACCOUNT
            | SYNC_SCHEMA
    )
}

/// `t` as a JSON text, or `null`.
fn text_or_null(out: &mut String, t: Option<&str>) {
    match t {
        Some(t) => json::escape_into(out, t),
        None => out.push_str("null"),
    }
}

struct Shape {
    spec: shape::Spec,
    /// The server, the filter and the projection: a replica opened with
    /// another holds rows it should not, and is seeded again.
    fingerprint: String,
    row: i64,
    cursor: u64,
    /// The history `cursor` is of, as the last seed named it (`"history"`,
    /// none for the root's), kept in `_sync_history`: a stream resumed
    /// names it (`Fennec-History`), and the server seeds it again where it
    /// no longer holds the cursor on it -- a server back from a power loss
    /// at an older change, its next writes numbered with changes the
    /// stream already had.
    history: Option<String>,
    seeded: bool,
    stream: Option<u64>,
    /// The token the stream was opened with ([`Sync::carried`]).
    carried: Option<u64>,
    connected: bool,
    attempt: u32,
    waiting: bool,
    frames: sse::Frames,
    /// The server's schema changed: the collection is made again from it
    /// before the stream opens.
    rebuild: bool,
    /// Opened without `since` though seeded: the whole shape again, after
    /// the collection was made anew.
    fresh: bool,
    /// What its collection was made of ([`shape::Read`]'s text), kept in
    /// `_sync_schema`, empty for one an older sync made: a listing that makes
    /// the same leaves it as it is.
    made: String,
    /// Its collection was just made, and its stream has not dropped since:
    /// the seed that lands is taken as of the listing, milliseconds old.
    first: bool,
    /// Another seed landed since the listing was looked at, and a seed says
    /// nothing of the schema: it is asked for once more and compared
    /// ([`Sync::look`]).
    unsure: bool,
    /// Its stream ended at rows the replica refused: the listing is asked for
    /// before it opens again.
    refused: bool,
    /// The shape wanted the listing under way as it was asked for: one asked
    /// for before a change said the schema changed, or before a seed landed,
    /// is from before it.
    asked: bool,
    /// The comparisons in a row that differed, each second one of them a
    /// wait ([`Sync::make`]).
    differed: u32,
    /// Why the listing did not make its collection, until one does.
    unmade: Option<String>,
    /// It sits out the wait of its own a listing that did not make it began
    /// ([`Timer::Make`]), `tries` of them in a row: no other shape's
    /// listing is asked for it, and none waits for it.
    held: bool,
    tries: u32,
    /// What its collection was made without, as the app is told it, until it
    /// is made whole ([`Sync::make`]).
    lacks: Option<String>,
    /// A seed in parts under way: its change, and how many of its parts
    /// are in `_sync_seed`.
    staged: Option<(u64, u64)>,
    /// Parts of a seed its stream dropped are in `_sync_seed`, deleted at
    /// the next event ([`Sync::sweep`]).
    loose: bool,
}

/// What a seed or a change names of a collection ([`Sync::heard`]).
#[derive(Clone, Copy)]
enum Sent<'a> {
    /// A change: these ids, ascending, each as it is now or gone.
    Ids(&'a [DocId]),
    /// A seed: every id but these, the temporary rows it keeps.
    AllBut(&'a [DocId]),
}

/// A write the server has not answered.
struct Op {
    n: i64,
    path: String,
    body: String,
    key: String,
    undo: String,
    /// What its answer is held to ([`unwritten`]), for each step of `undo`
    /// that keeps it ([`Sync::write`]): read from its text at a start alone.
    /// Looked for there at each answer, an update of 500 rows, whose undo is
    /// 49 KB, cost 4% more.
    counts: Vec<[i64; 3]>,
    label: String,
    /// The rows its undo would delete or write back, ascending, each taken
    /// out once the server sent it ([`Sync::heard`]): as the write knew them,
    /// read from `undo` for one the file kept ([`Sync::touched`]).
    touched: Option<Vec<Row>>,
}

/// A row: its collection's place in [`Sync::names`], and its id.
type Row = (usize, DocId);

/// A row a write the server took changed here, until its stream tells of it:
/// a change names it, or passes the write without ([`Sync::drop_passed`]).
///
/// It stands with the first such write over it, whose reading of it is what
/// the stream last sent, and so what a later write of ours that fell short
/// puts back ([`Sync::unwritten`]): a scoped stream leaves out a row that shows
/// what it last showed, and one made and deleted between two of its looks.
///
/// In memory alone: a stream opened again names every row written since the
/// cursor kept, or sends the whole shape where it may leave one out. The row
/// the server did not write it names not: an app closed before its stream
/// passed the write goes on with it where the stream resumes.
struct Untold {
    /// The first write ([`Op::n`]) and what it would have put back.
    n: i64,
    undo: Arc<String>,
    /// The change the server's answer left the database at, the last write's.
    until: u64,
    /// Where it stands in [`Sync::passing`], at its `until` or before.
    at: u64,
}

/// What the server made of a step of a landed write's undo ([`Sync::unwritten`]).
#[derive(Clone, Copy, PartialEq)]
enum Took {
    /// Every row changed here, or more; an insert, which is refused or whole;
    /// an answer that does not say.
    All,
    /// Some of them.
    Part,
    /// None.
    Nothing,
    /// It is no statement's: an earlier write's undo left it ([`Sync::rebase`]).
    Undone,
}

/// A row an optimistic insert made, under a temporary id.
struct Temp {
    collection: String,
    key: String,
    temp: i64,
    /// The write it came with while the server has not answered it; 0 once
    /// it has.
    op: i64,
    /// Once answered, the change the server's answer left the database at:
    /// a stream past it holds the server's copy, or would, and a temporary
    /// row still here then is one the shape does not hold.
    until: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Timer {
    Stream(usize),
    /// Stream `.1` of shape `.0` has stayed open [`PROVED_MS`].
    Proved(usize, u64),
    Send,
    /// `GET /collections` again, which was not answered with a listing.
    Schema,
    /// The listing again for the shapes `held` alone.
    Make,
    /// The wait before a token is asked for again ([`TOKEN_BACKOFF_MS`]).
    Token,
}

/// Why the sync waits on a token: the token action's members, and where
/// the ask stands.
struct Want {
    code: Option<String>,
    had_token: bool,
    attempt: u32,
    stage: Stage,
}

/// Where the ask for a token stands: the status's `token.stage`.
#[derive(Clone, PartialEq)]
enum Stage {
    /// The wait before the binding is asked runs ([`TOKEN_BACKOFF_MS`]).
    Delayed,
    /// The binding was asked and has not answered. One ask is out at a
    /// time: asked again meanwhile, a provider still at work would be
    /// called twice for one refusal, and the second token, coming late,
    /// would end the wait the first one's refusal began.
    Asked,
    /// The binding said none came (`{"token_failed":..}`), and why: its
    /// provider threw or handed over none, and `{"online":true}` asks
    /// again.
    Failed(String),
}

impl Want {
    /// The status's error while the token is wanted, said from where its
    /// ask stands ([`Sync::status`]).
    fn message(&self) -> String {
        match &self.stage {
            Stage::Delayed => {
                "the token handed over was refused too (401): another is asked for after a wait"
                    .into()
            }
            Stage::Asked => match (self.code.as_deref(), self.had_token) {
                (Some(TOKEN_EXPIRED), _) => "the token expired (401): a fresh one is wanted",
                (_, false) => "the server wants a token (401): none was sent",
                _ => "the server refused the token (401): a fresh one is wanted",
            }
            .into(),
            Stage::Failed(why) if why.is_empty() => "the token provider failed".into(),
            Stage::Failed(why) => format!("the token provider failed: {why}"),
        }
    }
}

struct Fault {
    message: String,
    status: u16,
    /// A connection's, cleared once the replica is back: a refusal stays.
    connection: bool,
    /// The tenant's quota the server named (`bytes`, `streams`, ...), so an
    /// app tells "the server holds this tenant to its share" from "the
    /// network is gone" in a status that reads `offline` for both.
    quota: Option<String>,
}

/// What an answer says beyond its words, read from the body fennec-server
/// writes beside its headers: the tenant's quota (`"quota"`, the
/// `Fennec-Quota` header's) and how long to stay away (`"retry_after_ms"`,
/// the wait itself, or `"retry_after"`, `Retry-After`'s seconds rounded
/// up, where it is not said). The body, since that is what a binding hands
/// the core: headers would take a parameter more through the C ABI and
/// every binding, and a browser on another origin reads a header only
/// where the server lists it for CORS.
#[derive(Default)]
struct Said {
    quota: Option<String>,
    /// Milliseconds, 0 for none.
    retry_ms: u64,
    /// What a `require <n> else '<reason>'` the server found unmet said.
    reason: Option<String>,
    /// The code the server tells the refusal by, where it has one
    /// ([`TOKEN_EXPIRED`]): read from the body alone, never its words.
    code: Option<String>,
}

fn said(body: &str) -> Said {
    let Ok(m) = members(body) else {
        return Said::default();
    };
    let text = |name: &str| {
        field(&m, name)
            .and_then(|q| json::parse(q).ok())
            .and_then(|q| match q {
                Value::Text(q) if !q.is_empty() => Some(q),
                _ => None,
            })
    };
    let quota = text("quota");
    let positive = |name: &str| match field(&m, name).and_then(|s| json::parse(s).ok()) {
        Some(Value::Int(n)) if n > 0 => n as f64,
        Some(Value::Float(f)) if f > 0.0 => f,
        _ => 0.0,
    };
    // The wait itself where the server says it (`retry_after_ms`), whole
    // seconds rounded up otherwise: a bucket of 600 rows a second refills
    // a row in 1.7 ms, and its `retry_after` says a second.
    let ms = match positive("retry_after_ms") {
        0.0 => positive("retry_after") * 1000.0,
        ms => ms,
    };
    Said {
        quota,
        retry_ms: (ms as u64).min(RETRY_AFTER_MAX_MS),
        reason: text("reason"),
        code: text("code"),
    }
}

/// A small generator for keys, seeded by the binding from the platform's
/// secure source: a business key decides which rows are one, so two
/// devices must not make the same (splitmix64, two lanes for 128 bits).
struct Rng(u64, u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0 ^ self.1.rotate_left(17);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.1 = self.1.wrapping_add(z | 1);
        z ^ (z >> 31)
    }

    /// A version-4 UUID's text, as `crypto.randomUUID` makes the JS layer's.
    fn uuid(&mut self) -> String {
        let (a, b) = (self.next(), self.next());
        let a = (a & !0xf000) | 0x4000;
        let b = (b & !(0xc << 60)) | (0x8 << 60);
        format!(
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            a >> 32,
            (a >> 16) & 0xffff,
            a & 0xffff,
            b >> 48,
            b & 0xffff_ffff_ffff
        )
    }
}

/// A replica's sync: its shapes, its queue and its connections.
pub struct Sync {
    url: String,
    token: Option<String>,
    /// Whose the replica is ([`account::of`]): the first token's it held,
    /// kept in `_sync_account`; `None` until one is handed over. A token of
    /// another is refused ([`Sync::start`], [`Sync::signal`]).
    account: Option<String>,
    /// Bumped at each other token handed over: what a request carried is
    /// this number, so a 401 to one sent before is told from a refusal of
    /// the token the sync holds now ([`Sync::carried`]).
    token_gen: u64,
    /// How many times in a row a token was asked for since the server last
    /// took the one held: the token action's `attempt`.
    token_asks: u32,
    /// The token last refused for its expiry ([`Sync::token_gen`]): refused
    /// for its expiry again, it was handed back as it was.
    expired_gen: Option<u64>,
    /// The token the server last took ([`Sync::answered`]), and the first
    /// one handed over since, which it has not: an expiry of either starts
    /// the count over ([`Sync::want_token`]).
    taken: Option<u64>,
    untaken: Option<u64>,
    /// Why the sync waits on a token, while it does.
    want: Option<Want>,
    shapes: Vec<Shape>,
    queue: Vec<Op>,
    untold: HashMap<Row, Untold>,
    /// By a [`Row`]'s collection: its `untold` rows in the order its stream
    /// passes them, each at its `at`, and some told of since.
    passing: Vec<VecDeque<(u64, DocId)>>,
    /// The collections a [`Row`] names: each shape's at its place, then those
    /// of no shape any more that a write kept from before names.
    names: Vec<String>,
    temps: Vec<Temp>,
    next_temp: i64,
    next_n: i64,
    state: Vec<Statement>,
    rng: Rng,
    next_id: u64,
    outbox: Vec<String>,
    /// Each timer asked for, and whether it waits out a server's
    /// `retry_after`: the network's signal forgets the backoff, not that.
    timers: Vec<(u64, Timer, bool)>,
    /// The request under way: its id, the write it sends and the token it
    /// carried.
    sending: Option<(u64, i64, Option<u64>)>,
    send_attempt: u32,
    send_waiting: bool,
    /// `GET /collections` under way: its id and the token it carried.
    schema_req: Option<(u64, Option<u64>)>,
    schema_attempt: u32,
    schema_waiting: bool,
    /// Writes left from before are sent before the streams open, so what
    /// they bring holds them; a write the server cannot take now lets the
    /// streams go ahead.
    flushing: bool,
    /// Told the network is gone (`{"online":false}`).
    offline: bool,
    /// Waiting for a token after a 401.
    paused: bool,
    stopped: bool,
    fault: Option<Fault>,
    /// Why `GET /collections` was not answered with one, until it is. Apart
    /// from `fault`, as each shape's `unmade` and `lacks` are: a write's
    /// answer and another shape's stream take a connection's back, and with
    /// it went why a shape stood still, `offline` with no error between two
    /// tries.
    listing: Option<Fault>,
    last_state: &'static str,
}

/// An expression with no row: a value or a parameter.
struct NoRow;
impl RowAccess for NoRow {
    fn id(&self) -> DocId {
        0
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        Err(Error::Query(format!(
            "field `{name}` cannot be accessed in this context: a text goes in quotes, `'{name}'`"
        )))
    }
}

/// A list of the top-level members of a JSON object, each value's text as
/// it stands: a seed's rows are read where they lie, not parsed twice. A
/// text's ends are a quote and where `skip` stops, past an ASCII byte or
/// at the end, so char boundaries: `get` slices it without the str slice
/// panic.
fn members(src: &str) -> Result<Vec<(String, &str)>> {
    let b = src.as_bytes();
    let bad = || Error::Query("malformed JSON from the server".into());
    let mut i = 0;
    let ws = |i: &mut usize| {
        while b.get(*i).is_some_and(|c| c.is_ascii_whitespace()) {
            *i += 1
        }
    };
    ws(&mut i);
    if b.get(i) != Some(&b'{') {
        return Err(bad());
    }
    i += 1;
    let mut out = Vec::new();
    loop {
        ws(&mut i);
        match b.get(i) {
            Some(b'}') => return Ok(out),
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(b'"') => {}
            _ => return Err(bad()),
        }
        let start = i;
        i = skip(b, i).ok_or_else(bad)?;
        let key = match json::parse(src.get(start..i).ok_or_else(bad)?)? {
            Value::Text(k) => k,
            _ => return Err(bad()),
        };
        ws(&mut i);
        if b.get(i) != Some(&b':') {
            return Err(bad());
        }
        i += 1;
        ws(&mut i);
        let start = i;
        i = skip(b, i).ok_or_else(bad)?;
        out.push((key, src.get(start..i).ok_or_else(bad)?));
    }
}

/// Past the JSON value at `i`.
fn skip(b: &[u8], mut i: usize) -> Option<usize> {
    match *b.get(i)? {
        b'"' => {
            i += 1;
            loop {
                match *b.get(i)? {
                    b'\\' => i += 2,
                    b'"' => return Some(i + 1),
                    _ => i += 1,
                }
            }
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            loop {
                match *b.get(i)? {
                    b'"' => {
                        i = skip(b, i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        _ => {
            while b
                .get(i)
                .is_some_and(|c| !matches!(c, b',' | b'}' | b']') && !c.is_ascii_whitespace())
            {
                i += 1;
            }
            Some(i)
        }
    }
}

fn field<'a>(m: &[(String, &'a str)], name: &str) -> Option<&'a str> {
    m.iter().find(|(k, _)| k == name).map(|(_, v)| *v)
}

/// The ids of a JSON array of them.
fn ids(src: &str) -> Result<Vec<DocId>> {
    match json::parse_json(src)? {
        Value::List(l) => l
            .iter()
            .map(|v| match v {
                Value::Int(n) if *n >= 0 => Ok(*n as DocId),
                _ => Err(Error::Query("an id that is not one".into())),
            })
            .collect(),
        _ => Err(Error::Query("ids that are not a list".into())),
    }
}

/// The json fields and points of a collection, which a document's JSON keeps as
/// written.
fn json_fields(db: &Database, collection: &str) -> Vec<String> {
    db.collection(collection)
        .map(|c| {
            c.schema
                .fields
                .iter()
                .filter(|f| f.ty.keeps_numbers())
                .map(|f| f.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Documents as they came in JSON, each value a literal.
fn put_docs(collection: &str, docs: Vec<Vec<(String, Value)>>) -> Statement {
    Statement::Put {
        collection: collection.to_string(),
        docs: docs
            .into_iter()
            .map(|d| d.into_iter().map(|(k, v)| (k, Expr::Lit(v))).collect())
            .collect(),
        insert: false,
        if_absent: false,
        docs_param: None,
        else_set: None,
        require: None,
        pick: None,
    }
}

fn del_ids(collection: &str, ids: &[DocId]) -> Statement {
    Statement::Delete {
        collection: collection.to_string(),
        filter: Some(Expr::In(
            Box::new(Expr::Field("id".into())),
            ids.iter()
                .map(|&i| Expr::Lit(Value::Int(i as i64)))
                .collect(),
        )),
        require: None,
        pick: None,
    }
}

/// A key's text, as `String(k)` makes it in JS: a text as it is, anything
/// else as its JSON.
fn key_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Text(s) => Some(s.clone()),
        v => Some(json::to_string(v)),
    }
}

/// The ids a step of an undo would delete or write back.
fn ids_of(step: &Value) -> Vec<DocId> {
    let mut ids = id_list(step, "del");
    if let Some(Value::Text(rows)) = shape::member(step, "put") {
        if let Ok(Value::List(rows)) = json::parse_json(rows) {
            let id = |r| shape::member(r, "id").map(|v| int_of(v) as DocId);
            ids.extend(rows.iter().filter_map(id));
        }
    }
    ids
}

fn collection_of(step: &Value) -> Option<&str> {
    match shape::member(step, "c") {
        Some(Value::Text(c)) => Some(c),
        _ => None,
    }
}

/// `step` for the ids `run` takes alone: the others it holds are `kept`, as
/// the ones the server sent since are.
fn step_for(mut step: Value, run: impl Fn(DocId) -> bool) -> Value {
    let mut rest = ids_of(&step);
    rest.retain(|&id| !run(id));
    keep(&mut step, &rest);
    step
}

/// Takes the rows of collection `i` that `sent` names out of `rows`, once run
/// to its end: their ids, ascending.
fn told<'a>(rows: &'a mut Vec<Row>, i: usize, sent: Sent<'a>) -> impl Iterator<Item = DocId> + 'a {
    // Looked for first: a change names a few rows, and a write waiting may
    // hold thousands.
    let all = match sent {
        Sent::Ids(ids) => ids.iter().any(|&id| rows.binary_search(&(i, id)).is_ok()),
        Sent::AllBut(_) => true,
    };
    let end = if all { rows.len() } else { 0 };
    let named = move |r: &mut Row| match sent {
        _ if r.0 != i => false,
        Sent::Ids(ids) => ids.binary_search(&r.1).is_ok(),
        Sent::AllBut(keep) => !keep.contains(&r.1),
    };
    rows.extract_if(..end, named).map(|r| r.1)
}

/// The rows each line of a write's answer counts, `None` for one that does
/// not say. An answer of counts alone, as a server writes it, is read as it
/// stands: parsed, a batch's was a hundredth of the batch and its answer.
fn counted(body: &str) -> Vec<Option<i64>> {
    let list = match body.split_once('[') {
        Some((head, list)) if head.ends_with("\"results\":") => list.strip_suffix("]}"),
        _ => Some(body),
    };
    let count = |r: &str| {
        let n = r.strip_prefix("{\"affected\":")?.strip_suffix('}')?;
        n.parse().ok()
    };
    let each: Vec<_> = list.unwrap_or("").split(',').map(count).collect();
    if !each.contains(&None) {
        return each;
    }
    let answer = json::parse_json(body).unwrap_or(Value::Null);
    let each = match shape::member(&answer, "results") {
        Some(Value::List(each)) => each.as_slice(),
        _ => std::slice::from_ref(&answer),
    };
    let count = |r| match shape::member(r, "affected") {
        Some(Value::Int(n)) => Some(*n),
        _ => None,
    };
    each.iter().map(count).collect()
}

/// An undo's steps, none where its text is no list.
fn steps_of(undo: &str) -> Vec<Value> {
    match json::parse_json(undo) {
        Ok(Value::List(steps)) => steps,
        _ => Vec::new(),
    }
}

/// A step's `count`, after the members it has.
fn count_into(undo: &mut String, count: [i64; 3]) {
    undo.push_str(",\"count\":");
    for (at, n) in count.into_iter().enumerate() {
        undo.push(if at == 0 { '[' } else { ',' });
        json::int_into(undo, n);
    }
    undo.push(']');
}

/// The counts an undo's text keeps, as [`Op::counts`] holds them.
fn counts_of(undo: &str) -> Vec<[i64; 3]> {
    let count = |s: &Value| match shape::member(s, "count") {
        Some(Value::List(l)) => l.iter().map(int_of).collect::<Vec<_>>().try_into().ok(),
        _ => None,
    };
    steps_of(undo).iter().filter_map(count).collect()
}

/// What `d`, a document, gives `f`: nothing where it is null.
fn given(d: &[(String, Value)], f: &str) -> Option<Value> {
    d.iter()
        .find(|(k, v)| k == f && !v.is_null())
        .map(|(_, v)| v.clone())
}

/// The id of a row of `c` holding `v` in `field`, if one does.
fn holding(db: &mut Database, c: &str, field: &str, v: Value) -> Result<Option<i64>> {
    let sel = Select {
        collection: c.to_string(),
        filter: Some(Expr::Cmp(
            CmpOp::Eq,
            Box::new(Expr::Field(field.to_string())),
            Box::new(Expr::Lit(v)),
        )),
        limit: Some(Count::N(1)),
        ..Default::default()
    };
    Ok(match db.execute_with(&Statement::Select(sel), &[])? {
        Response::Rows(rs) => rs.rows.first().map(|r| r.id as i64),
        _ => None,
    })
}

/// A step's list of ids by name: `del` or `kept`.
fn id_list(step: &Value, name: &str) -> Vec<DocId> {
    match shape::member(step, name) {
        Some(Value::List(ids)) => ids.iter().map(|v| int_of(v) as DocId).collect(),
        _ => Vec::new(),
    }
}

/// The ids a step deletes: its `del` but the `kept`.
fn gone_by(step: &Value) -> Vec<DocId> {
    let mut ids = id_list(step, "del");
    if !ids.is_empty() {
        let kept: HashSet<DocId> = id_list(step, "kept").into_iter().collect();
        ids.retain(|id| !kept.contains(id));
    }
    ids
}

/// `undo` again with `hit` among the `kept` of its steps over `c`: of several,
/// each its own of them, since an insert `if absent` is a step a document and
/// every id in each was the square of them, 425 MB at 5 000.
fn keep_in(undo: &str, c: &str, hit: &[DocId]) -> Result<String> {
    let mut steps = json::parse_json(undo)?;
    let Value::List(list) = &mut steps else {
        return Ok(undo.to_string());
    };
    let over = |s: &Value| collection_of(s) == Some(c);
    let several = list.iter().filter(|s| over(s)).nth(1).is_some();
    let sent: HashSet<DocId> = hit.iter().copied().collect();
    for step in list.iter_mut().filter(|s| over(s)) {
        let mut own = hit.to_vec();
        if several {
            own = ids_of(step);
            own.retain(|id| sent.contains(id));
        }
        keep(step, &own);
    }
    Ok(json::to_string(&steps))
}

/// `ids` among the `kept` of `step`.
fn keep(step: &mut Value, ids: &[DocId]) {
    let Value::Object(m) = step else { return };
    let more = ids.iter().map(|&id| Value::Int(id as i64));
    match m.iter_mut().find(|(k, _)| k == "kept") {
        Some((_, Value::List(kept))) => kept.extend(more),
        _ if ids.is_empty() => {}
        _ => m.push(("kept".into(), Value::List(more.collect()))),
    }
}

fn rows_json(rs: &ResultSet) -> String {
    let mut out = String::new();
    json::rows_array_into(&mut out, rs);
    out
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        _ => String::new(),
    }
}

fn int_of(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Float(f) => *f as i64,
        _ => 0,
    }
}

/// The first name in `docs` that no field of the collection has, `None`
/// where it has them all: rows of another schema than the replica's
/// ([`Sync::refresh`]).
fn unlisted<'a>(
    db: &Database,
    collection: &str,
    docs: &'a [Vec<(String, Value)>],
) -> Option<&'a str> {
    let fields = db.collection(collection).map(|c| &c.schema.fields);
    let held = |k: &str| fields.as_ref().is_ok_and(|f| f.iter().any(|f| f.name == k));
    docs.iter()
        .flatten()
        .map(|(k, _)| k.as_str())
        .find(|k| *k != "id" && !held(k))
}

/// The collection made again by `create`, the server's schema, its rows
/// kept in the fields it still has: the replica reads as it did until the
/// seed writes the shape over it, and the rows of writes not yet answered
/// stay as a seed keeps them. A field of another type now comes with the
/// seed: put back as it was, it was refused, the block with it, and asked for
/// again at every backoff. A `required` a row held has no value for is asked
/// of no write until the collection is next made: rows and block were refused
/// for it too, and then the rows left to the seed, an app offline for a day
/// after a field was renamed reading none.
fn remake(db: &mut Database, collection: &str, create: &Statement) -> Result<()> {
    let was = db.collection(collection)?.schema.clone();
    let held = match db.execute_with(
        &Statement::Select(Select {
            collection: collection.to_string(),
            ..Default::default()
        }),
        &[],
    )? {
        Response::Rows(rs) => rs,
        _ => ResultSet::default(),
    };
    let mut create = create.clone();
    let mut docs: Vec<Vec<(String, Value)>> = Vec::new();
    if let Statement::CreateCollection { schema, .. } = &mut create {
        let same = |k: &str| match (was.field(k), schema.field(k)) {
            (Some(was), Some(is)) => was.ty == is.ty,
            _ => false,
        };
        let kept: Vec<bool> = held.columns.iter().map(|k| same(k)).collect();
        docs.extend(held.rows.into_iter().map(|r| {
            let columns = held.columns.iter().zip(&kept).zip(r.values);
            let mut d = vec![("id".to_string(), Value::Int(r.id as i64))];
            d.extend(
                columns
                    .filter_map(|((k, kept), v)| (*kept && !v.is_null()).then(|| (k.clone(), v))),
            );
            d
        }));
        for f in schema.fields.iter_mut().filter(|f| f.required) {
            f.required = (docs.iter()).all(|d| d.iter().any(|(k, _)| *k == f.name));
        }
    }
    // The server's schema, which a replica cannot refuse: a named statement
    // it breaks is marked broken (`Database::internally`).
    let drop = fennec_ql::parse_one(&format!("drop collection {collection}"))?;
    db.internally(|db| -> Result<()> {
        db.execute_with(&drop, &[])?;
        db.execute_with(&create, &[])?;
        Ok(())
    })?;
    if !docs.is_empty() {
        db.execute_with(&put_docs(collection, docs), &[])?;
    }
    Ok(())
}

/// `{"query":..,"params":[..]}`, a `POST /query` body and a `/batch` line.
fn query_body(text: &str, params: &[Value]) -> String {
    let mut out = String::from("{\"query\":");
    json::escape_into(&mut out, text);
    out.push_str(",\"params\":[");
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json::value_into(&mut out, p);
    }
    out.push_str("]}");
    out
}

/// `{a: $1, ...}` of fields whose values are known: every value a
/// parameter, so nothing of a value reaches the text.
fn render_doc(d: &[(String, Value)], params: &mut Vec<Value>) -> String {
    let mut text = String::from("{");
    for (j, (k, v)) in d.iter().enumerate() {
        if j > 0 {
            text.push_str(", ");
        }
        params.push(v.clone());
        text.push_str(&format!("{k}: ${}", params.len()));
    }
    text.push('}');
    text
}

/// `put c [{a: $1, ...}, ...]`.
fn render_put(
    collection: &str,
    insert: bool,
    docs: &[Vec<(String, Value)>],
) -> (String, Vec<Value>) {
    let mut params = Vec::new();
    let docs: Vec<String> = docs.iter().map(|d| render_doc(d, &mut params)).collect();
    let verb = if insert { "insert" } else { "put" };
    // As the builders write it, one document bare: the request is the same
    // text from every platform (`integrations/sync-scenarios.json`).
    let body = match docs.as_slice() {
        [one] => one.clone(),
        _ => format!("[{}]", docs.join(", ")),
    };
    (format!("{verb} {collection} {body}"), params)
}

/// A `get ... require` beside a synced write: the guard would be the
/// replica's count, and the server -- whose rows the write lands on --
/// never sent it. The browser's `batch()` refuses one in the same words.
const GUARDED: &str = "a `get ... require` counts the replica's rows and is not sent: a write \
                       guarded by a read goes to the server itself";

/// An upsert into a synced collection whose documents do not each name
/// the shape's key or an id, refused before anything is applied, as the
/// browser's sync refuses it (`integrations/sync-scenarios.json`).
const UPSERT_KEY: &str = "an upsert into a synced collection names each document's key or id: \
                          the replica finds the row by it, and the server's copy is matched by it";

/// A write with `require` that reaches a row whose insert the server has not
/// answered: refused before anything is applied, as the browser's sync
/// refuses it (`integrations/sync-scenarios.json`).
const REQUIRE_UNANSWERED: &str =
    "a write with `require` cannot reach a row whose insert the server has not answered yet";

/// A synced `set` or `del` with `order`, `limit` or `returning`: a job
/// queue's claim. The replica would pick its own rows and answer them, and
/// the server -- sent the text -- would pick its own: two workers' replicas
/// each told they hold the same job. Refused before anything is applied,
/// as the browser's sync refuses it (`integrations/sync-scenarios.json`).
const PICKED: &str = "a synced write that picks its rows with `order` or `limit`, or answers \
                      them with `returning`, would pick and answer the replica's: it goes to \
                      the server itself";

/// A named statement's call, definition or drop on a synced database. A
/// replica holds its shapes' rows, not its server's statements: a call
/// would run against the replica's part of the rows -- a transfer's credit
/// finding no account the shape does not hold, its `require` counting the
/// replica's rows -- and a definition would be one the server never had.
/// Refused whatever else the text holds, before any of it is applied or
/// queued, as the browser's sync refuses it
/// (`integrations/sync-scenarios.json`); forwarding the call instead would
/// need settling by the collections a body writes and a barrier in the
/// queue (`docs/design/named-statements.md`).
const NAMED: &str = "a synced database runs no named statement: `call`, `create statement` and \
                     `drop statement` go to the server through its HTTP client, and what a call \
                     writes comes back through the shapes' streams";

/// A start's seed missing, short or not hexadecimal.
const SEED: &str = "sync: `seed` is 32 hexadecimal digits, random and new at each start: the \
                    keys the writes are sent under are made from it";

/// What [`Sync::write`] made of one statement.
struct Applied {
    /// The lines the server is sent: a text and its parameters.
    lines: Vec<(String, Vec<Value>)>,
    /// What puts the replica back: `{"c":..,"del":[..],"put":[..]}`, and of
    /// an insert `if absent` one a document, its `count` beside them
    /// ([`Sync::write`]).
    undo: String,
    /// The ids `undo` names ([`Op::touched`]).
    ids: Vec<DocId>,
    response: Response,
    temps: Vec<(String, i64)>,
}

impl Sync {
    /// Attaches a sync to `db`: `config` is
    /// `{"url":..,"token":..,"seed":"<32 hex>","shapes":[{collection,where?,select?,key?}]}`,
    /// read whole: any other member, and a seed that is not 32 hexadecimal
    /// digits, is refused -- read as the digits it had, two devices, or two
    /// starts of one, gave their writes one key, and a server answered the
    /// second's as the first's. Makes the sync's own collections and reads
    /// what they hold; asks for nothing yet -- [`Sync::actions`] says what
    /// to do first.
    pub fn start(db: &mut Database, config: &str) -> Result<Sync> {
        let cfg = json::parse_json(config)?;
        let takes = ["url", "token", "seed", "shapes"];
        shape::only(&cfg, "sync: the configuration", &takes)?;
        let url = match shape::member(&cfg, "url") {
            Some(Value::Text(u)) if !u.is_empty() => u.trim_end_matches('/').to_string(),
            _ => return Err(Error::Query("sync: `url` is required".into())),
        };
        let token = match shape::member(&cfg, "token") {
            Some(Value::Text(t)) => Some(t.clone()).filter(|t| !t.is_empty()),
            None | Some(Value::Null) => None,
            Some(_) => return Err(Error::Query("sync: `token` is a text".into())),
        };
        let digits = |t: &&String| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit());
        let seed = match shape::member(&cfg, "seed") {
            Some(Value::Text(t)) => Some(t).filter(digits),
            _ => None,
        };
        let Some((a, b)) = seed.and_then(|t| t.split_at_checked(16)) else {
            return Err(Error::Query(SEED.into()));
        };
        let lane = |s: &str| u64::from_str_radix(s, 16).unwrap_or(0);
        let rng = Rng(lane(a), lane(b) ^ 0x6a09_e667_f3bc_c908);
        let mut shapes: Vec<Shape> = Vec::new();
        if let Some(Value::List(list)) = shape::member(&cfg, "shapes") {
            for s in list {
                let spec = shape::spec(s)?;
                if own(&spec.collection) {
                    return Err(Error::Query(format!(
                        "`{}` is the sync's own collection",
                        spec.collection
                    )));
                }
                if shapes.iter().any(|x| x.spec.collection == spec.collection) {
                    return Err(Error::Query(format!(
                        "two shapes for `{}`: one collection per shape (a seed has to say \
                         \"this is the whole collection\")",
                        spec.collection
                    )));
                }
                let mut fp = format!("{url}|");
                for (k, v) in &spec.params {
                    fp.push_str(&format!("{k}={v}&"));
                }
                if let Some(sel) = &spec.select {
                    fp.push_str(&format!("|{}", sel.join(",")));
                }
                shapes.push(Shape {
                    spec,
                    fingerprint: fp,
                    row: 0,
                    cursor: 0,
                    history: None,
                    seeded: false,
                    stream: None,
                    carried: None,
                    connected: false,
                    attempt: 0,
                    waiting: false,
                    frames: Default::default(),
                    rebuild: false,
                    fresh: false,
                    made: String::new(),
                    first: false,
                    unsure: false,
                    refused: false,
                    asked: false,
                    differed: 0,
                    unmade: None,
                    held: false,
                    tries: 0,
                    lacks: None,
                    staged: None,
                    loose: false,
                });
            }
        }
        if shapes.is_empty() {
            return Err(Error::Query("at least one shape is required".into()));
        }
        // Whose the replica is, read before anything is written: started
        // under another account's token, it is refused as it stands, its
        // unsent writes kept for its own account's next start.
        let kept = Self::account_kept(db)?;
        let named = token.as_deref().and_then(account::of);
        if matches!((&kept, &named), (Some(k), Some(n)) if k != n) {
            return Err(Error::Query(format!("sync: {}", account::FOREIGN)));
        }
        let state = STATEMENTS
            .iter()
            .map(|s| fennec_ql::parse_one(s))
            .collect::<Result<Vec<_>>>()?;

        // The sync's collections, made in one block, and the account a
        // replica no token was handed to before takes from this one's.
        let bind = named.as_ref().filter(|_| kept.is_none());
        db.begin()?;
        for text in STATE {
            if let Err(e) = db.execute_with(&fennec_ql::parse_one(text)?, &[]) {
                db.rollback();
                return Err(e);
            }
        }
        if let Some(n) = bind {
            if let Err(e) = db.execute_with(&state[PUT_ACCOUNT], &[Value::Text(n.clone())]) {
                db.rollback();
                return Err(e);
            }
        }
        db.commit()?;

        let mut sync = Sync {
            url,
            // The token started with is the first one handed over.
            untaken: token.as_ref().map(|_| 0),
            token,
            account: kept.or(named),
            token_gen: 0,
            token_asks: 0,
            expired_gen: None,
            taken: None,
            want: None,
            names: shapes.iter().map(|s| s.spec.collection.clone()).collect(),
            shapes,
            queue: Vec::new(),
            untold: HashMap::new(),
            passing: Vec::new(),
            temps: Vec::new(),
            next_temp: TEMP_BASE,
            next_n: 1,
            state,
            rng,
            next_id: 1,
            outbox: Vec::new(),
            timers: Vec::new(),
            sending: None,
            send_attempt: 0,
            send_waiting: false,
            schema_req: None,
            schema_attempt: 0,
            schema_waiting: false,
            flushing: false,
            offline: false,
            paused: false,
            stopped: false,
            fault: None,
            listing: None,
            last_state: "",
        };
        sync.load(db)?;
        sync.forget_gone(db)?;
        // Parts of a seed a crash or a close left: the shape is seeded
        // again whole, its parts never landed.
        if !Self::rows(db, "get _sync_seed select id limit 1")?
            .rows
            .is_empty()
        {
            db.execute_with(&fennec_ql::parse_one("del _sync_seed where id > 0")?, &[])?;
        }
        sync.flushing = !sync.queue.is_empty();
        sync.kick(db);
        Ok(sync)
    }

    /// The account `_sync_account` keeps, `None` where it keeps none: a
    /// replica no token was handed to, or one an older sync made.
    fn account_kept(db: &mut Database) -> Result<Option<String>> {
        if db.collection(fennec_core::declared::SYNC_ACCOUNT).is_err() {
            return Ok(None);
        }
        let rs = Self::rows(db, "get _sync_account where id = 1 select account")?;
        Ok(rs.rows.first().map(|r| text_of(&r.values[0])))
    }

    fn rows(db: &mut Database, text: &str) -> Result<ResultSet> {
        match db.execute_with(&fennec_ql::parse_one(text)?, &[])? {
            Response::Rows(rs) => Ok(rs),
            _ => Ok(ResultSet::default()),
        }
    }

    /// What the file kept: each shape's cursor, the queue and the
    /// temporary rows.
    fn load(&mut self, db: &mut Database) -> Result<()> {
        let rs = Self::rows(
            db,
            "get _sync_shapes select collection, shape, cursor, seeded",
        )?;
        let mut top = 0;
        for r in &rs.rows {
            top = top.max(r.id as i64);
            let c = text_of(&r.values[0]);
            if let Some(s) = self.shapes.iter_mut().find(|s| s.spec.collection == c) {
                s.row = r.id as i64;
                if text_of(&r.values[1]) == s.fingerprint {
                    s.cursor = int_of(&r.values[2]) as u64;
                    s.seeded = matches!(r.values[3], Value::Bool(true));
                }
            }
        }
        // Written as the collection is made, before the shape has a row.
        let rs = Self::rows(db, "get _sync_schema select collection, made, sure")?;
        for r in &rs.rows {
            top = top.max(r.id as i64);
            let c = text_of(&r.values[0]);
            if let Some(s) = self.shapes.iter_mut().find(|s| s.spec.collection == c) {
                s.row = r.id as i64;
                s.made = text_of(&r.values[1]);
                s.unsure |= !matches!(r.values[2], Value::Bool(true));
            }
        }
        for s in &mut self.shapes {
            if s.row == 0 {
                top += 1;
                s.row = top;
            }
        }
        // The history of each cursor kept: its shape's row, the same shape.
        let rs = Self::rows(db, "get _sync_history select history")?;
        for r in &rs.rows {
            if let Some(s) = self.shapes.iter_mut().find(|s| s.row == r.id as i64) {
                let h = text_of(&r.values[0]);
                s.history = (s.seeded && !h.is_empty()).then_some(h);
            }
        }
        let rs = Self::rows(db, "get _sync_queue select path, body, key, undo, label")?;
        let mut ops: Vec<Op> = rs
            .rows
            .iter()
            .map(|r| Op {
                n: r.id as i64,
                path: text_of(&r.values[0]),
                body: text_of(&r.values[1]),
                key: text_of(&r.values[2]),
                undo: text_of(&r.values[3]),
                counts: counts_of(&text_of(&r.values[3])),
                label: text_of(&r.values[4]),
                touched: None,
            })
            .collect();
        ops.sort_unstable_by_key(|o| o.n);
        self.next_n = ops.last().map_or(1, |o| o.n + 1);
        self.queue = ops;
        let rs = Self::rows(db, "get _sync_temps select collection, key, op, until")?;
        self.temps = rs
            .rows
            .iter()
            .map(|r| Temp {
                collection: text_of(&r.values[0]),
                key: text_of(&r.values[1]),
                temp: r.id as i64,
                op: int_of(&r.values[2]),
                until: int_of(&r.values[3]) as u64,
            })
            .collect();
        self.next_temp = self
            .temps
            .iter()
            .map(|t| t.temp + 1)
            .max()
            .unwrap_or(TEMP_BASE)
            .max(TEMP_BASE);
        Ok(())
    }

    /// A temporary row the waiting writes would put back, which no record
    /// names and the replica does not hold, is gone: 1.0.0-rc.1 took it away as
    /// the server's copy came and told no write waiting over it. Marked as
    /// [`Self::drop_temps`] marks one, or a write refused, or a row short,
    /// brought it back for good. An id from 2^53 on is a server's own. The
    /// browser's rule too (`#forgetGone`).
    fn forget_gone(&mut self, db: &mut Database) -> Result<()> {
        let named: HashSet<DocId> = self.temps.iter().map(|t| t.temp as DocId).collect();
        let temporary = TEMP_BASE as DocId..TEMP_END as DocId;
        let mut gone: Vec<Row> = Vec::new();
        for at in 0..self.queue.len() {
            let mine = self.touched(at).iter();
            gone.extend(mine.filter(|r| temporary.contains(&r.1) && !named.contains(&r.1)));
        }
        gone.sort_unstable();
        gone.dedup();
        gone.retain(|&(i, id)| {
            let held = holding(db, &self.names[i], "id", Value::Int(id as i64));
            !matches!(held, Ok(Some(_)))
        });
        for of in gone.chunk_by(|a, b| a.0 == b.0) {
            let c = self.names[of[0].0].clone();
            let ids: Vec<DocId> = of.iter().map(|r| r.1).collect();
            self.heard(db, &c, Sent::Ids(&ids))?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ actions

    /// The actions to perform, as a JSON array; the outbox is emptied.
    pub fn actions(&mut self) -> String {
        let state = self.state_name();
        if state != self.last_state {
            self.last_state = state;
            self.once("{\"do\":\"status\"}");
        }
        let mut out = String::from("[");
        out.push_str(&self.outbox.join(","));
        out.push(']');
        self.outbox.clear();
        out
    }

    fn once(&mut self, action: &str) {
        if !self.outbox.iter().any(|a| a == action) {
            self.outbox.push(action.to_string());
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn headers(&self, extra: &[(&str, &str)]) -> String {
        let mut out = String::from("{");
        let mut first = true;
        let mut add = |k: &str, v: &str| {
            if !first {
                out.push(',');
            }
            first = false;
            json::escape_into(&mut out, k);
            out.push(':');
            json::escape_into(&mut out, v);
        };
        if let Some(t) = &self.token {
            add("authorization", &format!("Bearer {t}"));
        }
        for (k, v) in extra {
            add(k, v);
        }
        out.push('}');
        out
    }

    fn request(
        &mut self,
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: Option<&str>,
    ) -> u64 {
        let id = self.id();
        let mut a = format!("{{\"do\":\"request\",\"id\":{id},\"method\":\"{method}\",\"url\":");
        json::escape_into(&mut a, &format!("{}{path}", self.url));
        a.push_str(",\"headers\":");
        a.push_str(&self.headers(extra));
        a.push_str(",\"body\":");
        match body {
            Some(b) => json::escape_into(&mut a, b),
            None => a.push_str("null"),
        }
        a.push('}');
        self.outbox.push(a);
        id
    }

    /// Waits out the backoff for `attempt`, or the server's `retry_ms`
    /// where that is longer -- the server's word is a floor, never cut to
    /// the backoff's 15 s -- with the jitter on top either way: the clients
    /// a quota refused in one moment are told one `Retry-After`, and would
    /// all come back in the next.
    fn wait(&mut self, what: Timer, attempt: u32, retry_ms: u64) {
        let base = (BACKOFF_MS << attempt.min(10))
            .min(BACKOFF_MAX_MS)
            .max(retry_ms);
        let ms = base + self.rng.next() % (base * 3 / 10 + 1);
        let id = self.id();
        self.timers.push((id, what, retry_ms > 0));
        self.outbox
            .push(format!("{{\"do\":\"wait\",\"id\":{id},\"ms\":{ms}}}"));
    }

    fn fault(&mut self, message: impl Into<String>, status: u16, connection: bool) {
        self.fault_naming(message, status, connection, None);
    }

    fn fault_naming(
        &mut self,
        message: impl Into<String>,
        status: u16,
        connection: bool,
        quota: Option<String>,
    ) {
        self.fault = Some(Fault {
            message: message.into(),
            status,
            connection,
            quota,
        });
        self.once("{\"do\":\"status\"}");
    }

    /// The token a request sent now carries: the number of the one handed
    /// over last ([`Sync::token_gen`]), `None` for none.
    fn carried(&self) -> Option<u64> {
        self.token.as_ref().map(|_| self.token_gen)
    }

    /// The server answered a request, or a stream's head, that carried
    /// `carried` with `status`. A 2xx to the token the sync holds is the
    /// server taking it, and the next ask is a first one again; nothing
    /// else is -- a 408, a 429 or a 5xx may come before a token is read
    /// (the connection ceiling's 503, a router's while a tenant moves).
    fn answered(&mut self, status: u16, carried: Option<u64>) {
        if (200..300).contains(&status) && carried == self.carried() {
            self.token_asks = 0;
            self.taken = carried;
            self.untaken = None;
        }
    }

    /// A 401 to a request, or a stream, that carried `carried`. Sent before
    /// a token handed over since -- or none -- it is sent again with that
    /// one at once, the binding asked nothing: the refusal is of a token no
    /// longer held, and counted, it would make the next ask wait for a
    /// refusal that crossed the handover. Otherwise a token is wanted
    /// ([`Sync::want_token`]). Returns whether it was.
    fn token_refused(&mut self, said: Said, carried: Option<u64>) -> bool {
        if carried != self.carried() {
            return false;
        }
        self.want_token(said.code, carried);
        true
    }

    /// Nothing is sent until a token is handed over, and the binding is
    /// asked for one ([`Sync::ask`]) -- at once the first time in a row,
    /// after a wait where the token handed over at the last ask was refused
    /// too: one minted again at once is refused for what minting does not
    /// change, and a provider that hands one over at every ask would loop
    /// at the network's speed. An expiry of a token that was good is no
    /// such refusal, and starts the count again: of the token the server
    /// took last, which ran out in use, and of the first handed over since,
    /// which may have run out before it was sent -- a replica offline. Any
    /// other token refused for its expiry was minted expired, as every
    /// one is where the server's clock runs ahead of the issuer's by a
    /// token's lifetime or an issuer sets `exp` wrong, and asked for again
    /// at once each would cost an issuer's call a round trip, from every
    /// device: it counts, as does the token already refused for its expiry,
    /// handed back as it was. Asked already, a second 401 -- a stream's at
    /// the `exp` beside a write's -- asks nothing more.
    fn want_token(&mut self, code: Option<String>, carried: Option<u64>) {
        if self.paused {
            return;
        }
        self.paused = true;
        let expired = code.as_deref() == Some(TOKEN_EXPIRED) && carried.is_some();
        if expired
            && carried != self.expired_gen
            && (carried == self.taken || carried == self.untaken)
        {
            self.token_asks = 1;
        } else {
            self.token_asks += 1;
        }
        if expired {
            self.expired_gen = carried;
        }
        let attempt = self.token_asks;
        self.want = Some(Want {
            code,
            had_token: carried.is_some(),
            attempt,
            stage: Stage::Delayed,
        });
        if attempt == 1 {
            return self.ask();
        }
        self.once("{\"do\":\"status\"}");
        let ms = (TOKEN_BACKOFF_MS << (attempt - 2).min(6)).min(TOKEN_BACKOFF_MAX_MS);
        // A floor, as a server's word is: kept when the network comes back.
        self.wait(Timer::Token, 0, ms);
    }

    /// A token of another account was handed over ([`account::FOREIGN`]):
    /// where one is wanted the ask failed, as a provider's that handed over
    /// none, and `{"online":true}` asks again; otherwise the status's error
    /// says so, the sync going on under the token it holds.
    fn foreign(&mut self) {
        match self.want.as_mut().filter(|_| self.paused) {
            Some(w) => {
                w.stage = Stage::Failed(account::FOREIGN.into());
                self.timers.retain(|t| t.1 != Timer::Token);
            }
            None => self.fault(account::FOREIGN, 0, false),
        }
    }

    /// Asks the binding for the token wanted:
    /// `{"do":"token","code":..,"had_token":B,"attempt":N}`, the status's
    /// `token` saying the same three, asked. A sync stopped asks nothing,
    /// as the page's closed does: a provider called after the app closed
    /// the database would mint a token no one sends.
    fn ask(&mut self) {
        if self.stopped {
            return;
        }
        let Some(w) = self.want.as_mut() else {
            return;
        };
        w.stage = Stage::Asked;
        let mut a = String::from("{\"do\":\"token\",\"code\":");
        text_or_null(&mut a, w.code.as_deref());
        a.push_str(&format!(
            ",\"had_token\":{},\"attempt\":{}}}",
            w.had_token, w.attempt
        ));
        self.once("{\"do\":\"status\"}");
        self.outbox.push(a);
    }

    // ------------------------------------------------------------ status

    fn state_name(&self) -> &'static str {
        if self.offline || self.stopped {
            return "offline";
        }
        let up = self.shapes.iter().all(|s| s.connected && s.seeded);
        if up && !self.flushing {
            return "online";
        }
        let failing = self.paused
            || self.schema_waiting
            || (self.shapes.iter()).any(|s| (s.waiting || s.held) && !s.connected);
        match failing {
            true => "offline",
            false => "catching_up",
        }
    }

    /// `{"state":"online"|"offline"|"catching_up","pending":N,"error":..,"token":..,"shapes":[..]}`,
    /// the error null or `{"message","status","quota","code"}`, `quota`
    /// null unless a tenant's quota was named and `code` unless a 401 the
    /// sync waits on for a token named one ([`TOKEN_EXPIRED`]); the token
    /// null unless one is wanted, or `{"stage","code","had_token","attempt"}`:
    /// `delayed` while the wait before the binding is asked runs, `asked`
    /// once it is and has not answered, `failed` once it said none came,
    /// beside the token action's three -- the ones the next ask says, while
    /// it is delayed.
    ///
    /// While a token is wanted the error is the token's too, both said here
    /// from where its ask stands and never kept as a fault: kept as one, a
    /// fault set after it -- a stream's end, as streams end offline, where
    /// providers fail -- was written over it, the error naming the stream
    /// with the code and the ask's members gone, and an app handing its
    /// tokens over by the status missed the ask while nothing was sent.
    ///
    /// Otherwise it is the last failure of a connection or a refusal, and
    /// where there is none, what the listing says ([`Sync::on_schemas`]): why
    /// it was not read, the first collection it could not make, and what the
    /// others were made without.
    pub fn status(&self) -> String {
        let mut out = format!(
            "{{\"state\":\"{}\",\"pending\":{},\"error\":",
            self.state_name(),
            self.queue.len()
        );
        let want = self.want.as_ref().filter(|_| self.paused);
        let error = match (want, self.fault.as_ref().or(self.listing.as_ref())) {
            (Some(w), _) => Some((w.message(), 401, None, w.code.as_deref())),
            (None, Some(f)) => Some((f.message.clone(), f.status, f.quota.as_deref(), None)),
            (None, None) => self.listed().map(|why| (why, 0, None, None)),
        };
        match error {
            None => out.push_str("null"),
            Some((why, status, quota, code)) => {
                out.push_str("{\"message\":");
                json::escape_into(&mut out, &why);
                out.push_str(&format!(",\"status\":{status},\"quota\":"));
                text_or_null(&mut out, quota);
                out.push_str(",\"code\":");
                text_or_null(&mut out, code);
                out.push('}');
            }
        }
        out.push_str(",\"token\":");
        match want {
            None => out.push_str("null"),
            Some(w) => {
                let stage = match w.stage {
                    Stage::Delayed => "delayed",
                    Stage::Asked => "asked",
                    Stage::Failed(_) => "failed",
                };
                out.push_str(&format!("{{\"stage\":\"{stage}\",\"code\":"));
                text_or_null(&mut out, w.code.as_deref());
                out.push_str(&format!(
                    ",\"had_token\":{},\"attempt\":{}}}",
                    w.had_token, w.attempt
                ));
            }
        }
        out.push_str(",\"shapes\":[");
        for (i, s) in self.shapes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"collection\":");
            json::escape_into(&mut out, &s.spec.collection);
            out.push_str(&format!(
                ",\"cursor\":{},\"seeded\":{},\"connected\":{}}}",
                s.cursor, s.seeded, s.connected
            ));
        }
        out.push_str("]}");
        out
    }

    /// What the last listing left standing: the first collection it could not
    /// make, or what the others were made without.
    fn listed(&self) -> Option<String> {
        let unmade = self.shapes.iter().find_map(|s| s.unmade.clone());
        unmade.or_else(|| {
            let lacks: Vec<&str> = (self.shapes.iter())
                .filter_map(|s| s.lacks.as_deref())
                .collect();
            (!lacks.is_empty()).then(|| lacks.join(". "))
        })
    }

    /// Whether `collection` is one of the shapes'.
    pub fn synced(&self, collection: &str) -> bool {
        self.shapes.iter().any(|s| s.spec.collection == collection)
    }

    // ------------------------------------------------------------ driving

    /// Asks for whatever is due: the schemas, the queue's next write, the
    /// streams. A collection to be made holds the rest back while it is asked
    /// for, never while its shape or the schemas wait to ask again: one the
    /// server lists no more, or whose rows its listing does not cover, stopped
    /// every other shape's stream and every write with its own. Nor does the
    /// wait of one keep another from asking (`Shape::held`): a change of the
    /// schema of any reached the device up to 15 s late beside one collection
    /// the server never had.
    fn kick(&mut self, db: &Database) {
        if self.stopped || self.offline {
            return;
        }
        let due = |s: &Shape| {
            !s.held && ((s.rebuild && !s.waiting) || db.collection(&s.spec.collection).is_err())
        };
        if !self.schema_waiting && self.shapes.iter().any(due) {
            return self.list(db);
        }
        self.look(db);
        self.pump();
        if self.paused || (self.flushing && !self.queue.is_empty()) {
            return;
        }
        for i in 0..self.shapes.len() {
            self.connect(db, i);
        }
    }

    /// Asks for the server's collections, for every shape that wants them as
    /// they are from here on: one whose collection is to be made, and one
    /// unsure of its own.
    fn list(&mut self, db: &Database) {
        if self.schema_req.is_some() || self.paused {
            return;
        }
        for s in &mut self.shapes {
            let wants = s.rebuild || s.unsure || db.collection(&s.spec.collection).is_err();
            s.asked = wants && !s.held;
        }
        let carried = self.carried();
        self.schema_req = Some((self.request("GET", "/collections", &[], None), carried));
    }

    /// Asks for the listing once more where a shape is unsure of its schema.
    /// A change of it that landed after the listing its collection was made of
    /// and before its stream opened is told by nothing, and a migration makes
    /// several in a row: of twelve devices beside one, five went without its
    /// index until the next change. Nor is one told that a replica was away
    /// for, where its stream is seeded again: past the server's change ring,
    /// after its restart, under a scoped token.
    ///
    /// Once for all of them, when no seed is on its way that would leave
    /// another unsure. Nothing waits for the answer but the stream of a shape
    /// whose rows the replica refused, which asks as its backoff ends: a
    /// field's type changed in that window, and its seed was refused at every
    /// one, for good.
    fn look(&mut self, db: &Database) {
        let coming = |s: &Shape| s.stream.is_some() && (s.fresh || !s.seeded);
        let refused = |s: &Shape| s.refused && !s.waiting && !s.held;
        let of = &self.shapes;
        if !self.schema_waiting
            && of.iter().any(|s| s.unsure && !s.held)
            && (of.iter().any(refused) || !of.iter().any(coming))
        {
            self.list(db);
        }
    }

    fn connect(&mut self, db: &Database, i: usize) {
        let s = &self.shapes[i];
        if s.stream.is_some() || s.waiting || self.paused || self.offline || self.stopped {
            return;
        }
        if s.rebuild || db.collection(&s.spec.collection).is_err() {
            return;
        }
        // Its rows were refused: the listing asked for first, answered or not.
        if s.refused && self.schema_req.is_some() {
            return;
        }
        let mut url = format!("{}/", self.url);
        shape::encode(&s.spec.collection, &mut url);
        url.push_str("/changes");
        let mut q = Vec::new();
        for (k, v) in &s.spec.params {
            let mut p = String::new();
            shape::encode(k, &mut p);
            p.push('=');
            shape::encode(v, &mut p);
            q.push(p);
        }
        if let Some(sel) = &s.spec.select {
            let mut p = String::from("select=");
            shape::encode(&sel.join(","), &mut p);
            q.push(p);
        }
        // Seeded once, it goes on from where it stopped: the server seeds
        // it again itself when the cursor is past its ring, or on no
        // history it holds -- the one named here, as the seed named it.
        let resumed = s.seeded && !s.fresh;
        if resumed {
            q.push(format!("since={}", s.cursor));
        }
        let history = s.history.clone().filter(|_| resumed);
        if !q.is_empty() {
            url.push('?');
            url.push_str(&q.join("&"));
        }
        let id = self.id();
        let mut a = format!("{{\"do\":\"stream\",\"id\":{id},\"url\":");
        json::escape_into(&mut a, &url);
        a.push_str(",\"headers\":");
        let accept = ("accept", "text/event-stream");
        a.push_str(&match &history {
            Some(h) => self.headers(&[accept, ("fennec-history", h)]),
            None => self.headers(&[accept]),
        });
        a.push('}');
        self.outbox.push(a);
        let carried = self.carried();
        let s = &mut self.shapes[i];
        s.stream = Some(id);
        s.carried = carried;
        s.frames = Default::default();
    }

    /// Sends the queue's next write, one at a time and in order: a write
    /// that lands after one written after it would leave the server holding
    /// the earlier.
    fn pump(&mut self) {
        if self.sending.is_some()
            || self.send_waiting
            || self.paused
            || self.offline
            || self.stopped
        {
            return;
        }
        let Some(op) = self.queue.first() else {
            return;
        };
        let (n, path, body, key) = (op.n, op.path.clone(), op.body.clone(), op.key.clone());
        let ty = match path.as_str() {
            "/batch" => "application/x-ndjson",
            _ => "application/json",
        };
        let id = self.request(
            "POST",
            &path,
            &[("content-type", ty), ("idempotency-key", &key)],
            Some(&body),
        );
        self.sending = Some((id, n, self.carried()));
    }

    fn drop_stream(&mut self, i: usize, cancel: bool) {
        if let Some(id) = self.shapes[i].stream.take() {
            if cancel {
                self.outbox
                    .push(format!("{{\"do\":\"cancel\",\"id\":{id}}}"));
            }
        }
        let s = &mut self.shapes[i];
        (s.connected, s.first) = (false, false);
        // The seed it was sending is sent again whole: its parts go.
        s.loose |= s.staged.take().is_some();
    }

    /// The parts of seeds whose streams dropped, deleted: a stream opened
    /// again is seeded again from its start, so nothing of one is left
    /// behind. At every event, where a drop's parts can be written away.
    fn sweep(&mut self, db: &mut Database) {
        for i in 0..self.shapes.len() {
            if !self.shapes[i].loose {
                continue;
            }
            let c = Value::Text(self.shapes[i].spec.collection.clone());
            if self.exec(db, DEL_PARTS, &[c]).is_ok() {
                self.shapes[i].loose = false;
            }
        }
    }

    /// Opens shape `i`'s stream again after the backoff, or after the
    /// server's `retry_ms` where it said one: a subscription over a
    /// tenant's `streams` quota is refused until another closes, and asked
    /// again sooner it only counts against the quota of requests.
    fn retry_stream(&mut self, i: usize, retry_ms: u64) {
        if self.stopped || self.offline || self.paused {
            return;
        }
        let attempt = self.shapes[i].attempt;
        self.shapes[i].attempt += 1;
        self.shapes[i].waiting = true;
        self.wait(Timer::Stream(i), attempt, retry_ms);
    }

    // ------------------------------------------------------------- events

    /// A request's answer: its status (0 for none -- the network failed,
    /// `body` saying why), the `Fennec-Seq` it carried (0 for none), and its
    /// body.
    /// A body past [`ANSWER_MOST`], which a binding reading to the figure
    /// never feeds, is no answer.
    pub fn response(&mut self, db: &mut Database, id: u64, status: u16, seq: u64, body: &str) {
        let (status, seq, body) = match body.len() > ANSWER_MOST {
            true => (0, 0, ANSWER_PAST),
            false => (status, seq, body),
        };
        self.sweep(db);
        if let Some((_, carried)) = self.schema_req.filter(|(r, _)| *r == id) {
            self.schema_req = None;
            self.answered(status, carried);
            self.on_schemas(db, status, body, carried);
        } else if let Some((_, n, carried)) = self.sending.filter(|(r, ..)| *r == id) {
            self.sending = None;
            self.answered(status, carried);
            self.on_answer(db, n, status, seq, body, carried);
        }
        self.kick(db);
        // Made of a listing whose answer opened no stream -- offline, waiting
        // for a token -- its first seed may come hours after it.
        for s in &mut self.shapes {
            s.first &= s.stream.is_some();
        }
    }

    /// The listing's answer. What it could not say or make is the status's
    /// error until a listing does, and shows over what failed before it.
    fn on_schemas(&mut self, db: &mut Database, status: u16, body: &str, carried: Option<u64>) {
        let (why, status, said) = match status {
            200..=299 => match json::parse_json(body) {
                Ok(Value::List(all)) => return self.make_all(db, &all),
                Ok(_) => (
                    "the server's collections are not a list".to_string(),
                    0,
                    Said::default(),
                ),
                Err(e) => (e.to_string(), 0, Said::default()),
            },
            // Refused for a token since replaced, `kick` asks again with it.
            401 => {
                self.token_refused(said(body), carried);
                return;
            }
            _ => {
                let why = message(status, body);
                let why = format!("could not read the server's collections: {why}");
                (why, status, said(body))
            }
        };
        self.fault = None;
        self.listing = Some(Fault {
            message: why,
            status,
            connection: true,
            quota: said.quota,
        });
        self.once("{\"do\":\"status\"}");
        self.schema_waiting = true;
        let a = self.schema_attempt;
        self.schema_attempt += 1;
        self.wait(Timer::Schema, a, said.retry_ms);
    }

    /// Every shape that wanted `all`, the server's schemas, as it was asked
    /// for held to it ([`Self::make`]), each in a block of its own: one refused
    /// leaves the others made, and is asked for again after its backoff. The
    /// shapes that stand still share one wait and one request at its end, the
    /// one that failed last beginning it.
    fn make_all(&mut self, db: &mut Database, all: &[Value]) {
        self.schema_attempt = 0;
        let mut told = self.listing.take().is_some();
        let (mut failed, mut newer) = (None, false);
        for i in 0..self.shapes.len() {
            if !std::mem::take(&mut self.shapes[i].asked) {
                continue;
            }
            let (says, why) = match self.make(db, all, i) {
                Ok(says) => (says, None),
                Err(e) => (false, Some(e.to_string())),
            };
            let s = &mut self.shapes[i];
            newer |= says && s.lacks.is_some();
            told |= says || why != s.unmade;
            s.unmade = why;
            s.held = s.unmade.is_some();
            if s.held {
                failed = Some(s.tries.min(failed.unwrap_or(s.tries)));
            }
            s.tries = if s.held { s.tries + 1 } else { 0 };
        }
        if failed.is_some() || newer {
            self.fault = None;
        }
        if failed.is_some() || told {
            self.once("{\"do\":\"status\"}");
        }
        if let Some(tries) = failed {
            self.timers.retain(|t| t.1 != Timer::Make);
            self.wait(Timer::Make, tries, 0);
        }
    }

    /// Shape `i`'s collection made as `all`, the server's, lists it, or made
    /// again over the one held ([`remake`]): refused, the replica keeps what
    /// it holds. A listing that makes what it was made of leaves it as it is.
    /// What of the listing this library does not read ([`shape::read`]) is
    /// told as the collection is made, and taken back once a listing leaves
    /// nothing out (`Shape::lacks`): answers whether either came.
    ///
    /// Where no change said the schema changed, the listing alone does, and
    /// the shape is sent whole again. Two nodes of a rolling upgrade behind one
    /// address may list one schema in two ways by turns, a seed each time: so
    /// each second time in a row that a comparison differs is asked again
    /// after the backoff, the stream open meanwhile, and one that agrees ends
    /// the row.
    fn make(&mut self, db: &mut Database, all: &[Value], i: usize) -> Result<bool> {
        let c = self.shapes[i].spec.collection.clone();
        let schema = all
            .iter()
            .find(|x| matches!(shape::member(x, "name"), Some(Value::Text(n)) if *n == c))
            .ok_or_else(|| Error::NotFound(format!("the server has no `{c}` collection")))?;
        let shape::Read {
            create,
            text,
            unread,
        } = shape::read(schema)?;
        let lacks = (!unread.is_empty()).then(|| {
            format!(
                "`{c}` is kept without what this client does not read of its server's schema: \
                 {}; a release of the app with a later client reads it",
                unread.join(", ")
            )
        });
        let held = db.collection(&c).is_ok();
        let s = &mut self.shapes[i];
        if held && text == s.made {
            (s.rebuild, s.unsure, s.refused, s.differed) = (false, false, false, 0);
            // A look tells nothing anew: an app opened again was told.
            let was = std::mem::take(&mut s.lacks);
            s.lacks = was.as_ref().and(lacks);
            let told = was != s.lacks;
            return self.save_schema(db, i, &text, true).map(|()| told);
        }
        let compared = held && !s.rebuild;
        if compared && s.differed % 2 == 1 {
            s.tries = s.differed / 2;
            s.differed += 1;
            return Err(Error::Query(format!(
                "`{c}` is asked for again after a wait: the server lists its schema \
                 otherwise from one answer to the next"
            )));
        }
        db.begin()?;
        let made = match held {
            // Its rows are whole again once the next seed lands: opened again
            // before that, the replica asks for all of them, since the cursor
            // it holds may be past the change that left a field with none.
            true => remake(db, &c, &create).and_then(|()| self.save_shape(db, i, 0)),
            false => db.execute_with(&create, &[]).map(|_| ()),
        };
        let made = made.and_then(|()| self.save_schema(db, i, &text, true));
        if let Err(e) = made.and_then(|()| db.commit()) {
            if db.in_block() {
                db.rollback();
            }
            return Err(e);
        }
        if compared {
            self.drop_stream(i, true);
            self.shapes[i].differed += 1;
        }
        let s = &mut self.shapes[i];
        (s.rebuild, s.unsure, s.refused) = (false, false, false);
        s.fresh |= held;
        (s.made, s.first) = (text, !held);
        let was = std::mem::replace(&mut s.lacks, lacks);
        Ok(was.is_some() || s.lacks.is_some())
    }

    fn on_answer(
        &mut self,
        db: &mut Database,
        n: i64,
        status: u16,
        seq: u64,
        body: &str,
        carried: Option<u64>,
    ) {
        // Read only where the write did not land: of a landed write's answer
        // the counts alone are ([`unwritten`]).
        let said = match status {
            200..=299 => Said::default(),
            _ => said(body),
        };
        match status {
            200..=299 => {
                self.send_attempt = 0;
                if self.fault.as_ref().is_some_and(|f| f.connection) {
                    self.fault = None;
                }
                self.landed(db, n, seq, body);
            }
            // Kept either way; refused for a token since replaced, it goes
            // again with that one as `kick` pumps.
            401 => {
                self.token_refused(said, carried);
            }
            // A tenant past its quota of bytes or rows: waiting makes no
            // room, deleting does, and a write that only deletes always
            // lands. Held, this write would hold every write behind it --
            // the delete that would make its room among them -- for good, so
            // it is a refusal, put back and told with the quota. A 507
            // naming none (past `--max-memory`, or a proxy's) passes as
            // memory is let go of, and is waited out below.
            507 if said.quota.is_some() => {
                self.refused(db, n, status, &message(status, body), said)
            }
            // No answer, or one that says to come back: the write stays, and
            // goes again under its key, which the server answers as the
            // first time if the first reached it -- after the `retry_after`
            // a quota's 429 names, or a move's or a failover's 503, where
            // that is longer than the backoff.
            0 | 408 | 429 | 500..=599 => {
                self.fault_naming(message(status, body), status, true, said.quota);
                self.flushing = false;
                self.send_waiting = true;
                let a = self.send_attempt;
                self.send_attempt += 1;
                self.wait(Timer::Send, a, said.retry_ms);
            }
            _ => self.refused(db, n, status, &message(status, body), said),
        }
    }

    /// The server took write `n`, answering `body`: it leaves the queue, and
    /// the rows it made under temporary ids wait for the server's copies.
    /// What it did here and the server did not make ([`Self::unwritten`]) is
    /// taken back as a refused write's is, but where the server sent a row
    /// since, in the block the write leaves the file in; no one is told, the
    /// server having refused nothing. The other rows it changed wait for the
    /// stream's word ([`Untold`]).
    fn landed(&mut self, db: &mut Database, n: i64, seq: u64, body: &str) {
        let until = if seq == 0 { u64::MAX } else { seq };
        let over = match self.queue.iter().position(|o| o.n == n) {
            Some(at) => {
                self.touched(at);
                let op = self.queue.remove(at);
                self.unwritten(op, until, body)
            }
            None => Vec::new(),
        };
        let gone: HashSet<DocId> = over.iter().flat_map(gone_by).collect();
        self.temps.retain(|t| !gone.contains(&(t.temp as DocId)));
        let mut rebased = Vec::new();
        let r = (|| -> Result<()> {
            db.begin()?;
            self.put_back(db, &over);
            for id in over.iter().flat_map(gone_by) {
                self.exec(db, DEL_TEMP, &[Value::Int(id as i64)])?;
            }
            self.exec(db, DEL_OP, &[Value::Int(n)])?;
            for i in 0..self.temps.len() {
                if self.temps[i].op == n {
                    self.temps[i].op = 0;
                    self.temps[i].until = until;
                    let t = &self.temps[i];
                    let p = [
                        Value::Int(t.temp),
                        Value::Text(t.collection.clone()),
                        Value::Text(t.key.clone()),
                        Value::Int(0),
                        Value::Int(until.min(i64::MAX as u64) as i64),
                    ];
                    self.exec(db, PUT_TEMP, &p)?;
                }
            }
            // A stream already past it: the server's copy came, or the shape
            // does not hold the row.
            let past = self.shapes.iter().filter(|s| s.cursor >= until);
            let past: Vec<(String, u64)> = past
                .map(|s| (s.spec.collection.clone(), s.cursor))
                .collect();
            for (c, cursor) in past {
                db.unbound(|db| self.drop_passed(db, &c, cursor))?;
            }
            // Over the undos as the rows dropped left them: each keeps both.
            rebased = self.rebase(db, &over)?;
            db.commit()
        })();
        match r {
            Ok(()) => self.undos(rebased),
            Err(e) => {
                db.rollback();
                self.fault(e.to_string(), 0, false);
            }
        }
        if self.queue.is_empty() {
            self.flushing = false;
        }
        self.once("{\"do\":\"changed\"}");
        self.once("{\"do\":\"status\"}");
    }

    /// The steps that put back what `op`, a write the server took, did here
    /// and its answer `body` says the server did not make: a statement that
    /// wrote fewer rows there than here -- a policy filters a row away without
    /// a word, another client changed or deleted one -- and an insert's
    /// document `if absent` the server passed over. The count says not which
    /// row, so every row of the statement goes back. None where the server
    /// counts as many or more: a shape holds a part of the rows.
    ///
    /// A statement that wrote none leaves each as it found it. One that wrote
    /// some leaves it as the stream last sent it, through every step of the
    /// write over it and an earlier write's not told of yet: what the server
    /// did make of the row comes with the stream only where it shows something
    /// else than that. Put back to what an earlier statement had made of it, a
    /// note ticked and unticked in one batch stood ticked for good. One an
    /// insert the server took made stays as it is, its copy on the way. With
    /// either goes what an undone write left this one to put back of the row
    /// ([`Self::rebase`]).
    ///
    /// An answer may say no count: past 64 KB a server keeps a note in its
    /// first answer's place (`{"idempotent":"the first answer was N bytes, more
    /// than is kept"}`). It takes nothing back but every document `if absent`,
    /// the stream bringing what was written: read as every line written, a row
    /// the server had passed over stood here for good.
    ///
    /// The rows the write changed and none of these put back wait for the
    /// stream until it is at `until` ([`Untold`]).
    fn unwritten(&mut self, mut op: Op, until: u64, body: &str) -> Vec<Value> {
        let each = match op.counts.is_empty() {
            true => Vec::new(),
            false => counted(body),
        };
        let took = |&[here, first, last]: &[i64; 3]| {
            let wrote = |at: i64| each.get(at as usize).copied().flatten();
            let there = (first..=last).try_fold(0i64, |n, at| Some(n.saturating_add(wrote(at)?)));
            match (here, there) {
                (0, None) | (_, Some(0)) => Took::Nothing,
                (_, Some(n)) if n < here => Took::Part,
                _ => Took::All,
            }
        };
        if op.counts.iter().all(|c| took(c) == Took::All) {
            let rows = op.touched.take().unwrap_or_default();
            self.owe(op, until, rows);
            return Vec::new();
        }
        let mut said = op.counts.iter().map(took);
        let own = steps_of(&op.undo);
        // The rows of the statements that wrote some, and of those that wrote
        // none.
        let (mut some, mut none) = (HashSet::new(), HashSet::new());
        let mut took = Vec::new();
        for s in &own {
            let has = |k: &str| shape::member(s, k).is_some();
            let t = match (has("count"), has("whole")) {
                (true, _) => said.next().unwrap_or(Took::All),
                (_, true) => Took::All,
                _ => Took::Undone,
            };
            let i = self.place(collection_of(s).unwrap_or_default());
            let rows = ids_of(s).into_iter().map(|id| (i, id));
            match t {
                Took::Part => some.extend(rows),
                Took::Nothing => none.extend(rows),
                _ => {}
            }
            took.push(t);
        }
        // In front, and so run last: what the stream last sent of a row an
        // earlier write of ours the server took changed.
        let mut steps = self.before(some.iter().copied().collect());
        took.splice(0..0, steps.iter().map(|_| Took::All));
        steps.extend(own);
        let first = self.first_in(&steps);
        // One a statement the server took made, which the stream never sent,
        // stays as it is till it does.
        for (row, at, held) in &first {
            if !held && took[*at] == Took::All {
                some.remove(row);
            }
        }
        let run = |at: usize, row: &Row| match took[at] {
            _ if some.contains(row) => true,
            Took::Undone => none.contains(row),
            t => t == Took::Nothing,
        };
        for row in &some {
            self.untold.remove(row);
        }
        let owed = first.iter().filter(|(row, at, _)| !run(*at, row));
        self.owe(op, until, owed.map(|f| f.0).collect());
        let mut over = Vec::new();
        for (at, s) in steps.into_iter().enumerate() {
            let i = self.place(collection_of(&s).unwrap_or_default());
            over.push(step_for(s, |id| run(at, &(i, id))));
        }
        over
    }

    /// The `rows` of `op`, a landed write, its stream tells of by `until`. One
    /// an earlier such write holds stays with that one: a row written each
    /// second, which its stream has nothing to say of, is held once.
    fn owe(&mut self, op: Op, until: u64, rows: Vec<Row>) {
        let (n, undo) = (op.n, Arc::new(op.undo));
        for row in rows {
            let new = || Untold {
                n,
                undo: undo.clone(),
                until,
                at: u64::MAX,
            };
            let held = self.untold.entry(row).or_insert_with(new);
            held.until = until;
            if until < held.at {
                held.at = until;
                self.pass_at(row, until);
            }
        }
    }

    /// Puts an untold row among its collection's where the stream passes `at`:
    /// behind them all, but one whose answer named no change and those of a
    /// server since back at an older change.
    fn pass_at(&mut self, (i, id): Row, at: u64) {
        if self.passing.len() <= i {
            self.passing.resize_with(i + 1, VecDeque::new);
        }
        let rows = &mut self.passing[i];
        let place = rows.partition_point(|row| row.0 <= at);
        rows.insert(place, (at, id));
    }

    /// The steps that put each of `rows` still untold back as its stream last
    /// sent it.
    fn before(&mut self, rows: Vec<Row>) -> Vec<Value> {
        let held = |row| self.untold.get(&row).map(|u| (u.n, row));
        let mut held: Vec<(i64, Row)> = rows.into_iter().filter_map(held).collect();
        held.sort_unstable();
        let mut out = Vec::new();
        for mine in held.chunk_by(|a, b| a.0 == b.0) {
            let (n, row) = mine[0];
            for s in steps_of(&self.untold[&row].undo) {
                let i = self.place(collection_of(&s).unwrap_or_default());
                let mut s = step_for(s, |id| mine.binary_search(&(n, (i, id))).is_ok());
                // None a step the writes waiting hold too ([`Self::rebase`]).
                if let Value::Object(m) = &mut s {
                    m.retain(|(k, _)| k != "left");
                }
                out.push(s);
            }
        }
        out
    }

    /// Collection `c`'s place among the names of a [`Row`].
    fn place(&mut self, c: &str) -> usize {
        let at = self.names.iter().position(|n| n == c);
        at.unwrap_or_else(|| {
            self.names.push(c.to_string());
            self.names.len() - 1
        })
    }

    /// The rows `steps` would delete or write back, but those a step's `kept`
    /// names, ascending: each with the first step over it, the one run last,
    /// and whether that holds the row, rather than delete one it made.
    fn first_in(&mut self, steps: &[Value]) -> Vec<(Row, usize, bool)> {
        let mut rows = Vec::new();
        for (at, step) in steps.iter().enumerate() {
            let Some(c) = collection_of(step) else {
                continue;
            };
            let i = self.place(c);
            let kept: HashSet<DocId> = id_list(step, "kept").into_iter().collect();
            let made = id_list(step, "del").len();
            for (n, id) in ids_of(step).into_iter().enumerate() {
                if !kept.contains(&id) {
                    rows.push(((i, id), at, n >= made));
                }
            }
        }
        rows.sort_unstable();
        rows.dedup_by_key(|f| f.0);
        rows
    }

    /// The rows write `at` of the queue touched ([`Op::touched`]). An undo that
    /// cannot be read touches none, so a change is never held up by it.
    fn touched(&mut self, at: usize) -> &mut Vec<Row> {
        if self.queue[at].touched.is_none() {
            let steps = steps_of(&self.queue[at].undo);
            let rows = self.first_in(&steps).into_iter().map(|f| f.0).collect();
            self.queue[at].touched = Some(rows);
        }
        self.queue[at].touched.get_or_insert_default()
    }

    /// The server refused write `n`: what it did to the replica is put
    /// back, the last statement's first, and the binding is told -- with
    /// the tenant's quota where one refused it, so an app says "storage
    /// full" rather than "refused", and the reason a `require <n> else
    /// '<reason>'` gave, so it says "no seats left".
    fn refused(&mut self, db: &mut Database, n: i64, status: u16, why: &str, said: Said) {
        let Said { quota, reason, .. } = said;
        let Some(at) = self.queue.iter().position(|o| o.n == n) else {
            return;
        };
        let op = self.queue.remove(at);
        let mut rebased = Vec::new();
        let r = (|| -> Result<()> {
            db.begin()?;
            let steps = steps_of(&op.undo);
            self.put_back(db, &steps);
            rebased = self.rebase(db, &steps)?;
            self.exec(db, DEL_OP, &[Value::Int(n)])?;
            for t in self
                .temps
                .iter()
                .filter(|t| t.op == n)
                .map(|t| t.temp)
                .collect::<Vec<_>>()
            {
                self.exec(db, DEL_TEMP, &[Value::Int(t)])?;
            }
            db.commit()
        })();
        match r {
            Ok(()) => self.undos(rebased),
            Err(e) => {
                db.rollback();
                self.fault(
                    format!("a refused write could not be put back: {e}"),
                    0,
                    false,
                );
            }
        }
        self.temps.retain(|t| t.op != n);
        if self.queue.is_empty() {
            self.flushing = false;
        }
        let mut a = format!("{{\"do\":\"refused\",\"status\":{status},\"message\":");
        json::escape_into(&mut a, why);
        a.push_str(",\"query\":");
        json::escape_into(&mut a, &op.label);
        if let Some(q) = &quota {
            a.push_str(",\"quota\":");
            json::escape_into(&mut a, q);
        }
        if let Some(r) = &reason {
            a.push_str(",\"reason\":");
            json::escape_into(&mut a, r);
        }
        a.push('}');
        self.fault_naming(why.to_string(), status, false, quota);
        self.outbox.push(a);
        self.once("{\"do\":\"changed\"}");
    }

    /// What [`Self::rebase`] made of the waiting writes' undos, once its
    /// block landed.
    fn undos(&mut self, rebased: Vec<(usize, String)>) {
        for (at, undo) in rebased {
            self.queue[at].undo = undo;
        }
    }

    /// The steps of an undo, the last statement's first. Their collection may
    /// have been made again since the write, a field of another type or gone
    /// ([`remake`]): the rows that no longer fit are left as they are, their
    /// shape's seed on its way, and the write goes all the same. Refused with
    /// them, the block kept the write in the file: each start sent it again,
    /// its undo refused again.
    fn put_back(&self, db: &mut Database, steps: &[Value]) {
        for step in steps.iter().rev() {
            db.unbound(|db| self.undo_step(db, step)).ok();
        }
    }

    /// One statement's undo: its ids deleted, its rows written back -- but
    /// for the ids the server sent since (`kept`, [`Sync::heard`]), whose
    /// rows stay as the server sent them.
    fn undo_step(&self, db: &mut Database, step: &Value) -> Result<()> {
        let Some(c) = collection_of(step) else {
            return Ok(());
        };
        let kept: HashSet<DocId> = id_list(step, "kept").into_iter().collect();
        let ids = gone_by(step);
        if !ids.is_empty() {
            db.execute_with(&del_ids(c, &ids), &[])?;
        }
        if let Some(Value::Text(rows)) = shape::member(step, "put") {
            let fields = json_fields(db, c);
            let names: Vec<&str> = fields.iter().map(|s| s.as_str()).collect();
            let mut docs = json::parse_documents_json(rows, &names)?;
            docs.retain(|d| {
                !d.iter()
                    .any(|(k, v)| k == "id" && kept.contains(&(int_of(v) as DocId)))
            });
            if !docs.is_empty() {
                db.execute_with(&put_docs(c, docs), &[])?;
            }
        }
        Ok(())
    }

    /// The server sent ids of `c`, each as it is now or gone: a change's
    /// own, or, for a seed, every id but the temporary rows it keeps -- a
    /// row an unanswered write deleted is not held, so a seed lacking it
    /// names it too. What a write it has not answered would put back of
    /// them stood before that: refused, the write leaves them as the
    /// server sent them (its steps' `kept`), else an insert refused for an
    /// id the server holds deleted the server's row the stream had brought.
    /// The browser's rule too (`#heard`). A write's ids are read once
    /// (`Op::touched`), so a change reaching none of them rewrites nothing;
    /// one that does is kept in `_sync_queue` in the change's own block.
    fn heard(&mut self, db: &mut Database, c: &str, sent: Sent) -> Result<()> {
        let i = self.place(c);
        let untold = &mut self.untold;
        match sent {
            Sent::Ids(ids) => ids.iter().for_each(|&id| drop(untold.remove(&(i, id)))),
            Sent::AllBut(keep) => untold.retain(|row, _| row.0 != i || keep.contains(&row.1)),
        }
        for at in 0..self.queue.len() {
            let hit: Vec<DocId> = told(self.touched(at), i, sent).collect();
            if hit.is_empty() {
                continue;
            }
            let op = &mut self.queue[at];
            op.undo = keep_in(&op.undo, c, &hit)?;
            self.keep_op(db, &self.queue[at], &self.queue[at].undo)?;
        }
        Ok(())
    }

    /// The rows of a write undone -- a refused one, or what the server did not
    /// make of another -- are put back as the server holds them, but every
    /// write waiting over one of them read it as the undone one left it,
    /// which the server never held: refused in turn, it would write that
    /// back. So the undo of each gets a step of its own, run last (steps run
    /// the last first), putting back each such row as it is now -- or deleting
    /// it where it is gone. Told the next write alone, which then landed, the
    /// one after it brought a refused insert's row back for good.
    ///
    /// A row put back as an earlier undone write left it (`left`) went so to
    /// every write waiting then, and the ones since read it so: told again at
    /// each refusal, a queue of 1 000 edits of one row, each refused, wrote
    /// itself again 1 000 times.
    ///
    /// The new undos, by place in the queue, kept in `_sync_queue` in the
    /// block of `undone`, the steps that were run; the queue takes them once
    /// it commits. The browser's rule too (`#rebase`).
    fn rebase(&mut self, db: &mut Database, undone: &[Value]) -> Result<Vec<(usize, String)>> {
        let new = |at: usize| shape::member(&undone[at], "left").is_none();
        let first = self.first_in(undone).into_iter();
        let rows: Vec<Row> = first.filter(|f| new(f.1)).map(|f| f.0).collect();
        let mut out = Vec::new();
        let waiting = if rows.is_empty() { 0 } else { self.queue.len() };
        for at in 0..waiting {
            let mine = self.touched(at);
            let mut both = rows.clone();
            both.retain(|row| mine.binary_search(row).is_ok());
            let mut steps = Vec::new();
            for both in both.chunk_by(|a, b| a.0 == b.0) {
                let c = &self.names[both[0].0];
                let both: Vec<DocId> = both.iter().map(|row| row.1).collect();
                let rows = match db.execute_with(
                    &Statement::Select(Select {
                        collection: c.clone(),
                        filter: del_ids(c, &both).filter_of(),
                        ..Default::default()
                    }),
                    &[],
                )? {
                    Response::Rows(rs) => rs,
                    _ => ResultSet::default(),
                };
                let gone: Vec<Value> = both
                    .iter()
                    .filter(|id| !rows.rows.iter().any(|r| r.id == **id))
                    .map(|&id| Value::Int(id as i64))
                    .collect();
                steps.push(json::to_string(&Value::Object(vec![
                    ("c".into(), Value::Text(c.clone())),
                    ("del".into(), Value::List(gone)),
                    ("put".into(), Value::Text(rows_json(&rows))),
                    ("left".into(), Value::Bool(true)),
                ])));
            }
            if steps.is_empty() {
                continue;
            }
            let rest = self.queue[at].undo.strip_prefix('[').unwrap_or("]");
            let undo = match rest.trim_start().starts_with(']') {
                true => format!("[{}]", steps.join(",")),
                false => format!("[{},{rest}", steps.join(",")),
            };
            self.keep_op(db, &self.queue[at], &undo)?;
            out.push((at, undo));
        }
        Ok(out)
    }

    /// Write `op` as `_sync_queue` keeps it, `undo` what puts it back.
    fn keep_op(&self, db: &mut Database, op: &Op, undo: &str) -> Result<()> {
        let params = [
            Value::Int(op.n),
            Value::Text(op.path.clone()),
            Value::Text(op.body.clone()),
            Value::Text(op.key.clone()),
            Value::Text(undo.to_string()),
            Value::Text(op.label.clone()),
        ];
        self.exec(db, PUT_OP, &params).map(|_| ())
    }

    fn exec(&self, db: &mut Database, which: usize, params: &[Value]) -> Result<Response> {
        db.execute_with(&self.state[which], params)
    }

    /// The rows of `collection` our writes the server answered at or before
    /// `cursor` left here, its stream there now. A temporary one goes: the
    /// server's copy is here by now, or the shape does not hold it. One the
    /// stream never named since shows what it last sent of it, and is put
    /// back to that ([`Untold`]): a `set` of all a shape holds reached as many
    /// rows there, one of them outside the shape, and its count said nothing
    /// of the row left out. It counts as sent then, to a write waiting too.
    fn drop_passed(&mut self, db: &mut Database, collection: &str, cursor: u64) -> Result<()> {
        let gone: Vec<i64> = self
            .temps
            .iter()
            .filter(|t| t.collection == collection && t.op == 0 && t.until <= cursor)
            .map(|t| t.temp)
            .collect();
        self.drop_temps(db, collection, &gone)?;
        let i = self.place(collection);
        let mut ids: Vec<DocId> = Vec::new();
        // To the first it has not passed: each looked at, whether at a change
        // or as a write lands, a day's writes offline cost their number squared.
        while let Some(rows) = self.passing.get_mut(i) {
            let Some((at, id)) = rows.pop_front_if(|row| row.0 <= cursor) else {
                break;
            };
            match self.untold.get_mut(&(i, id)) {
                Some(u) if u.at != at => {}
                // Written again since: passed with that write.
                Some(u) if u.until > cursor => {
                    u.at = u.until;
                    let at = u.at;
                    self.pass_at((i, id), at);
                }
                Some(_) => ids.push(id),
                None => {}
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let steps = self.before(ids.iter().map(|&id| (i, id)).collect());
        self.put_back(db, &steps);
        ids.sort_unstable();
        self.heard(db, collection, Sent::Ids(&ids))
    }

    /// The temporary rows `gone` of `c` for good. No change ever names such
    /// an id, so what a write not answered yet would put back of them is
    /// marked here, as [`Sync::heard`] marks what the server sends: an update
    /// of a row just inserted, refused once the server's copy stood in its
    /// place, left the row twice, in the file with it.
    fn drop_temps(&mut self, db: &mut Database, c: &str, gone: &[i64]) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        let mut ids: Vec<DocId> = gone.iter().map(|&t| t as DocId).collect();
        ids.sort_unstable();
        self.heard(db, c, Sent::Ids(&ids))?;
        db.execute_with(&del_ids(c, &ids), &[])?;
        for t in gone {
            self.exec(db, DEL_TEMP, &[Value::Int(*t)])?;
        }
        self.temps.retain(|t| !gone.contains(&t.temp));
        Ok(())
    }

    fn shape_of(&self, stream: u64) -> Option<usize> {
        self.shapes.iter().position(|s| s.stream == Some(stream))
    }

    /// A stream's response began: `status`, and `body` when it is not 200.
    /// A body past [`ANSWER_MOST`], which a binding reading to the figure
    /// feeds as a [`Sync::closed`], is that.
    pub fn opened(&mut self, db: &mut Database, id: u64, status: u16, body: &str) {
        if body.len() > ANSWER_MOST {
            return self.closed(db, id, ANSWER_PAST);
        }
        self.sweep(db);
        let Some(i) = self.shape_of(id) else {
            return;
        };
        let carried = self.shapes[i].carried;
        self.answered(status, carried);
        match status {
            200 => {
                self.shapes[i].connected = true;
                // The count starts again once the stream stays open, not
                // at its head: [`PROVED_MS`].
                if self.shapes[i].attempt > 0 {
                    let t = self.id();
                    self.timers.push((t, Timer::Proved(i, id), false));
                    self.outbox
                        .push(format!("{{\"do\":\"wait\",\"id\":{t},\"ms\":{PROVED_MS}}}"));
                }
                if self.fault.as_ref().is_some_and(|f| f.connection) {
                    self.fault = None;
                }
            }
            // Refused for a token since replaced, `kick` opens it again
            // with that one.
            401 => {
                self.drop_stream(i, false);
                self.token_refused(said(body), carried);
            }
            // A 429 of the tenant's `streams` quota among them: the shape is
            // not live, so the status reads `offline` as it does for the
            // network, its error naming the quota -- why it is not live is
            // the error's to say, as it is for a 401.
            _ => {
                self.drop_stream(i, false);
                let c = self.shapes[i].spec.collection.clone();
                let said = said(body);
                self.fault_naming(
                    format!(
                        "could not open the subscription to `{c}`: {}",
                        message(status, body)
                    ),
                    status,
                    true,
                    said.quota,
                );
                self.retry_stream(i, said.retry_ms);
            }
        }
        self.once("{\"do\":\"status\"}");
        self.kick(db);
    }

    /// A piece of a stream's body.
    pub fn bytes(&mut self, db: &mut Database, id: u64, bytes: &[u8]) {
        self.sweep(db);
        let Some(i) = self.shape_of(id) else {
            return;
        };
        let events = self.shapes[i].frames.push(bytes);
        let mut seeded = false;
        for ev in events {
            // The schema changed: what the stream sent after is read again
            // from a fresh seed.
            if self.shapes[i].stream != Some(id) {
                break;
            }
            // The server ends a stream at its token's `exp` with a 401 and
            // `token_expired`: the token is refused as a request's would
            // be, so a fresh one is wanted before the stream opens again --
            // retried with the same token, it was refused at every attempt.
            // A stream opened with a token since replaced opens again with
            // that one, the binding asked nothing.
            if ev.name == "error" && stream_status(&ev.data) == Some(401) {
                let carried = self.shapes[i].carried;
                self.drop_stream(i, true);
                if !self.token_refused(said(&ev.data), carried) {
                    self.kick(db);
                }
                return;
            }
            seeded |= ev.name == "seed";
            let r = match ev.name.as_str() {
                // A stream's rows are the server's, what its bindings
                // wrote among them: applied, they wake nothing here
                // (`Database::unbound`).
                "seed" => db.unbound(|db| self.seed(db, i, &ev.data)),
                "change" if self.shapes[i].seeded => db.unbound(|db| self.change(db, i, &ev.data)),
                "error" => Err(Error::Query(
                    members(&ev.data)
                        .ok()
                        .and_then(|m| {
                            field(&m, "error")
                                .map(|e| text_of(&json::parse(e).unwrap_or(Value::Null)))
                        })
                        .unwrap_or_else(|| "subscription error".into()),
                )),
                _ => Ok(()),
            };
            if let Err(e) = r {
                let c = self.shapes[i].spec.collection.clone();
                // The replica's refusal, for anything but its storage: rows of
                // another schema than the listing's, if a change of it came
                // between the two.
                if ev.name != "error" && !matches!(e, Error::Io(_)) {
                    let s = &mut self.shapes[i];
                    (s.unsure, s.refused) = (true, true);
                }
                self.fault(format!("the subscription to `{c}` stopped: {e}"), 0, true);
                self.drop_stream(i, true);
                // The server's word on when to come back, where its error
                // names one -- past a bucket home's lease, as the 503 its
                // open would meet does -- never sooner.
                let retry_ms = match ev.name.as_str() {
                    "error" => said(&ev.data).retry_ms,
                    _ => 0,
                };
                self.retry_stream(i, retry_ms);
                return;
            }
        }
        // An event past the figure: what came before it was read, the
        // stream ends at it and opens again after the backoff.
        if self.shapes[i].stream == Some(id) && self.shapes[i].frames.past() {
            let c = self.shapes[i].spec.collection.clone();
            self.fault(
                format!("the subscription to `{c}` ended: {EVENT_PAST}"),
                0,
                true,
            );
            self.drop_stream(i, true);
            self.retry_stream(i, 0);
            return;
        }
        // The schema to be read again, or, a seed landed, to be looked at
        // ([`Self::look`]): this shape's, or that of one which waited for it.
        if self.shapes[i].rebuild || seeded {
            self.kick(db);
        }
    }

    /// A stream ended: `why` is empty for the server closing it.
    pub fn closed(&mut self, db: &mut Database, id: u64, why: &str) {
        let Some(i) = self.shape_of(id) else {
            return;
        };
        self.drop_stream(i, false);
        self.sweep(db);
        let c = self.shapes[i].spec.collection.clone();
        let why = if why.is_empty() {
            "the server closed it"
        } else {
            why
        };
        self.fault(format!("the subscription to `{c}` ended: {why}"), 0, true);
        self.retry_stream(i, 0);
        self.kick(db);
    }

    /// A timer [`Sync::actions`] asked for ran out.
    pub fn timer(&mut self, db: &mut Database, id: u64) {
        self.sweep(db);
        let Some(at) = self.timers.iter().position(|t| t.0 == id) else {
            return;
        };
        let (_, what, _) = self.timers.remove(at);
        match what {
            Timer::Stream(i) => self.shapes[i].waiting = false,
            Timer::Proved(i, stream) => {
                if self.shapes[i].stream == Some(stream) && self.shapes[i].connected {
                    self.shapes[i].attempt = 0;
                }
            }
            Timer::Send => self.send_waiting = false,
            Timer::Schema => self.schema_waiting = false,
            Timer::Make => self.shapes.iter_mut().for_each(|s| s.held = false),
            Timer::Token => self.ask(),
        }
        self.kick(db);
    }

    /// A token handed over, `None` for none: the answer of the ask out,
    /// or the app's own.
    fn handed(&mut self, db: &mut Database, t: Option<String>) -> Result<()> {
        let named = t.as_deref().and_then(account::of);
        match (&self.account, named) {
            // Another account's: taken no more than one never given,
            // nothing sent under it and the streams left as they run,
            // the status saying why -- where a token is wanted, as the
            // provider's failure, which `{"online":true}` asks again.
            (Some(a), Some(n)) if *a != n => {
                self.foreign();
                return Ok(());
            }
            // The first token of a replica started with none: whose it
            // is from here on, kept before anything goes under it.
            (None, Some(n)) => {
                self.exec(db, PUT_ACCOUNT, &[Value::Text(n.clone())])?;
                self.account = Some(n);
            }
            _ => {}
        }
        // Another token than the one held: a 401 to what was sent with
        // that one is no longer a refusal of the token held. The same
        // one handed over again keeps its number, and is asked about
        // again where it is refused again.
        let again = t == self.token;
        if !again {
            self.token = t;
            self.token_gen += 1;
            if self.untaken.is_none() {
                self.untaken = self.carried();
            }
        }
        // The token just refused, handed over again while the wait
        // before the next ask runs -- an app handing back its cached
        // one at the status's code -- is the token the wait is for: it
        // stands, or every wait is skipped.
        let waiting = again
            && self
                .want
                .as_ref()
                .is_some_and(|w| w.stage == Stage::Delayed);
        // Any other ends the wait, at whatever stage: the ask's answer,
        // or the app's own while its provider has not returned -- one
        // waiting on a sign-in, or never returning, which no timer here
        // ends.
        if self.paused && !waiting {
            self.paused = false;
            self.fault = None;
            // Another token handed over before the wait for a second
            // ask ran out: it is what the ask would have brought.
            self.want = None;
            self.timers.retain(|t| t.1 != Timer::Token);
        }
        Ok(())
    }

    /// `{"online":bool}`, `{"token":".."}`, `{"token_failed":".."}` or
    /// `{"stop":true}`, read whole before any of it acts: `{"onlin":false}`
    /// and `{"online":"false"}` changed nothing, and said nothing of it.
    pub fn signal(&mut self, db: &mut Database, json_text: &str) -> Result<()> {
        let v = json::parse_json(json_text)?;
        let takes = ["online", "token", "token_failed", "stop"];
        shape::only(&v, "a signal", &takes)?;
        let mut said = false;
        for name in takes {
            let is = match (name, shape::member(&v, name)) {
                (_, None) => continue,
                ("online" | "stop", Some(Value::Bool(_))) => "",
                ("online" | "stop", _) => "true or false",
                (_, Some(Value::Text(_))) => "",
                _ => "a text",
            };
            if !is.is_empty() {
                return Err(Error::Query(format!("a signal's `{name}` is {is}")));
            }
            said = true;
        }
        if !said {
            return Err(Error::Query(format!(
                "a signal says one of {}",
                shape::both(&takes)
            )));
        }
        if let Some(Value::Text(t)) = shape::member(&v, "token") {
            self.handed(db, Some(t.clone()).filter(|t| !t.is_empty()))?;
        }
        // The binding asked and none came: its provider threw, or handed
        // over none. The status says so, and the ask is no longer out, so
        // `{"online":true}` asks again. One answering an ask the sync no
        // longer waits on -- another token came, or a wait began since --
        // says nothing of the token wanted now.
        if let Some(Value::Text(why)) = shape::member(&v, "token_failed") {
            if let Some(w) = self
                .want
                .as_mut()
                .filter(|w| self.paused && w.stage == Stage::Asked)
            {
                w.stage = Stage::Failed(why.clone());
            }
        }
        match shape::member(&v, "online") {
            Some(Value::Bool(false)) => {
                self.offline = true;
                for i in 0..self.shapes.len() {
                    self.drop_stream(i, true);
                }
            }
            Some(Value::Bool(true)) => {
                // Come back at once, the backoff forgotten: the platform
                // said the network is here. A server's `retry_after` is
                // kept -- the network says nothing of a tenant's quota, and
                // asked again before it the server only refuses again.
                self.offline = false;
                self.timers.retain(|t| t.2);
                let held = |w: Timer, ts: &[(u64, Timer, bool)]| ts.iter().any(|t| t.1 == w);
                self.send_waiting = held(Timer::Send, &self.timers);
                self.schema_waiting = held(Timer::Schema, &self.timers);
                self.send_attempt = 0;
                self.schema_attempt = 0;
                for (i, s) in self.shapes.iter_mut().enumerate() {
                    s.waiting = held(Timer::Stream(i), &self.timers);
                    s.attempt = 0;
                    (s.held, s.tries) = (false, 0);
                }
                // A write the server said to hold back lets the streams
                // open, as its 429 did.
                self.flushing = !self.queue.is_empty() && !self.send_waiting;
                // A token asked for and not handed over is asked for
                // again: a provider that threw -- its issuer out of reach
                // with the network -- hands over nothing, and the sync
                // would wait for good. Not while the ask is out, which
                // would call a provider still at work a second time -- one
                // that never returns stays the call out, and a token the
                // app hands over itself is what gets the sync going -- nor
                // while the wait before a second ask runs: that is the
                // server's refusal, which the network says nothing of.
                if self.paused
                    && self
                        .want
                        .as_ref()
                        .is_some_and(|w| matches!(w.stage, Stage::Failed(_)))
                {
                    self.ask();
                }
            }
            _ => {}
        }
        if let Some(Value::Bool(true)) = shape::member(&v, "stop") {
            self.stopped = true;
            for i in 0..self.shapes.len() {
                self.drop_stream(i, true);
            }
            self.timers.clear();
        }
        self.sweep(db);
        self.once("{\"do\":\"status\"}");
        self.kick(db);
        Ok(())
    }

    // ----------------------------------------------------------- applying

    /// A part of the seed: the whole shape, or a part of it where it came
    /// in parts (`fennec_http::sse::SEED_PART`). A part without `part`
    /// begins the seed, the parts of one before it let go; each with
    /// `more` is kept in `_sync_seed` in a block of its own, as it came --
    /// the replica's file holds it, not the memory -- and the last lands
    /// them all ([`Self::land`]). So every read before the last answers the
    /// replica as it was, and a stream dropped before it leaves that as it
    /// was: its parts are deleted ([`Self::sweep`]) and the stream, opened
    /// again, seeds again from its start.
    fn seed(&mut self, db: &mut Database, i: usize, data: &str) -> Result<()> {
        let m = members(data)?;
        let seq: u64 = field(&m, "seq").and_then(|s| s.parse().ok()).unwrap_or(0);
        let part: u64 = field(&m, "part").and_then(|s| s.parse().ok()).unwrap_or(0);
        let more = field(&m, "more") == Some("true");
        let rows = field(&m, "rows").unwrap_or("[]");
        // Named by the last part, after its rows, where it is not the
        // root's: a text of digits, a dash and hex digits, no escape in it.
        let history = field(&m, "history")
            .and_then(|v| v.strip_prefix('"')?.strip_suffix('"'))
            .filter(|h| !h.contains('\\'));
        let c = self.shapes[i].spec.collection.clone();
        if part == 0 {
            let shape = &mut self.shapes[i];
            if shape.staged.take().is_some() || shape.loose {
                self.exec(db, DEL_PARTS, &[Value::Text(c.clone())])?;
                self.shapes[i].loose = false;
            }
        } else if self.shapes[i].staged != Some((seq, part)) {
            // A part of no seed under way, or not the next: the stream is
            // opened again, and seeds again from its start.
            return Err(Error::Query(format!(
                "part {part} of a seed at {seq} came out of order"
            )));
        }
        if !more {
            return self.land(db, i, (seq, history), rows);
        }
        let id = (self.shapes[i].row << 32) + part as i64;
        let params = [
            Value::Int(id),
            Value::Text(c),
            Value::Int(part as i64),
            Value::Text(rows.to_string()),
        ];
        self.exec(db, PUT_PART, &params)?;
        self.shapes[i].staged = Some((seq, part + 1));
        Ok(())
    }

    /// The seed landed: its parts in `_sync_seed`, then `last`, written
    /// over the shape's collection, and what the replica holds of it and
    /// the seed does not deleted -- written over rather than cleared first,
    /// so a row that stayed keeps its vector's node -- except the rows of
    /// writes the server has not answered yet, whose copies come later. One
    /// block, the cursor in it and the parts deleted with it; a part at a
    /// time in memory, so a seed of any size holds one part's documents
    /// (and the block, which spills past 16 MB). A part naming a field the
    /// replica has not got puts the block back, and the collection is made
    /// again before the shape is seeded again whole ([`Self::refresh`]).
    fn land(
        &mut self,
        db: &mut Database,
        i: usize,
        (seq, history): (u64, Option<&str>),
        last: &str,
    ) -> Result<()> {
        let c = self.shapes[i].spec.collection.clone();
        let fields = json_fields(db, &c);
        let names: Vec<&str> = fields.iter().map(|s| s.as_str()).collect();
        let parts = self.shapes[i].staged.take().map_or(0, |(_, n)| n);
        db.begin()?;
        let r = (|| -> Result<Option<String>> {
            let held = match db.execute_with(
                &Statement::Select(Select {
                    collection: c.clone(),
                    project: Some(vec!["id".into()]),
                    ..Default::default()
                }),
                &[],
            )? {
                Response::Rows(rs) => rs.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let mut came: HashSet<DocId> = HashSet::new();
            for p in 0..=parts {
                let kept;
                let rows = match p < parts {
                    true => {
                        let id = Value::Int((self.shapes[i].row << 32) + p as i64);
                        kept = match self.exec(db, GET_PART, &[id])? {
                            Response::Rows(rs) => rs.rows.first().map(|r| text_of(&r.values[0])),
                            _ => None,
                        };
                        kept.as_deref().ok_or_else(|| {
                            Error::Query(format!("part {p} of a seed at {seq} is not held"))
                        })?
                    }
                    false => last,
                };
                let docs = json::parse_documents_json(rows, &names)?;
                if let Some(name) = unlisted(db, &c, &docs) {
                    return Ok(Some(name.to_string()));
                }
                came.extend(docs.iter().filter_map(|d| {
                    d.iter()
                        .find(|(k, _)| k == "id")
                        .map(|(_, v)| int_of(v) as DocId)
                }));
                self.reconcile(db, i, &docs)?;
                if !docs.is_empty() {
                    db.execute_with(&put_docs(&c, docs), &[])?;
                }
            }
            // Kept: an unanswered write's rows, and an answered one's the
            // seed is from before, on the history it was answered on: a
            // server back at an older change has lost it, and numbers its
            // next ones from there.
            let s = &self.shapes[i];
            let forked = s.seeded && s.history.as_deref() != history;
            let stays = |t: &Temp| t.op != 0 || (t.until > seq && !forked);
            let keep: Vec<DocId> = self
                .temps
                .iter()
                .filter(|t| t.collection == c && stays(t))
                .map(|t| t.temp as DocId)
                .collect();
            let gone: Vec<DocId> = held
                .into_iter()
                .filter(|id| !came.contains(id) && !keep.contains(id))
                .collect();
            self.heard(db, &c, Sent::AllBut(&keep))?;
            if !gone.is_empty() {
                db.execute_with(&del_ids(&c, &gone), &[])?;
            }
            let dropped: Vec<i64> = self
                .temps
                .iter()
                .filter(|t| t.collection == c && !stays(t))
                .map(|t| t.temp)
                .collect();
            for t in &dropped {
                self.exec(db, DEL_TEMP, &[Value::Int(*t)])?;
            }
            self.temps.retain(|t| !dropped.contains(&t.temp));
            if parts > 0 {
                self.exec(db, DEL_PARTS, &[Value::Text(c.clone())])?;
            }
            let s = &mut self.shapes[i];
            s.cursor = seq;
            s.seeded = true;
            s.unsure |= !std::mem::take(&mut s.first);
            // A listing under way may be from before the seed.
            (s.fresh, s.asked) = (false, false);
            s.history = history.map(str::to_string);
            self.save_shape(db, i, seq)?;
            let s = &self.shapes[i];
            let p = [
                Value::Int(s.row),
                Value::Text(s.spec.collection.clone()),
                Value::Text(s.history.clone().unwrap_or_default()),
            ];
            self.exec(db, PUT_HISTORY, &p)?;
            if s.unsure {
                self.save_schema(db, i, &s.made, false)?;
            }
            Ok(None)
        })();
        match r {
            Ok(Some(name)) => {
                db.rollback();
                // The temporary rows as the file holds them again.
                self.load(db).ok();
                self.shapes[i].loose |= parts > 0;
                self.refresh(i, Some(&name));
                Ok(())
            }
            r => {
                if r.is_err() {
                    self.shapes[i].loose |= parts > 0;
                }
                self.finish(db, r.map(|_| ()))
            }
        }
    }

    /// A change: the rows that changed as they are now, and the ids that
    /// left the shape.
    fn change(&mut self, db: &mut Database, i: usize, data: &str) -> Result<()> {
        let m = members(data)?;
        let seq: u64 = field(&m, "seq").and_then(|s| s.parse().ok()).unwrap_or(0);
        let c = self.shapes[i].spec.collection.clone();
        let fields = json_fields(db, &c);
        let names: Vec<&str> = fields.iter().map(|s| s.as_str()).collect();
        let docs = json::parse_documents_json(field(&m, "puts").unwrap_or("[]"), &names)?;
        let name = unlisted(db, &c, &docs);
        if field(&m, "schema") == Some("true") || name.is_some() {
            self.refresh(i, name);
            return Ok(());
        }
        let dels = ids(field(&m, "dels").unwrap_or("[]"))?;
        db.begin()?;
        let r = (|| -> Result<()> {
            self.reconcile(db, i, &docs)?;
            // Most changes come while no write of ours waits for a word.
            if !(self.queue.is_empty() && self.untold.is_empty()) {
                let mut sent: Vec<DocId> = docs
                    .iter()
                    .filter_map(|d| d.iter().find(|(k, _)| k == "id"))
                    .map(|(_, v)| int_of(v) as DocId)
                    .chain(dels.iter().copied())
                    .collect();
                sent.sort_unstable();
                self.heard(db, &c, Sent::Ids(&sent))?;
            }
            if !dels.is_empty() {
                db.execute_with(&del_ids(&c, &dels), &[])?;
            }
            if !docs.is_empty() {
                db.execute_with(&put_docs(&c, docs), &[])?;
            }
            self.drop_passed(db, &c, seq)?;
            self.shapes[i].cursor = seq.max(self.shapes[i].cursor);
            self.save_shape(db, i, self.shapes[i].cursor)
        })();
        self.finish(db, r)
    }

    fn finish(&mut self, db: &mut Database, r: Result<()>) -> Result<()> {
        match r.and_then(|_| db.commit()) {
            Ok(()) => {
                self.once("{\"do\":\"changed\"}");
                self.once("{\"do\":\"status\"}");
                Ok(())
            }
            Err(e) => {
                if db.in_block() {
                    db.rollback();
                }
                // The temporary rows as the file holds them again.
                self.load(db).ok();
                Err(e)
            }
        }
    }

    /// The server's schema is not the replica's: a change said so, or rows
    /// came with a field the replica has not got, `name`. The stream ends,
    /// the collection is made again from `GET /collections`, and the shape is
    /// sent whole -- a rename or a drop is not told apart from the rows.
    ///
    /// At once the first time: the schema was read before the server's
    /// changed. Again before any seed of the shape landed, rows and listing
    /// disagree whatever is asked: they went round at the network's speed,
    /// 207 times in 1.8 s, and nothing said so. That waits the stream's
    /// backoff, the status saying why.
    fn refresh(&mut self, i: usize, name: Option<&str>) {
        self.drop_stream(i, true);
        let s = &mut self.shapes[i];
        s.rebuild = true;
        // A listing under way was asked for before this change, and so was
        // the one it waits after.
        (s.asked, s.unsure, s.refused, s.held) = (false, false, false, false);
        if !std::mem::replace(&mut s.fresh, true) {
            return;
        }
        let c = &s.spec.collection;
        let why = match name {
            Some(n) => format!("its rows name `{n}`, which the server did not list"),
            None => "its schema changed again before its rows came".into(),
        };
        s.unmade = Some(format!("`{c}` is asked for again after a wait: {why}"));
        self.fault = None;
        self.once("{\"do\":\"status\"}");
        self.retry_stream(i, 0);
    }

    /// What shape `i`'s collection was `made` of, and whether the server's
    /// schema was looked at since its last seed: one that landed as the app
    /// ended is looked at by its next start, which goes on from its cursor and
    /// is told nothing of a change before it.
    fn save_schema(&self, db: &mut Database, i: usize, made: &str, sure: bool) -> Result<()> {
        let s = &self.shapes[i];
        let p = [
            Value::Int(s.row),
            Value::Text(s.spec.collection.clone()),
            Value::Text(made.to_string()),
            Value::Bool(sure),
        ];
        self.exec(db, PUT_SCHEMA, &p).map(|_| ())
    }

    /// Shape `i` as its row keeps it, at `cursor`.
    fn save_shape(&self, db: &mut Database, i: usize, cursor: u64) -> Result<()> {
        let s = &self.shapes[i];
        let p = [
            Value::Int(s.row),
            Value::Text(s.spec.collection.clone()),
            Value::Text(s.fingerprint.clone()),
            Value::Int(cursor as i64),
            Value::Bool(s.seeded),
        ];
        self.exec(db, PUT_SHAPE, &p).map(|_| ())
    }

    /// The server's copy of a row an optimistic insert made carries its
    /// key: the temporary row goes. A business key, since the ids are the
    /// server's to hand out.
    fn reconcile(
        &mut self,
        db: &mut Database,
        i: usize,
        docs: &[Vec<(String, Value)>],
    ) -> Result<()> {
        let Some(key) = self.shapes[i].spec.key.clone() else {
            return Ok(());
        };
        let c = self.shapes[i].spec.collection.clone();
        if !self.temps.iter().any(|t| t.collection == c) {
            return Ok(());
        }
        let mut drop = Vec::new();
        for d in docs {
            let Some(k) = d
                .iter()
                .find(|(f, _)| *f == key)
                .and_then(|(_, v)| key_text(v))
            else {
                continue;
            };
            let id = d.iter().find(|(f, _)| f == "id").map(|(_, v)| int_of(v));
            if let Some(t) = (self.temps.iter()).find(|t| t.collection == c && t.key == k) {
                if Some(t.temp) != id {
                    drop.push(t.temp);
                }
            }
        }
        self.drop_temps(db, &c, &drop)
    }

    // ------------------------------------------------------------- writes

    /// Whether the statements are a synced write: `false` for statements
    /// over local collections alone, which run as they would without a
    /// sync, and an error for what a replica cannot take.
    pub fn claims(&self, stmts: &[Statement]) -> Result<bool> {
        let mut synced = 0;
        let mut other = 0;
        let mut guarded = false;
        for s in stmts {
            // Before any other statement is counted: a text holding a call
            // behind a synced write lands neither, and a call names no
            // collection the loop below would stop at.
            if s.is_named() {
                return Err(Error::Query(NAMED.into()));
            }
            if let Statement::Select(sel) = s {
                guarded |= sel.require.is_some() && self.synced(&sel.collection);
            }
            let (c, write) = match s {
                Statement::Put { collection, .. }
                | Statement::Update { collection, .. }
                | Statement::Delete { collection, .. } => (Some(collection.as_str()), true),
                Statement::CreateCollection { schema, .. } => (Some(schema.name.as_str()), false),
                Statement::DropCollection { name, .. } => (Some(name.as_str()), false),
                Statement::CreateIndex { collection, .. }
                | Statement::CreateComposite { collection, .. }
                | Statement::DropComposite { collection, .. }
                | Statement::AlterCollection { collection, .. } => {
                    (Some(collection.as_str()), false)
                }
                Statement::Compact(Some(c)) => (Some(c.as_str()), false),
                _ => (None, false),
            };
            let Some(c) = c else {
                other += 1;
                continue;
            };
            if own(c) {
                return Err(Error::ReadOnly(format!(
                    "`{c}` is the sync's own: it is written as the server answers"
                )));
            }
            match (self.synced(c), write) {
                (true, true) if s.pick().is_some() => return Err(Error::Query(PICKED.into())),
                (true, true) => synced += 1,
                (true, false) => {
                    return Err(Error::ReadOnly(format!(
                        "`{c}` is synced from the server, whose schema it has: \
                         change it there"
                    )))
                }
                (false, _) => other += 1,
            }
        }
        match (synced, other) {
            (0, _) => Ok(false),
            _ if guarded => Err(Error::Query(GUARDED.into())),
            (_, 0) => Ok(true),
            _ => Err(Error::Query(
                "a synced write goes to the server alone: send the statements over \
                 other collections, and the reads, apart"
                    .into(),
            )),
        }
    }

    /// A synced write: applied to the replica at once, each statement
    /// keeping what puts it back, and queued for the server with an
    /// idempotency key -- all in one block, so the file never holds the
    /// change without the write that sends it. The answer is the replica's.
    ///
    /// - An insert into a shape with a `key` gets a key where it has none
    ///   and a temporary id, and is matched with the server's copy by the
    ///   key; without a key it waits for the server, as in JS: with nothing
    ///   to match it by, the server's copy would leave two.
    /// - An insert `if absent` is a line a document, and what the server
    ///   passed over is taken back once it answers ([`Sync::if_absent`]).
    /// - The undo of a `set`, a `del` and an upsert keeps what the answer is
    ///   held to, `"count":[R,F,L]`: the rows it changed here, and the first
    ///   and the last of the lines it went as, two where it names a row by its
    ///   temporary id; R is 0 for a document of an insert `if absent`. One the
    ///   server wrote fewer rows of is taken back too ([`unwritten`]). Any
    ///   other insert is written `whole`, or refused.
    /// - An update or a delete works by the filter, the rows it reaches read
    ///   first: putting them back is the undo. A row of an insert the server
    ///   has not answered is reached there by its key where the write names
    ///   the temporary id it is shown under ([`by_temporary`]).
    pub fn write(&mut self, db: &mut Database, p: &Prepared, sql: &str) -> Result<Response> {
        let spans = fennec_ql::spans(sql)?;
        let apart = || Error::Query("the text's statements could not be told apart".into());
        if spans.len() != p.stmts.len() {
            return Err(apart());
        }
        db.begin()?;
        let n = self.next_n;
        let temp0 = self.next_temp;
        let (mut counts, mut touched) = (Vec::new(), Vec::new());
        let r = (|| -> Result<(Vec<Applied>, Response)> {
            let mut all = Vec::new();
            let mut last = Response::Ok("empty".into());
            for (s, &(a, b)) in p.stmts.iter().zip(&spans) {
                // The lexer's spans start and end on tokens, so on char
                // boundaries: `get` says so without the str slice panic.
                let text = sql.get(a..b).ok_or_else(apart)?;
                let text = text.trim().trim_end_matches(';');
                let first = all.iter().map(|a: &Applied| a.lines.len()).sum();
                let mut applied = self.apply(db, s, (text, first), &p.params)?;
                let (first, end) = (first as i64, (first + applied.lines.len()) as i64);
                let (inserts, absent) = match s {
                    Statement::Put {
                        else_set: None,
                        if_absent,
                        ..
                    } => (true, *if_absent),
                    _ => (false, false),
                };
                match applied.response {
                    _ if absent => counts.extend((first..end).map(|at| [0, at, at])),
                    Response::Affected(n @ 1..) if !inserts => {
                        let count = [n as i64, first, end - 1];
                        applied.undo.pop();
                        count_into(&mut applied.undo, count);
                        applied.undo.push('}');
                        counts.push(count);
                    }
                    _ => {}
                }
                if let Statement::Put { collection, .. }
                | Statement::Update { collection, .. }
                | Statement::Delete { collection, .. } = s
                {
                    let i = self.place(collection);
                    touched.extend(applied.ids.iter().map(|&id| (i, id)));
                }
                last = applied.response.clone();
                all.push(applied);
            }
            Ok((all, last))
        })();
        let (mut applied, last) = match r {
            Ok(x) => x,
            Err(e) => {
                db.rollback();
                self.next_temp = temp0;
                return Err(e);
            }
        };
        let lines: Vec<(String, Vec<Value>)> = applied
            .iter_mut()
            .flat_map(|a| std::mem::take(&mut a.lines))
            .collect();
        if lines.is_empty() {
            // Nothing was written here either.
            db.rollback();
            return Ok(last);
        }
        // A text of several is a batch though one line is left of it: its
        // list is the text's, and may hold what the others alone name.
        let (path, body) = match lines.as_slice() {
            [(t, p)] if spans.len() == 1 => ("/query".to_string(), query_body(t, p)),
            _ => (
                "/batch".to_string(),
                lines
                    .iter()
                    .map(|(t, p)| query_body(t, p))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        };
        let undo = format!(
            "[{}]",
            applied
                .iter()
                .map(|a| a.undo.as_str())
                .filter(|u| !u.is_empty())
                .collect::<Vec<_>>()
                .join(",")
        );
        let label = match sql.len() {
            0..=500 => sql.to_string(),
            _ => sql.chars().take(500).collect(),
        };
        touched.sort_unstable();
        touched.dedup();
        let op = Op {
            n,
            path,
            body,
            key: format!("fennec-{}", self.rng.uuid()),
            undo,
            counts,
            label,
            touched: Some(touched),
        };
        let temps: Vec<Temp> = applied
            .iter()
            .zip(&p.stmts)
            .flat_map(|(a, s)| {
                let c = match s {
                    Statement::Put { collection, .. } => collection.clone(),
                    _ => String::new(),
                };
                a.temps.iter().map(move |(k, t)| Temp {
                    collection: c.clone(),
                    key: k.clone(),
                    temp: *t,
                    op: n,
                    until: 0,
                })
            })
            .collect();
        let saved = (|| -> Result<()> {
            self.keep_op(db, &op, &op.undo)?;
            for t in &temps {
                let params = [
                    Value::Int(t.temp),
                    Value::Text(t.collection.clone()),
                    Value::Text(t.key.clone()),
                    Value::Int(n),
                    Value::Int(0),
                ];
                self.exec(db, PUT_TEMP, &params)?;
            }
            db.commit()
        })();
        if let Err(e) = saved {
            if db.in_block() {
                db.rollback();
            }
            self.next_temp = temp0;
            return Err(e);
        }
        self.next_n += 1;
        self.queue.push(op);
        self.temps.extend(temps);
        self.once("{\"do\":\"status\"}");
        self.kick(db);
        Ok(last)
    }

    /// An upsert, sent as written: the server sets the row holding each
    /// document's `@unique` value, its set worked out over that row again.
    /// Here, where a replica's `@unique` is a plain hash, a document finds
    /// its row by its id or the shape's key -- each names one, or there is
    /// nothing to match the server's copy by -- and the replica runs the
    /// upsert by id: a row it holds set, the rest made under temporary ids,
    /// the rows set read first to put back. As the browser's sync does.
    #[allow(clippy::too_many_arguments)]
    fn upsert(
        &mut self,
        db: &mut Database,
        c: &str,
        key: Option<&str>,
        docs: Vec<Vec<(String, Value)>>,
        set: &[(String, Expr)],
        (inserts, require): (bool, Option<Require>),
        (text, params): (&str, &[Value]),
        mut undo: String,
    ) -> Result<Applied> {
        let line = (text.to_string(), params.to_vec());
        let named = |d: &[(String, Value)]| {
            given(d, "id").is_some() || key.is_some_and(|k| given(d, k).is_some())
        };
        if !docs.iter().all(|d| named(d)) {
            if key.is_some() {
                return Err(Error::Query(UPSERT_KEY.into()));
            }
            undo.push_str(",\"del\":[],\"put\":\"[]\"}");
            return Ok(Applied {
                lines: vec![line],
                undo,
                ids: Vec::new(),
                response: Response::Affected(docs.len()),
                temps: Vec::new(),
            });
        }
        let (mut held, mut fresh, mut temps) = (Vec::new(), Vec::new(), Vec::new());
        // A key twice in the page: the second finds the row the first makes.
        let mut found: Vec<(String, i64)> = Vec::new();
        let mut local = Vec::with_capacity(docs.len());
        for mut d in docs {
            if let Some(v) = given(&d, "id") {
                let id = int_of(&v);
                match holding(db, c, "id", v)? {
                    Some(_) => held.push(id),
                    None if !fresh.contains(&id) => fresh.push(id),
                    None => {}
                }
                local.push(d);
                continue;
            }
            let k = key.unwrap_or_default();
            let kv = given(&d, k).unwrap_or(Value::Null);
            let kt = key_text(&kv).unwrap_or_default();
            let id = match found.iter().find(|(t, _)| *t == kt) {
                Some((_, id)) => *id,
                None => {
                    let id = match holding(db, c, k, kv)? {
                        Some(id) => {
                            held.push(id);
                            id
                        }
                        None => {
                            let t = self.next_temp;
                            self.next_temp += 1;
                            fresh.push(t);
                            temps.push((kt.clone(), t));
                            t
                        }
                    };
                    found.push((kt, id));
                    id
                }
            };
            d.retain(|(f, _)| f != "id");
            d.insert(0, ("id".into(), Value::Int(id)));
            local.push(d);
        }
        held.sort_unstable();
        held.dedup();
        let before = match held.is_empty() {
            true => ResultSet::default(),
            false => match db.execute_with(
                &Statement::Select(Select {
                    collection: c.to_string(),
                    filter: del_ids(c, &held.iter().map(|&x| x as DocId).collect::<Vec<_>>())
                        .filter_of(),
                    ..Default::default()
                }),
                &[],
            )? {
                Response::Rows(rs) => rs,
                _ => ResultSet::default(),
            },
        };
        let mut st = put_docs(c, local);
        if let Statement::Put {
            insert,
            if_absent,
            else_set,
            require: req,
            ..
        } = &mut st
        {
            (*insert, *if_absent) = (inserts, true);
            *else_set = Some(set.to_vec());
            *req = require;
        }
        // The set's values may read the text's parameters.
        let response = db.execute_with(&st, params)?;
        undo.push_str(",\"del\":[");
        undo.push_str(
            &fresh
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
        undo.push_str("],\"put\":");
        json::escape_into(&mut undo, &rows_json(&before));
        undo.push('}');
        Ok(Applied {
            lines: vec![line],
            undo,
            ids: fresh.iter().chain(&held).map(|&id| id as DocId).collect(),
            response,
            temps,
        })
    }

    /// An insert `if absent`: a document whose id, or the shape's key, a row
    /// here holds is passed over here, as the server passes over it. The
    /// server passes over more -- a row outside the shapes, or made since,
    /// holds an id or a `@unique` value nothing here knows of -- so each
    /// document is a line of its own, `first` the place of the first among
    /// the write's, and its undo names it: the row made here for one the
    /// server did not write is taken back once it answers ([`unwritten`]),
    /// where one under an id of its own stayed for good. As the browser's
    /// sync does. `inserts` where the app wrote `insert` and not `put`, one
    /// here but for the word its refusal says.
    fn if_absent(
        &mut self,
        db: &mut Database,
        (c, key): (&str, Option<&str>),
        inserts: bool,
        docs: Vec<Vec<(String, Value)>>,
        require: Option<&Require>,
        first: usize,
    ) -> Result<Applied> {
        // A count over several documents, asked of each: all, or none.
        let each = match require {
            Some(r) if docs.len() > 1 && r.n != 0 => {
                if r.n != docs.len() as u64 {
                    return Err(Error::Query(format!(
                        "a synced insert of {} documents `if absent` requires all of them, or 0 \
                         (got {})",
                        docs.len(),
                        r.n
                    )));
                }
                Some(Require {
                    n: 1,
                    reason: r.reason.clone(),
                })
            }
            r => r.cloned(),
        };
        let line = |d: &Vec<(String, Value)>| {
            let (mut text, params) = render_put(c, inserts, std::slice::from_ref(d));
            text.push_str(" if absent");
            if let Some(r) = &each {
                r.clause_into(&mut text);
            }
            (text, params)
        };
        let lines: Vec<(String, Vec<Value>)> = docs.iter().map(line).collect();
        let step = |at: usize, made: Option<i64>| {
            let mut out = String::from("{\"c\":");
            json::escape_into(&mut out, c);
            let made = made.map(|id| id.to_string()).unwrap_or_default();
            let at = (first + at) as i64;
            count_into(&mut out, [0, at, at]);
            out.push_str(&format!(",\"del\":[{made}],\"put\":\"[]\"}}"));
            out
        };
        // Applied where the server's copy can be matched with it, as every
        // insert is.
        if key.is_none() && docs.iter().any(|d| given(d, "id").is_none()) {
            return Ok(Applied {
                undo: (0..docs.len())
                    .map(|at| step(at, None))
                    .collect::<Vec<_>>()
                    .join(","),
                ids: Vec::new(),
                response: Response::Affected(docs.len()),
                lines,
                temps: Vec::new(),
            });
        }
        let (mut temps, mut steps) = (Vec::new(), Vec::new());
        let mut fresh: HashSet<i64> = HashSet::new();
        // A key twice in the list: the second finds the row the first makes.
        let mut found: HashMap<String, i64> = HashMap::new();
        let mut local = Vec::with_capacity(docs.len());
        for (at, mut d) in docs.into_iter().enumerate() {
            let own = given(&d, "id").map(|v| int_of(&v));
            let mut held = match own {
                Some(id) => holding(db, c, "id", Value::Int(id))?,
                None => None,
            };
            let kv = key.and_then(|k| given(&d, k));
            let kt = kv.as_ref().and_then(key_text);
            if let (None, Some(k), Some(v), Some(t)) = (held, key, kv, &kt) {
                held = match found.get(t) {
                    Some(id) => Some(*id),
                    None => holding(db, c, k, v)?,
                };
            }
            let id = held.or(own).unwrap_or_else(|| {
                let t = self.next_temp;
                self.next_temp += 1;
                temps.push((kt.clone().unwrap_or_default(), t));
                t
            });
            let made = held.is_none() && fresh.insert(id);
            steps.push(step(at, made.then_some(id)));
            found.extend(kt.map(|t| (t, id)));
            d.retain(|(f, _)| f != "id");
            d.insert(0, ("id".into(), Value::Int(id)));
            local.push(d);
        }
        let mut st = put_docs(c, local);
        if let Statement::Put {
            insert,
            if_absent,
            require: req,
            ..
        } = &mut st
        {
            (*insert, *if_absent) = (inserts, true);
            *req = require.cloned();
        }
        Ok(Applied {
            lines,
            undo: steps.join(","),
            ids: fresh.iter().map(|&id| id as DocId).collect(),
            response: db.execute_with(&st, &[])?,
            temps,
        })
    }

    fn values(
        &self,
        db: &Database,
        pairs: &[(String, Expr)],
        params: &[Value],
    ) -> Result<Vec<(String, Value)>> {
        let ctx = EvalCtx {
            params,
            registry: db.registry(),
            clock: None,
        };
        pairs
            .iter()
            .map(|(k, e)| Ok((k.clone(), eval(e, &mut NoRow, &ctx)?)))
            .collect()
    }

    fn apply(
        &mut self,
        db: &mut Database,
        s: &Statement,
        (text, first): (&str, usize),
        params: &[Value],
    ) -> Result<Applied> {
        let i = match s {
            Statement::Put { collection, .. }
            | Statement::Update { collection, .. }
            | Statement::Delete { collection, .. } => self
                .shapes
                .iter()
                .position(|x| &x.spec.collection == collection)
                .ok_or_else(|| Error::Query("not a synced collection".into()))?,
            _ => return Err(Error::Query("not a synced write".into())),
        };
        let key = self.shapes[i].spec.key.clone();
        let c = self.shapes[i].spec.collection.clone();
        let mut undo = String::from("{\"c\":");
        json::escape_into(&mut undo, &c);
        match s {
            Statement::Put {
                docs,
                docs_param,
                insert,
                if_absent,
                else_set,
                require,
                ..
            } => {
                let mut docs: Vec<Vec<(String, Value)>> = docs
                    .iter()
                    .map(|d| self.values(db, d, params))
                    .collect::<Result<_>>()?;
                // `put <c> $n`: the parameter's documents, as written ones.
                if let Some(i) = docs_param {
                    for m in fennec_core::query::documents_in(&c, *i, params)? {
                        docs.push(m.to_vec());
                    }
                }
                // None at all: the server is sent nothing. Written out, an
                // empty list is refused there, as an empty `/batch` is, and
                // the app was told of a write it lost.
                if docs.is_empty() {
                    return Ok(Applied {
                        lines: Vec::new(),
                        undo: String::new(),
                        ids: Vec::new(),
                        response: db.execute_with(s, params)?,
                        temps: Vec::new(),
                    });
                }
                if let Some(set) = else_set {
                    let (key, set) = (key.as_deref(), set.as_slice());
                    let how = (*insert, require.clone());
                    return self.upsert(db, &c, key, docs, set, how, (text, params), undo);
                }
                if let Some(k) = &key {
                    for d in &mut docs {
                        if !d.iter().any(|(f, v)| f == k && !v.is_null()) {
                            d.retain(|(f, _)| f != k);
                            d.push((k.clone(), Value::Text(self.rng.uuid())));
                        }
                    }
                }
                if *if_absent {
                    let of = (c.as_str(), key.as_deref());
                    return self.if_absent(db, of, *insert, docs, require.as_ref(), first);
                }
                let (mut line, line_params) = render_put(&c, *insert, &docs);
                if let Some(r) = require {
                    r.clause_into(&mut line);
                }
                let count = docs.len();
                let has_id =
                    |d: &Vec<(String, Value)>| d.iter().any(|(f, v)| f == "id" && !v.is_null());
                // Applied where the server's copy can be matched with it: by
                // its key, or by the id it names.
                if key.is_none() && !docs.iter().all(has_id) {
                    undo.push_str(",\"del\":[],\"put\":\"[]\"}");
                    return Ok(Applied {
                        lines: vec![(line, line_params)],
                        undo,
                        ids: Vec::new(),
                        response: Response::Affected(count),
                        temps: Vec::new(),
                    });
                }
                let named: Vec<i64> = docs
                    .iter()
                    .filter_map(|d| d.iter().find(|(f, _)| f == "id").map(|(_, v)| int_of(v)))
                    .collect();
                let before = match named.is_empty() {
                    true => ResultSet::default(),
                    false => match db.execute_with(
                        &Statement::Select(Select {
                            collection: c.clone(),
                            filter: del_ids(
                                &c,
                                &named.iter().map(|&x| x as DocId).collect::<Vec<_>>(),
                            )
                            .filter_of(),
                            ..Default::default()
                        }),
                        &[],
                    )? {
                        Response::Rows(rs) => rs,
                        _ => ResultSet::default(),
                    },
                };
                let mut temps = Vec::new();
                let mut fresh = Vec::new();
                let local: Vec<Vec<(String, Value)>> = docs
                    .iter()
                    .map(|d| {
                        let mut d = d.clone();
                        if !has_id(&d) {
                            d.retain(|(f, _)| f != "id");
                            let t = self.next_temp;
                            self.next_temp += 1;
                            d.insert(0, ("id".into(), Value::Int(t)));
                            fresh.push(t);
                            if let Some(k) = &key {
                                let kv = d
                                    .iter()
                                    .find(|(f, _)| f == k)
                                    .and_then(|(_, v)| key_text(v));
                                temps.push((kv.unwrap_or_default(), t));
                            }
                        } else {
                            let id = d
                                .iter()
                                .find(|(f, _)| f == "id")
                                .map(|(_, v)| int_of(v))
                                .unwrap_or(0);
                            if !before.rows.iter().any(|r| r.id as i64 == id) {
                                fresh.push(id);
                            }
                        }
                        d
                    })
                    .collect();
                let mut st = put_docs(&c, local);
                if let Statement::Put {
                    insert: ins,
                    require: req,
                    ..
                } = &mut st
                {
                    *ins = *insert;
                    *req = require.clone();
                }
                db.execute_with(&st, &[])?;
                undo.push_str(",\"del\":[");
                undo.push_str(
                    &fresh
                        .iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                );
                undo.push_str("],\"put\":");
                json::escape_into(&mut undo, &rows_json(&before));
                undo.push_str(",\"whole\":true}");
                let held = before.rows.iter().map(|r| r.id);
                Ok(Applied {
                    lines: vec![(line, line_params)],
                    undo,
                    ids: held.chain(fresh.iter().map(|&id| id as DocId)).collect(),
                    response: Response::Affected(count),
                    temps,
                })
            }
            Statement::Update { .. } | Statement::Delete { .. } => {
                let set = match s {
                    Statement::Update { set, .. } => Some(set),
                    _ => None,
                };
                let filter = s.filter_clone();
                let named = by_temporary(filter.as_ref(), params);
                let before = match db.execute_with(
                    &Statement::Select(Select {
                        collection: c.clone(),
                        filter,
                        ..Default::default()
                    }),
                    params,
                )? {
                    Response::Rows(rs) => rs,
                    _ => ResultSet::default(),
                };
                // A row of an insert the server has not answered has a
                // temporary id the server never saw: a write that names it
                // reaches the row there by its key, in a line after its own.
                // Any other reaches it as it is written, once the insert
                // before it landed: by its key too, behind an insert the
                // server passed over or refused, a delete took the row of
                // whoever holds the key.
                let waiting: Vec<Value> = match key {
                    Some(_) => self
                        .temps
                        .iter()
                        .filter(|t| {
                            t.collection == c && before.rows.iter().any(|r| r.id as i64 == t.temp)
                        })
                        .map(|t| Value::Text(t.key.clone()))
                        .collect(),
                    None => Vec::new(),
                };
                // `require` counts the rows the server's copy of the write
                // finds. The insert of one it has not answered may yet be
                // refused, and the guard behind it then for a reason of its
                // own, `edited by another` where no one edited; and named by
                // its temporary id the count is split between two lines.
                let required = matches!(
                    s,
                    Statement::Update {
                        require: Some(_),
                        ..
                    } | Statement::Delete {
                        require: Some(_),
                        ..
                    }
                );
                if required && !waiting.is_empty() {
                    return Err(Error::Query(REQUIRE_UNANSWERED.into()));
                }
                let keys = if named { waiting } else { Vec::new() };
                let response = db.execute_with(s, params)?;
                undo.push_str(",\"del\":[],\"put\":");
                json::escape_into(&mut undo, &rows_json(&before));
                undo.push('}');
                let mut lines = vec![(text.to_string(), params.to_vec())];
                if let Some(k) = &key {
                    if !keys.is_empty() {
                        let mut lp = Vec::new();
                        let mut text = match set {
                            Some(pairs) => match self.values(db, pairs, params) {
                                Ok(vals) => format!("set {c} {}", render_doc(&vals, &mut lp)),
                                // A patch that reads the row, `n + 1`: as it
                                // is written, its parameters in their places.
                                // Left to the first line it was lost there.
                                Err(_) => {
                                    lp = params.to_vec();
                                    unfiltered(text).unwrap_or_default().to_string()
                                }
                            },
                            None => format!("del {c}"),
                        };
                        if !text.is_empty() {
                            let marks: Vec<String> = keys
                                .iter()
                                .enumerate()
                                .map(|(j, _)| format!("${}", lp.len() + j + 1))
                                .collect();
                            text.push_str(&format!(" where {k} in [{}]", marks.join(", ")));
                            lp.extend(keys);
                            lines.push((text, lp));
                        }
                    }
                }
                Ok(Applied {
                    lines,
                    undo,
                    ids: before.rows.iter().map(|r| r.id).collect(),
                    response,
                    temps: Vec::new(),
                })
            }
            _ => Err(Error::Query("not a synced write".into())),
        }
    }
}

/// A refusal's words: the server's `{"error":..}`, or what the transport
/// said.
fn message(status: u16, body: &str) -> String {
    let from_json = members(body)
        .ok()
        .and_then(|m| field(&m, "error").map(|e| text_of(&json::parse(e).unwrap_or(Value::Null))))
        .filter(|s| !s.is_empty());
    match (from_json, status) {
        (Some(m), _) => m,
        (None, 0) if !body.is_empty() => body.to_string(),
        (None, 0) => "the server could not be reached".into(),
        (None, s) => format!("HTTP {s}: {}", body.chars().take(200).collect::<String>()),
    }
}

/// The `status` a stream's `error` event names, where it names one.
fn stream_status(data: &str) -> Option<u16> {
    let m = members(data).ok()?;
    field(&m, "status")?.trim().parse().ok()
}

/// A statement's filter, for the rows it reaches.
trait FilterOf {
    fn filter_of(self) -> Option<Expr>;
    fn filter_clone(&self) -> Option<Expr>;
}

impl FilterOf for Statement {
    fn filter_of(self) -> Option<Expr> {
        match self {
            Statement::Update { filter, .. } | Statement::Delete { filter, .. } => filter,
            _ => None,
        }
    }
    fn filter_clone(&self) -> Option<Expr> {
        match self {
            Statement::Update { filter, .. } | Statement::Delete { filter, .. } => filter.clone(),
            _ => None,
        }
    }
}

/// Whether `filter` asks for rows by a temporary id: it reads `id`, and
/// holds a number from [`TEMP_BASE`] on, written or a parameter's. The
/// browser's rule too (`byTemporary`).
fn by_temporary(filter: Option<&Expr>, params: &[Value]) -> bool {
    fn temporary(v: &Value) -> bool {
        match v {
            Value::Int(n) => *n >= TEMP_BASE,
            Value::Float(n) => *n >= TEMP_BASE as f64,
            Value::List(items) => items.iter().any(temporary),
            _ => false,
        }
    }
    fn look(e: &Expr, params: &[Value], id: &mut bool, temp: &mut bool) {
        match e {
            Expr::Field(f) => *id |= f == "id",
            Expr::Lit(v) => *temp |= temporary(v),
            Expr::Param(i) | Expr::InParam(_, i) => *temp |= params.get(*i).is_some_and(temporary),
            _ => {}
        }
        e.each_child(&mut |e| look(e, params, id, temp));
    }
    let (mut id, mut temp) = (false, false);
    if let Some(e) = filter {
        look(e, params, &mut id, &mut temp);
    }
    id && temp
}

/// The text of a `set` up to its filter: past its verb and its collection,
/// whose name may be any, to the first `where` in no bracket.
fn unfiltered(text: &str) -> Option<&str> {
    let mut open = 0i32;
    for t in fennec_ql::lexer::tokenize(text).ok()?.iter().skip(2) {
        match &t.tok {
            Tok::LBrace | Tok::LParen | Tok::LBracket => open += 1,
            Tok::RBrace | Tok::RParen | Tok::RBracket => open -= 1,
            Tok::Ident(w) if open == 0 && w.eq_ignore_ascii_case("where") => {
                // A token's place counts characters.
                let at = text.char_indices().nth(t.pos)?.0;
                return text.get(..at).map(str::trim_end);
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"{"url":"http://server","seed":"0123456789abcdef0123456789abcdef","shapes":[{"collection":"tasks","where":{"status":"open"},"key":"key"}]}"#;
    const COLLECTIONS: &str = r#"[{"name":"tasks","fields":[{"name":"key","type":"text","index":"unique","required":false},{"name":"title","type":"text","index":null,"required":false},{"name":"status","type":"text","index":"hash","required":false},{"name":"priority","type":"int","index":null,"required":false}]}]"#;

    /// Performs what the core asks until it asks nothing -- the schema
    /// answered, each timer fired at once, a write left unanswered -- and
    /// says the stream it opened last.
    fn drive(sync: &mut Sync, db: &mut Database) -> Option<u64> {
        let mut stream = None;
        for _ in 0..100 {
            let Ok(Value::List(acts)) = json::parse_json(&sync.actions()) else {
                panic!("actions are a list")
            };
            if acts.is_empty() {
                return stream;
            }
            for a in acts {
                let id = shape::member(&a, "id").map_or(0, int_of) as u64;
                let get = matches!(shape::member(&a, "method"), Some(Value::Text(m)) if m == "GET");
                match shape::member(&a, "do").map(text_of).as_deref() {
                    Some("request") if get => sync.response(db, id, 200, 0, COLLECTIONS),
                    Some("stream") => {
                        sync.opened(db, id, 200, "");
                        stream = Some(id);
                    }
                    Some("wait") => sync.timer(db, id),
                    _ => {}
                }
            }
        }
        panic!("the core never settled");
    }

    /// The line by key a patch reading its row goes by: the text's own up to
    /// its filter, however it is spelled, and still one the server reads.
    #[test]
    fn a_patch_is_cut_at_its_own_filter() {
        for (text, cut) in [
            ("set t {n: n + $1} where id = $2", "set t {n: n + $1}"),
            ("SET t {n: n + 1}  Where id = 1", "SET t {n: n + 1}"),
            (
                "update t set n = n + 1, s = 'where it is' where id = $1",
                "update t set n = n + 1, s = 'where it is'",
            ),
            // A place in characters, past letters of two bytes and four.
            (
                "set t {s: s + \"ğş\u{1F98A} where \"} where id in $1 and n > 1",
                "set t {s: s + \"ğş\u{1F98A} where \"}",
            ),
            // A collection of that name, and brackets inside brackets.
            (
                "set where {n: (n + 1), l: [1, 2]} where id = 1",
                "set where {n: (n + 1), l: [1, 2]}",
            ),
        ] {
            assert_eq!(unfiltered(text), Some(cut));
            fennec_ql::parse_one(&format!("{cut} where key in [$9]")).unwrap();
        }
        assert_eq!(unfiltered("set t {n: n + 1}"), None);
    }

    /// What names a temporary id: `id` beside a number from 2^52 on, in
    /// whatever place, of the filter's own.
    #[test]
    fn a_temporary_id_is_named_by_the_filter() {
        let temp = Value::Int(TEMP_BASE);
        let named = |text: &str, params: &[Value]| {
            let s = fennec_ql::parse_one(text).unwrap();
            by_temporary(s.filter_clone().as_ref(), params)
        };
        let list = Value::List(vec![Value::Int(1), temp.clone()]);
        for (text, params) in [
            ("del t where id = $1", vec![temp.clone()]),
            ("del t where id = 4503599627370497", vec![]),
            ("del t where id = $1", vec![Value::Float(TEMP_BASE as f64)]),
            (
                "del t where s = 'a' and not id in [1, $1]",
                vec![temp.clone()],
            ),
            ("del t where id in $1", vec![list]),
            ("set t {n: 1} where abs(id) >= $1", vec![temp.clone()]),
        ] {
            assert!(named(text, &params), "{text}");
        }
        for (text, params) in [
            ("del t", vec![]),
            ("del t where id > 5", vec![]),
            ("del t where n = $1", vec![temp.clone()]),
            // A parameter of the patch's, or none of the filter's.
            (
                "set t {n: $1} where id = $2",
                vec![temp.clone(), Value::Int(3)],
            ),
            ("del t where id = $2", vec![temp]),
        ] {
            assert!(!named(text, &params), "{text}");
        }
    }

    /// H1 (docs/design/simulation.md): a reseed reaching the rows of a
    /// queued write appends them to its undo's `kept` ascending, so two
    /// processes write one state to `_sync_queue` the same. Thirty-two rows,
    /// not two: out of a std set, two come ascending half the time, 32 all
    /// but never.
    #[test]
    fn a_reseed_keeps_a_queued_writes_rows_ascending() {
        const N: u64 = 32;
        let rows: Vec<String> = (1..=N)
            .map(|i| {
                format!(r#"{{"id":{i},"key":"k{i}","title":"t","status":"open","priority":{i}}}"#)
            })
            .collect();
        let seed = |seq: u64| {
            format!(
                "event: seed\ndata: {{\"seq\":{seq},\"rows\":[{}]}}\n\n",
                rows.join(",")
            )
        };
        let mut db = Database::new();
        let mut sync = Sync::start(&mut db, CONFIG).unwrap();
        let s = drive(&mut sync, &mut db).expect("a stream");
        sync.bytes(&mut db, s, seed(3).as_bytes());
        drive(&mut sync, &mut db);
        // One write over every row, left unanswered.
        let sql = r#"set tasks {title: "x"} where status = "open""#;
        let p = crate::prepare(sql, "", &[]).unwrap();
        assert!(sync.claims(&p.stmts).unwrap());
        sync.write(&mut db, &p, sql).unwrap();
        drive(&mut sync, &mut db);
        // The stream drops; the one opened again is seeded afresh.
        sync.closed(&mut db, s, "connection reset");
        let s = drive(&mut sync, &mut db).expect("a stream opened again");
        sync.bytes(&mut db, s, seed(30).as_bytes());
        drive(&mut sync, &mut db);
        let get = crate::prepare("get _sync_queue select undo", "", &[]).unwrap();
        let undo = match db.query(&get.stmts[0], &[]).unwrap() {
            Response::Rows(rs) => text_of(&rs.rows[0].values[0]),
            _ => panic!("the queue reads"),
        };
        let kept: Vec<DocId> = match json::parse_json(&undo).unwrap() {
            Value::List(steps) => steps.iter().flat_map(|st| id_list(st, "kept")).collect(),
            _ => Vec::new(),
        };
        assert_eq!(kept, (1..=N).collect::<Vec<_>>(), "{undo}");
    }

    /// An insert `if absent` is a step a document, and each held the id of
    /// every row the server had sent: 425 MB of undo at 5 000 documents.
    #[test]
    fn of_several_steps_each_keeps_its_own_ids() {
        let undo = concat!(
            r#"[{"c":"t","count":[0,0,0],"del":[7],"put":"[]"},{"c":"u","del":[8],"put":"[]"},"#,
            r#"{"c":"t","del":[],"kept":[8],"put":"[{\"id\":8,\"a\":1},{\"id\":9,\"a\":2}]"},"#,
            r#"{"c":"t","del":[5],"put":"[]"}]"#
        );
        let kept = concat!(
            r#"[{"c":"t","count":[0,0,0],"del":[7],"put":"[]","kept":[7]},{"c":"u","del":[8],"put":"[]"},"#,
            r#"{"c":"t","del":[],"kept":[8,9],"put":"[{\"id\":8,\"a\":1},{\"id\":9,\"a\":2}]"},"#,
            r#"{"c":"t","del":[5],"put":"[]"}]"#
        );
        assert_eq!(keep_in(undo, "t", &[9, 7]).unwrap(), kept);
        let (mut sync, _) = seeded();
        let first = sync.first_in(&steps_of(kept));
        let c = |c: &str| sync.names.iter().position(|n| n == c).unwrap();
        let left = [((c("t"), 5), 3, false), ((c("u"), 8), 1, false)];
        assert_eq!(first, left);
        let one = r#"[{"c":"t","del":[7,9],"put":"[]"}]"#;
        let kept = r#"[{"c":"t","del":[7,9],"put":"[]","kept":[9,7]}]"#;
        assert_eq!(keep_in(one, "t", &[9, 7]).unwrap(), kept);
    }

    /// H2 (docs/design/simulation.md): a refused write's rows, gone once
    /// its undo ran, reach the next write over them as a step of its undo
    /// (`rebase`) that lists them ascending, not in the order a std set
    /// holds them. Thirty-two rows an insert made, as H1's test holds 32.
    #[test]
    fn a_refused_writes_rows_reach_the_next_ascending() {
        const N: usize = 32;
        let mut db = Database::new();
        let mut sync = Sync::start(&mut db, CONFIG).unwrap();
        let s = drive(&mut sync, &mut db).expect("a stream");
        let empty = "event: seed\ndata: {\"seq\":3,\"rows\":[]}\n\n";
        sync.bytes(&mut db, s, empty.as_bytes());
        drive(&mut sync, &mut db);
        let write = |sync: &mut Sync, db: &mut Database, sql: &str| {
            let p = crate::prepare(sql, "", &[]).unwrap();
            assert!(sync.claims(&p.stmts).unwrap());
            sync.write(db, &p, sql).unwrap();
        };
        // Thirty-two rows under temporary ids, sent and left unanswered.
        let docs: Vec<String> = (0..N)
            .map(|i| format!(r#"{{title: "t{i}", status: "open"}}"#))
            .collect();
        write(
            &mut sync,
            &mut db,
            &format!("put tasks [{}]", docs.join(", ")),
        );
        let Ok(Value::List(acts)) = json::parse_json(&sync.actions()) else {
            panic!("actions are a list")
        };
        let sent = acts
            .iter()
            .find(|a| matches!(shape::member(a, "method"), Some(Value::Text(m)) if m == "POST"))
            .and_then(|a| shape::member(a, "id"))
            .map_or(0, int_of) as u64;
        assert!(sent > 0, "the insert is sent: {acts:?}");
        // A write over every one of them, queued behind it.
        write(
            &mut sync,
            &mut db,
            r#"set tasks {title: "x"} where status = "open""#,
        );
        // The insert refused: its rows go, and the set's undo is told so.
        sync.response(&mut db, sent, 409, 0, r#"{"error":"taken"}"#);
        drive(&mut sync, &mut db);
        let get = crate::prepare("get _sync_queue select undo", "", &[]).unwrap();
        let undo = match db.query(&get.stmts[0], &[]).unwrap() {
            Response::Rows(rs) => text_of(&rs.rows[0].values[0]),
            _ => panic!("the queue reads"),
        };
        let gone: Vec<DocId> = match json::parse_json(&undo).unwrap() {
            Value::List(steps) => id_list(&steps[0], "del"),
            _ => Vec::new(),
        };
        assert_eq!(gone.len(), N, "{undo}");
        assert!(gone.windows(2).all(|w| w[0] < w[1]), "{undo}");
    }

    /// A synced `tasks` of three rows.
    fn seeded() -> (Sync, Database) {
        let mut db = Database::new();
        let mut sync = Sync::start(&mut db, CONFIG).unwrap();
        let s = drive(&mut sync, &mut db).expect("a stream");
        let row = |i| format!(r#"{{"id":{i},"key":"k{i}","title":"t","status":"open"}}"#);
        let rows = [1, 2, 3].map(row).join(",");
        let seed = format!("event: seed\ndata: {{\"seq\":3,\"rows\":[{rows}]}}\n\n");
        sync.bytes(&mut db, s, seed.as_bytes());
        drive(&mut sync, &mut db);
        (sync, db)
    }

    fn write(sync: &mut Sync, db: &mut Database, sql: &str) {
        let p = crate::prepare(sql, "", &[]).unwrap();
        assert!(sync.claims(&p.stmts).unwrap(), "{sql}");
        sync.write(db, &p, sql).unwrap();
    }

    /// The request that sends the write out.
    fn posted(sync: &mut Sync) -> u64 {
        let Ok(Value::List(acts)) = json::parse_json(&sync.actions()) else {
            panic!("actions are a list")
        };
        let is =
            |a: &&Value| matches!(shape::member(a, "method"), Some(Value::Text(m)) if m == "POST");
        let sent = acts.iter().find(is).and_then(|a| shape::member(a, "id"));
        sent.map(int_of).expect("a write is sent") as u64
    }

    /// A row written again before its stream tells of it is held once, with
    /// what the first write read of it, till the stream passes the last: one
    /// written each second, which its stream has nothing to say of, was held
    /// a text more each second. So is its place once a change named it.
    #[test]
    fn a_row_written_again_untold_is_held_once() {
        let (mut sync, mut db) = seeded();
        let lands = |sync: &mut Sync, db: &mut Database, seq: u64, of: &str| {
            write(
                sync,
                db,
                &format!(r#"set tasks {{title: "{seq}"}} where {of}"#),
            );
            let sent = posted(sync);
            sync.response(db, sent, 200, seq, r#"{"affected":2}"#);
        };
        for (seq, of) in [(4, "id < 3"), (5, "id = 1"), (6, "id = 1")] {
            lands(&mut sync, &mut db, seq, of);
        }
        let until = |id| sync.untold.get(&(0, id)).map(|u| u.until);
        assert_eq!((until(1), until(2), until(3)), (Some(6), Some(4), None));
        assert_eq!(sync.passing, [[(4, 1), (4, 2)]]);
        let first = |u: &Untold| u.undo.contains(r#"\"title\":\"t\""#);
        assert!(sync.untold.values().all(first), "the first write's");
        let passes = r#"{"seq":5,"puts":[],"dels":[]}"#;
        sync.change(&mut db, 0, passes).unwrap();
        assert_eq!(sync.passing, [[(6, 1)]], "row 2 passed, row 1 behind");
        let names = r#"{"seq":5,"puts":[{"id":1,"key":"k1","title":"b","status":"open"}]}"#;
        sync.change(&mut db, 0, names).unwrap();
        assert!(sync.untold.is_empty());
        lands(&mut sync, &mut db, 8, "id = 1");
        sync.change(&mut db, 0, &passes.replace('5', "7")).unwrap();
        assert_eq!(sync.passing, [[(8, 1)]], "the place it had is gone");
    }

    /// The rows a write touched are kept as it knew them, its undo read for
    /// them only where the file kept it ([`Op::touched`]). Of each form they
    /// are one: a row it missed would be undone over what the server sent.
    #[test]
    fn a_write_knows_the_rows_its_undo_names() {
        let (mut sync, mut db) = seeded();
        for sql in [
            r#"set tasks {title: "x"} where id < 3"#,
            r#"set tasks {title: "x"} where id = 9"#,
            r#"put tasks [{key: "a", status: "open"}, {id: 9, key: "b", status: "open"}]"#,
            r#"put tasks {id: 2, key: "k2", status: "open"}"#,
            r#"put tasks [{key: "k3", status: "open"}, {key: "c", status: "open"}] if absent else set {title: "y"}"#,
            r#"put tasks [{key: "k1", status: "open"}, {key: "d", status: "open"}] if absent"#,
            r#"set tasks {title: "z"} where key = "a"; del tasks where id = 9; put tasks {key: "e", status: "open"}"#,
            "del tasks where id > 0",
        ] {
            write(&mut sync, &mut db, sql);
            let op = sync.queue.last().unwrap();
            let (known, undo) = (op.touched.clone(), op.undo.clone());
            let named = sync.first_in(&steps_of(&undo)).into_iter().map(|f| f.0);
            assert_eq!(known, Some(named.collect()), "{sql}: {undo}");
        }
    }

    /// Every write waiting over a row is told of it as an undone one leaves
    /// it, and told once: 1 000 edits of one row, each refused, wrote every
    /// one behind them again each time.
    #[test]
    fn a_chain_of_refusals_writes_the_queue_again_once() {
        let (mut sync, mut db) = seeded();
        for i in 0..6 {
            write(
                &mut sync,
                &mut db,
                &format!(r#"set tasks {{title: "{i}"}} where id = 1"#),
            );
        }
        let undos =
            |sync: &Sync| -> Vec<String> { sync.queue.iter().map(|o| o.undo.clone()).collect() };
        let mut told = Vec::new();
        while !sync.queue.is_empty() {
            let sent = posted(&mut sync);
            sync.response(&mut db, sent, 403, 0, r#"{"error":"no"}"#);
            let now = undos(&sync);
            assert!(
                now.iter().all(|u| u.matches(r#""left":true"#).count() == 1),
                "{now:?}"
            );
            if !told.is_empty() {
                assert_eq!(now, told[1..], "written again");
            }
            told = now;
        }
        let get = crate::prepare("get tasks where id = 1 select title", "", &[]).unwrap();
        match db.query(&get.stmts[0], &[]).unwrap() {
            Response::Rows(rs) => assert_eq!(text_of(&rs.rows[0].values[0]), "t"),
            _ => panic!("the row reads"),
        }
    }

    #[test]
    fn an_answer_says_its_quota_and_its_wait_or_nothing() {
        let s = said(r#"{"error":"slow","quota":"writes","retry_after":3}"#);
        assert_eq!((s.quota.as_deref(), s.retry_ms), (Some("writes"), 3000));
        let s = said(r#"{"error":"full","quota":"bytes"}"#);
        assert_eq!((s.quota.as_deref(), s.retry_ms), (Some("bytes"), 0));
        // A wait in part of a second, as a proxy may write one.
        assert_eq!(said(r#"{"retry_after":1.5}"#).retry_ms, 1500);
        // The milliseconds where they are said, over the seconds.
        assert_eq!(said(r#"{"retry_after":1,"retry_after_ms":2}"#).retry_ms, 2);
        assert_eq!(
            said(r#"{"retry_after":2,"retry_after_ms":0}"#).retry_ms,
            2000
        );
        // Bounded: a browser's timer fires at once past 2^31 ms.
        assert_eq!(
            said(r#"{"retry_after":99999999}"#).retry_ms,
            RETRY_AFTER_MAX_MS
        );
        for body in [
            "",
            "connection reset",
            "{}",
            r#"{"quota":"","retry_after":-1}"#,
            r#"{"quota":7,"retry_after":"3"}"#,
        ] {
            let s = said(body);
            assert_eq!((s.quota, s.retry_ms), (None, 0), "{body}");
        }
    }

    /// A refusal's code is read from the body alone, never its words -- an
    /// older server's expiry, the words without the code, names none -- and
    /// passed on as it came, so a later server's code reaches an app with
    /// no new core; only a text that is not empty is one.
    #[test]
    fn a_refusal_code_is_read_from_the_body_alone() {
        for (body, code) in [
            (
                r#"{"error":"the token has expired","code":"token_expired"}"#,
                Some(TOKEN_EXPIRED),
            ),
            (
                r#"{"error":"the token has expired","status":401,"code":"token_expired"}"#,
                Some(TOKEN_EXPIRED),
            ),
            (r#"{"code":"token_expired"}"#, Some(TOKEN_EXPIRED)),
            (
                r#"{"error":"x","code":"a_later_code"}"#,
                Some("a_later_code"),
            ),
            (r#"{"error":"the token has expired","status":401}"#, None),
            (r#"{"error":"invalid or missing token"}"#, None),
            (r#"{"code":7}"#, None),
            (r#"{"code":""}"#, None),
            ("token_expired", None),
            ("", None),
        ] {
            assert_eq!(said(body).code.as_deref(), code, "{body}");
        }
    }
}
