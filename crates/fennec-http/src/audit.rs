//! The audit log, and the wait after a refused token.
//!
//! `--audit <path>` appends a JSON line an event to the file: an HTTP
//! request refused for its token (401) or, by a server asking no token,
//! for where it came from (403, [`refused_foreign`]), a request an admin
//! route -- `/_admin/`, `/_shard/` -- answered that changes something, and
//! a statement that changes the schema -- `create`, `drop`, `alter`,
//! `compact` -- by its shape, the literals left out as
//! `/_stats/statements` leaves them. Each line says when, over what and
//! from where:
//!
//! ```text
//! {"at":"2026-10-01T09:30:12.041Z","event":"refused","level":"warn","proto":"http","peer":"10.0.0.7:53112","request_id":"9f2c41d07ab35e18","method":"POST","path":"/query","reason":"the token names no audience (aud) this server takes"}
//! {"at":"2026-10-01T09:30:12.310Z","event":"schema","level":"info","proto":"http","peer":"10.0.0.7:53112","request_id":"5d0e7c2a91f4b366","statement":"create collection notes (title text)","failed":false}
//! ```
//!
//! Nothing on a read or a write's path writes to it: a line is a refusal,
//! an admin request or a schema change. The lines are written as they come
//! and not synced -- the log of a crash may lose its last lines, never the
//! data's.
//!
//! **A refusal waits** before it is answered, as PostgreSQL's `auth_delay`
//! has it for a password: `--auth-delay` (100 ms) after the first failure
//! from an address within a minute, twice as long after each one more, 5 s
//! at most. A token guessed went from as many tries as the round trips
//! allow to about one every five seconds an address, and a client whose
//! token is right is not slowed at all. An IPv6 address is counted by its
//! /64 (`counted_ip`), and a full table lets its oldest count go
//! ([`ADDRESSES`]).
//!
//! **Only a token verified starts the count again** ([`verified`], called
//! where a token is compared or a JWT's signature checked and found good).
//! It was inferred from the answer -- any status but 401 to a request
//! carrying `Authorization` -- and most answers verify nothing: an unknown
//! path's 404, the studio's files, `/_health`, a preflight, an open
//! `/_metrics`, a `POST /_whoami`'s 405, a body over the ceiling's 413, a
//! server that asks for no token at all. A client guessing tokens sent
//! `GET /nosuch` with any `Authorization` between its guesses and never
//! waited past the first 100 ms.
//!
//! **Whose address counts.** The connection's peer, unless something the
//! process trusts named the client: a router, to the node it forwards to
//! ([`ROUTER_HEADER`], [`request`]), whose refusals the router waits out;
//! or the global entry, to the router it sends to ([`CLIENT_HEADER`],
//! [`entry`]), whose refusals that router waits out by the address named.
//! Behind the entry every client reached a router from Cloudflare's
//! addresses: a refused token waited by Cloudflare's, and any good token
//! through the entry started that count again for everyone.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
static DELAY_MS: AtomicU64 = AtomicU64::new(100);
/// Addresses with a failure counted: a success asks the table only when
/// there is one, so a request with a good token takes no lock.
static FAILING: AtomicU64 = AtomicU64::new(0);
/// The longest wait after a failure.
const MOST: Duration = Duration::from_secs(5);
/// Failures further apart than this start the count again.
const WINDOW: Duration = Duration::from_secs(60);
/// Addresses remembered at most, each a few dozen bytes: past it the one
/// refused longest ago goes as a new one comes (`Table::count`). The table
/// was cleared whole there, and a client sending from that many addresses
/// forgave every count with it -- its own guessing address's among them.
/// Nor does a new address wait the longest, as one past the hooks' full
/// table does (`hooks::Fails`): the clients of an app whose tokens expired
/// together are each a 401 of their own, and each would wait 5 s to learn
/// it should refresh.
pub const ADDRESSES: usize = 10_000;

/// Appends the events to `path` from now on: a log made here is its
/// owner's alone (`fennec_core::fs::private`), since a refused request's
/// line names its address, token subject and statement; one there keeps
/// its mode.
pub fn open(path: &std::path::Path) -> std::io::Result<()> {
    let file = fennec_core::fs::private(std::fs::OpenOptions::new().create(true).append(true))
        .open(path)?;
    let _ = LOG.set(Mutex::new(file));
    Ok(())
}

/// The wait after a first failure; 0 waits none.
pub fn set_delay(ms: u64) {
    DELAY_MS.store(ms, Ordering::Relaxed);
}

/// Whether events are written.
pub fn on() -> bool {
    LOG.get().is_some()
}

#[derive(Default)]
struct Who {
    proto: &'static str,
    peer: Option<std::net::SocketAddr>,
}

thread_local! {
    // A connection is a thread: who it is stays with the thread.
    static WHO: RefCell<Who> = RefCell::new(Who::default());
    // The request this thread serves came through the router, from this
    // client: the router waits out its refusals, keyed by it.
    static ROUTED: std::cell::Cell<Option<IpAddr>> = const { std::cell::Cell::new(None) };
    // The client the global entry named for the request this thread
    // serves ([`entry`]): the connection's peer is the entry's, and this
    // stands in for it -- the refusal's wait and count, a verified token's
    // clearing, the audit and slow lines' `peer`, the trace's
    // `client.address`, the client a router names onwards. Unlike
    // [`ROUTED`], whose router waited a refusal out already, the router
    // the entry sent the request to waits it out here.
    static NAMED: std::cell::Cell<Option<IpAddr>> = const { std::cell::Cell::new(None) };
    // What the router that forwarded the request this thread serves is to
    // know of its credentials, as the answer's head says it
    // ([`VERIFIED_HEADER`], [`REFUSED_HEADER`]): a token of a kind was
    // verified ([`VERIFIED_TOKEN`], [`VERIFIED_JWT`]), or the request was
    // refused as a JWT's ([`REFUSED_JWT`]) -- since the router holds no keys
    // and keeps the client's counts.
    static VERIFIED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    // The router that forwarded the request this thread serves listens past
    // loopback ([`router_marks`]): set with [`ROUTED`], by the mark it bore.
    static PAST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // The kind of credential the request this thread serves is refused as
    // ([`refused_as`]), its count's: a token unless a refusal says else.
    static REFUSED_AS: std::cell::Cell<Kind> = const { std::cell::Cell::new(Kind::Token) };
    // Why the request this thread serves was refused its token, as the 401
    // says it ([`refusal`]): the `refused` line names the check that failed
    // -- an issuer, an audience, an expiry -- and never a value of the
    // token, every reason being a text of the server's own.
    static REASON: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    // The statement bound to writes that the request this thread serves
    // was refused for waking, and why ([`unwoken`]): its `unwoken` line
    // names it for the operator writing the grant, where the token is told
    // no name.
    static UNWOKEN: RefCell<Option<(String, &'static str)>> = const { RefCell::new(None) };
    // What the statements bound to the writes of the request this thread
    // serves left for its lines ([`TOLD`], [`HELD`]), whether it is a
    // webhook event refused before its signature verified ([`HOOKED`]),
    // and whether an admin route answers it ([`ADMIN`]): a `Cell` a
    // request looks at, reset as it starts, the rest held in
    // [`HELD_BOUND`] where something is.
    static BOUND: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    // The binding that refused a scoped writer's write and the engine's
    // words, for the request's `bound` line, and the bound statements it
    // defined, replaced or dropped, for its `schema` lines ([`bound`]).
    static HELD_BOUND: RefCell<Held> = const { RefCell::new((None, Vec::new())) };
    // The statement a scoped token's call of could not run and the engine's
    // words, for the request's line in the server's log ([`not_run`]).
    static NOT_RUN: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// [`HELD_BOUND`]: a refusal's binding and words, and the bound statements
/// defined or dropped with what each binds.
type Held = (Option<(String, String)>, Vec<(String, String, u8)>);

/// [`BOUND`]: a binding refused a scoped writer's write, told without its
/// name ([`told_bound`]).
const TOLD: u8 = 1;
/// [`BOUND`]: [`HELD_BOUND`] holds the request's ([`bound`]).
const HELD: u8 = 2;
/// [`BOUND`]: the request is a webhook event refused before its signature
/// verified ([`hook_refused`]): its 401 waits by the hooks' own count,
/// never the tokens'. A bit of the flags every request resets already, so
/// a request that is no event pays nothing for it.
const HOOKED: u8 = 4;
/// [`BOUND`]: the route that answers the request is an admin one -- a
/// node's `/_admin/`, a router's `/_shard/` -- as the router chose it
/// ([`admin_route`]), its `admin` line written where it changes something.
/// Let go by [`http`], which every arm that marks reaches: only a server
/// under a router's mark starts each request's flags again ([`begin`]),
/// and on a node with no `--admin-token`, whose `/_admin/` still marks the
/// 404 it answers, the mark would be the next request's on the connection.
const ADMIN: u8 = 8;
/// [`BOUND`]: [`NOT_RUN`] holds the request's ([`not_run`]). Let go by
/// [`http`], as [`ADMIN`] is.
const UNRUN: u8 = 16;

/// [`VERIFIED`]: a token other than a JWT was verified -- the server's, the
/// admin's, a replication or a scrape's.
const VERIFIED_TOKEN: u8 = 1;
/// [`VERIFIED`]: a JSON Web Token was verified.
const VERIFIED_JWT: u8 = 2;
/// [`VERIFIED`]: the request is refused as a JSON Web Token's.
const REFUSED_JWT: u8 = 4;

/// What a refused credential is counted as a guess at: its count is
/// started again by a credential of its kind verified, never another's. A
/// JSON Web Token's good signature started every count of its address
/// again, so the holder of a scoped token guessing the server's or the
/// admin's token sent its own between guesses, and each guess waited the
/// first wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A token the server holds: its own, the admin's, a replication or a
    /// scrape's, the router's -- and every refusal whose value could have
    /// been one of them.
    Token = 0,
    /// A JSON Web Token: a refused value shaped as one, where the server's
    /// token is not, or none, on a server taking JWTs (`authenticate`).
    Jwt = 1,
}

/// The kinds a count is kept by, every one.
const KINDS: [Kind; 2] = [Kind::Token, Kind::Jwt];

/// The reason the request this thread serves is refused its token, for its
/// `refused` line: one of the server's own texts, never the token's. Set
/// where the 401 is made, and let go by [`request`] as the next request
/// begins, so a line never names a reason of the request before.
pub fn refusal(why: &'static str) {
    REASON.with(|r| r.set(Some(why)));
}

/// The request this thread serves is refused as a guess at `kind`
/// ([`Kind`]), its 401 counted so ([`http`]), which lets it go; behind a
/// router the answer tells it a JWT's ([`REFUSED_HEADER`]). Asked where
/// each 401 of a credential is made, so none counts as the kind a refusal
/// before it on the connection was.
pub fn refused_as(kind: Kind) {
    REFUSED_AS.with(|r| r.set(kind));
    if ROUTED.with(|r| r.get()).is_some() {
        VERIFIED.with(|v| match kind {
            Kind::Jwt => v.set(v.get() | REFUSED_JWT),
            Kind::Token => v.set(v.get() & !REFUSED_JWT),
        });
    }
}

/// The webhook event the request this thread serves sent was refused
/// before its signature verified, for `why`, the check that failed in the
/// server's words: its `refused` line names it, and its 401 waits by the
/// hooks' own count -- by the sender's address and the hook's path
/// (`hooks::failed`) -- never the tokens', which a signature neither
/// raises nor clears (`docs/design/named-statements.md`, *Verifying an
/// event*). Let go by [`http`], as it writes the line.
pub fn hook_refused(why: &'static str) {
    REASON.with(|r| r.set(Some(why)));
    BOUND.with(|b| b.set(b.get() | HOOKED));
}

/// The request this thread serves is answered by an admin route -- a
/// node's `/_admin/` (`route_tenant`; an image's import before it), a
/// router's `/_shard/` -- marked where the route is chosen, from the
/// path's decoded segments: [`http`] writes its `admin` line where its
/// method changes something, and lets the mark go. Read off the target's
/// text instead, `//_admin/...`, `/%5Fadmin/...` and `/_admin%2Ftenants%2F<t>`
/// ran under the admin token and wrote no line; off the path
/// `route_tenant` rewrites, `/t/<t>/_admin/x` would have written one.
pub fn admin_route() {
    BOUND.with(|b| b.set(b.get() | ADMIN));
}

/// The admin route answering the request this thread serves reads, though
/// its method is `POST`: a tenant's read for a router's query across
/// tenants (`POST /_admin/tenants/<t>/query`), no `admin` line -- one
/// fan-out over a thousand tenants would be a thousand lines on the nodes,
/// and the router's `POST /_shard/query` is the line. Asked by the arm
/// that answers it, so the path under another method -- `PUT` or `DELETE
/// /_admin/tenants/query`, a tenant named `query` -- is the change it is.
pub fn admin_read() {
    BOUND.with(|b| b.set(b.get() & !ADMIN));
}

/// A router's answer of `status` to `req`, forwarded from a node for the
/// client at `peer`: a 401 to an event sent to a tenant's hook (`POST
/// /t/<tenant>/_hooks/...`) that carries no `WWW-Authenticate` -- the
/// node's one 401 of a hook, which asks for no token -- is waited out by
/// the hooks' own count, by the client's address and the hook the path
/// names, as the node's own is (`hooks::failed`), never the tokens': a
/// forged event raises no token's wait, and a node from before, asking a
/// token there, is answered 401 with the header and counted as tokens are.
/// Let go by [`http`]. A 2xx to one is an event the node verified, which
/// starts that count here again, as the node's starts its own: kept, a
/// sender's refusals while a secret rolled held its later events at the
/// router the longest wait. A router holding no such count pays a load.
pub fn hook_forwarded(
    req: &crate::http::Request,
    status: u16,
    www_authenticate: bool,
    peer: Option<std::net::SocketAddr>,
) {
    match status {
        401 if !www_authenticate && crate::hooks::to_tenant(req) => {
            BOUND.with(|b| b.set(b.get() | HOOKED));
        }
        200..=299 => crate::hooks::taken_through(req, peer),
        _ => {}
    }
}

/// The wait after a first failure, in milliseconds (`--auth-delay`): the
/// hooks' count waits as the tokens' does.
pub(crate) fn delay_ms() -> u64 {
    DELAY_MS.load(Ordering::Relaxed)
}

/// The wait after the `n`th failure in a row, `base` after the first.
pub(crate) fn wait_after(base: u64, n: u32) -> Duration {
    wait(base, n)
}

/// A scoped token's write or call refused (403) for waking the statement
/// bound to writes `binding`, `why` the policy's reason
/// (`docs/design/named-statements.md`, *A binding's authority*): held for
/// the request's `unwoken` line, which [`http`] writes once the answer is,
/// outside the write lock it was refused under, and let go by [`request`]
/// as the next request begins. A token that checked out was refused what
/// it may cause, not its token: the line waits nothing and clears nothing
/// (`verified` was asked where the token was). Held only with `--audit`.
pub fn unwoken(binding: &str, why: &'static str) {
    if LOG.get().is_some() {
        UNWOKEN.with(|u| *u.borrow_mut() = Some((binding.to_string(), why)));
    }
}

/// A scoped writer's write a statement bound to it refused, the writer
/// told its status and `reason` alone (`access::told_bound`,
/// `docs/design/named-statements.md`, *Watching bindings*): its `bound`
/// line, which [`bound`] writes once the answer is, names the binding and
/// the engine's words for the operator. Held only with `--audit`.
pub fn told_bound() {
    if LOG.get().is_some() {
        BOUND.with(|b| b.set(b.get() | TOLD));
    }
}

/// A scoped token's call of `statement` that could not run, its caller told
/// so and no more (`access::told_call`): `e`, the engine's words, which name
/// the collections, the fields and the values the body met, held for the
/// request's line in the server's log, which [`http`] writes once the answer
/// is, outside the lock the call ran under. Nothing said why before: an app
/// whose `call since {from: 'last week'}` was refused asked whoever runs the
/// server, who had nothing to look at, where a webhook event refused for the
/// same is a line (`hooks::noted`).
#[cold]
pub fn not_run(statement: &str, e: &fennec_core::error::Error) {
    NOT_RUN.with(|n| *n.borrow_mut() = Some((statement.to_string(), e.to_string())));
    BOUND.with(|b| b.set(b.get() | UNRUN));
}

/// The request's line of a call that could not run ([`not_run`]): the
/// statement and why, under the request's id, which the caller has; on a
/// node, of which tenant, by the target, since a route cuts it off the path.
/// The words are a caller's too where they name a value it handed, so they
/// are written as one line and no longer than [`WORDS`].
#[cold]
#[inline(never)]
fn not_run_line(req: &crate::http::Request) {
    let Some((statement, why)) = NOT_RUN.with(|n| n.borrow_mut().take()) else {
        return;
    };
    let path = crate::http::percent_decode(req.target.split('?').next().unwrap_or(""));
    let mut segs = path.split('/').filter(|s| !s.is_empty());
    let tenant = (segs.next() == Some("t")).then(|| segs.next()).flatten();
    crate::log!(
        "{}statement `{statement}` could not run for a scoped token: {}",
        crate::calls::in_tenant(tenant),
        in_a_line(&why)
    );
}

/// The most characters of a refusal's words a line of the log holds: an
/// `invalid timestamp` names the whole text it was handed, a request's body.
const WORDS: usize = 1000;

/// `words` as a line of the log holds them: a control character written as
/// its escape -- a line break of a caller's began a line of its own, saying
/// what it liked -- and cut past [`WORDS`]. A hook's line holds an event's
/// refusal so too (`hooks::noted`), whose words whoever sent the event chose.
pub(crate) fn in_a_line(words: &str) -> String {
    let mut out = String::with_capacity(words.len().min(WORDS));
    for (n, c) in words.chars().enumerate() {
        match c {
            _ if n == WORDS => {
                out.push_str("...");
                break;
            }
            c if c.is_control() => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
    out
}

/// What the statements bound to the writes of the request this thread
/// serves did (`Database::take_runs`), held for its lines: where a binding
/// refused a scoped writer's write ([`told_bound`]), the binding and the
/// engine's words for its `bound` line ([`http`]); and the bound
/// statements it defined, replaced or dropped, with what each binds, for
/// its `schema` lines ([`statement`]). Held only with `--audit`, and let go
/// of by [`request`] as the next request begins.
pub(crate) fn bound(r: &fennec_core::engine::Runs) {
    if !on() {
        return;
    }
    let told = BOUND.with(|b| b.get()) & TOLD != 0;
    let refusal = (r.refusal.as_ref())
        .filter(|_| told)
        .map(|(n, e)| (n.clone(), e.to_string()));
    HELD_BOUND.with(|h| *h.borrow_mut() = (refusal, r.changed.clone()));
    BOUND.with(|b| b.set(b.get() | HELD));
}

/// A scheduled statement's last mark, or its `since`, found ahead of the
/// clock (`fennec_http::schedule`): one of the two readings was wrong, a
/// clock stepped back behind a run or a mark left by a clock that was
/// ahead. Its `clock` line names the database (`what`), the statement, the
/// mark and the clock, and whether the schedule waits for the clock to
/// pass the mark -- ahead by `named::AHEAD_MAX` at most -- or goes on from
/// the clock, the slots the wrong one ran early running again as they
/// come. Once a statement and mark, by its scheduler.
pub fn clock(what: &str, name: &str, mark: i64, now: i64, waits: bool) {
    if !on() {
        return;
    }
    let iso = fennec_core::time::format_iso;
    event(
        "clock",
        &[
            ("database", Field::Text(what)),
            ("statement", Field::Text(name)),
            ("mark", Field::Text(&iso(mark))),
            ("clock", Field::Text(&iso(now))),
            (
                "ahead_ms",
                Field::Int(mark.saturating_sub(now).max(0) as u64),
            ),
            ("waits", Field::Bool(waits)),
        ],
    );
}

/// What [`bound`] held for the request before, let go of: out of line, so
/// that the request every connection reads pays a `Cell`'s look alone.
#[cold]
#[inline(never)]
fn let_go_held() {
    HELD_BOUND.with(|h| *h.borrow_mut() = (None, Vec::new()));
}

/// The request's `bound` line, where a binding refused a scoped writer's
/// write ([`told_bound`]): the binding and the words the engine refused it
/// with -- which the writer was not told, and which name values the token
/// may not read -- as the engine noted them (`Runs::refusal`). Written once
/// the answer is, outside the write lock, whatever the status: MCP answers
/// its refusal inside a 200. A token that checked out was refused what its
/// write caused, not its token: the line waits nothing and clears nothing.
#[cold]
#[inline(never)]
fn bound_line(req: &crate::http::Request, path: &str, status: u16) {
    let Some((binding, words)) = HELD_BOUND.with(|h| h.borrow_mut().0.take()) else {
        return;
    };
    event(
        "bound",
        &[
            ("method", Field::Text(req.method.name())),
            ("path", Field::Text(path)),
            ("binding", Field::Text(&binding)),
            ("error", Field::Text(&words)),
            ("http_status", Field::Int(status as u64)),
        ],
    );
}

/// The header a node's answer to a forwarded request carries when a token
/// of it was verified ([`verified`]): the router, which holds no keys,
/// starts its client's count again on it alone -- `1` a token's, `jwt` a
/// JSON Web Token's ([`Kind`]). The router reads it only off a node's
/// answer, over its own connection to the node, and drops it from what it
/// sends on; a node writes it only on what the router forwarded
/// ([`ROUTER_HEADER`]'s mark), so a client never sees it. A router from
/// before takes any value for `1`.
pub const VERIFIED_HEADER: &str = "Fennec-Verified";

/// The header a node's 401 to a forwarded request carries, `jwt`, where it
/// refused the request as a JSON Web Token's ([`refused_as`]): the router
/// counts the refusal so, where it counted every one as a token's, and a
/// good JWT, starting the JWTs' count alone, left an app's users behind
/// one address waiting longer at each expiry. Read and dropped as
/// [`VERIFIED_HEADER`] is, off a 401 alone.
pub const REFUSED_HEADER: &str = "Fennec-Refused";

/// The header a router names a forwarded request's client in: its address
/// and the router's mark ([`router_mark`]), `<address> <mark>`. One header
/// and a mark of 16 bytes: the two headers it took at first, the mark's 32
/// bytes whole, added 2.5 us to the 22 a request through the router took
/// (`make shard-bench`, in turns), the node's header lines read one by one.
pub const ROUTER_HEADER: &str = "fennec-router";

/// What a router sends a node in [`ROUTER_HEADER`]: an HMAC of the node's
/// admin token, which the router holds for each node already. Behind the
/// router every request reaches a node from the router's address, so the
/// node's wait after a refusal keyed every client's refusals to that one
/// address -- four forged tokens in a row waited 101, 204, 402 and 803 ms
/// and a fifth client's expired token would have waited 1.6 s -- and any
/// good token from anyone started the attacker's count again. So the
/// router waits out a refusal itself, keyed by its client's address, and a
/// node waits none for a request carrying this mark: the client's address
/// is believed from no one else. Derived rather than the token itself, so
/// a mark seen on the wire reaches no `/_admin/`.
///
/// This mark is a router's whose listener is not loopback alone -- or
/// whose class is not known: a router from before sends it. One listening
/// on loopback alone sends [`router_mark_local`] in its place, which a
/// mark seen on the wire cannot be turned into without the admin token.
pub fn router_mark(admin_token: &str) -> String {
    let mac = crate::crypto::hmac_sha256(
        admin_token.as_bytes(),
        b"fennec-router: a request forwarded, the client named beside it",
    );
    crate::crypto::b64url_encode(&mac[..16])
}

/// The mark a router listening on loopback alone sends in place of
/// [`router_mark`], for a request no other router relayed and the global
/// entry named no client of: whoever sent it is on this machine. A node
/// that asks no token answers a marked request only so marked, or under
/// its own `--insecure` (`open_refusal`): behind a router listening past
/// loopback it ran every tenant's statements for anyone on the network,
/// the router asking a forward no token and the node taking the client's
/// own `Host`, `localhost`, for this machine's.
pub fn router_mark_local(admin_token: &str) -> String {
    let mac = crate::crypto::hmac_sha256(
        admin_token.as_bytes(),
        b"fennec-router: a request forwarded by a router listening on loopback alone, \
          the client named beside it",
    );
    crate::crypto::b64url_encode(&mac[..16])
}

/// The two marks a router may send a node ([`router_mark`],
/// [`router_mark_local`]), made once from the node's admin token.
#[derive(Debug)]
pub struct RouterMarks {
    pub past: String,
    pub local: String,
}

/// Both marks of the router whose node's admin token is `admin_token`.
pub fn router_marks(admin_token: &str) -> RouterMarks {
    RouterMarks {
        past: router_mark(admin_token),
        local: router_mark_local(admin_token),
    }
}

/// Whether `req` came through the router `mark` names, and from whom: a
/// router asks it of another's relay at each request. With no mark, or a
/// header that is not it, the request is the connection's own -- a client
/// sending the headers itself is believed in nothing.
pub fn request(req: &crate::http::Request, mark: Option<&str>) -> Option<IpAddr> {
    begin(req, mark, None)
}

/// [`request`] on a node, of a router's either mark ([`RouterMarks`]):
/// whether `req` came through its router, and from whom, and the class of
/// the router's listener ([`routed_past_loopback`]). The mark of one past
/// loopback is compared first, a deployment's; the other only where it is
/// not that one.
pub fn forwarded(req: &crate::http::Request, marks: Option<&RouterMarks>) -> Option<IpAddr> {
    begin(
        req,
        marks.map(|m| m.past.as_str()),
        marks.map(|m| m.local.as_str()),
    )
}

/// Whether the request this thread serves came through a router whose
/// listener is not loopback alone, by the mark it bore ([`forwarded`]).
#[inline]
pub fn routed_past_loopback() -> bool {
    ROUTED.with(|r| r.get()).is_some() && PAST.with(|p| p.get())
}

/// Whether something this router believes named the client of the request
/// this thread serves: another router relaying it under the mark of the
/// `--token` both hold ([`request`]), or the global entry ([`entry`]).
#[inline]
pub fn vouched() -> bool {
    ROUTED.with(|r| r.get()).is_some() || NAMED.with(|n| n.get()).is_some()
}

fn begin(req: &crate::http::Request, past: Option<&str>, local: Option<&str>) -> Option<IpAddr> {
    let mut from_past = true;
    let client = past.and_then(|past| {
        let (client, given) = req.header(ROUTER_HEADER)?.trim().rsplit_once(' ')?;
        if !crate::crypto::ct_eq(given.as_bytes(), past.as_bytes()) {
            let local = local?;
            if !crate::crypto::ct_eq(given.as_bytes(), local.as_bytes()) {
                return None;
            }
            from_past = false;
        }
        client.parse::<IpAddr>().ok()
    });
    ROUTED.with(|r| r.set(client));
    PAST.with(|p| p.set(from_past));
    // The request before on this connection named its client, and this
    // one names its own or none.
    NAMED.with(|n| n.set(None));
    // The request before on this connection -- the router's pool hands one
    // connection to many clients -- verified nothing of this one's.
    VERIFIED.with(|v| v.set(0));
    REFUSED_AS.with(|r| r.set(Kind::Token));
    REASON.with(|r| r.set(None));
    UNWOKEN.with(|u| u.borrow_mut().take());
    if BOUND.with(|b| b.replace(0)) & HELD != 0 {
        let_go_held();
    }
    client
}

/// The header the global entry (`integrations/cloudflare/entry`) names its
/// client in: `<address> <seconds> <mark>`, the address Cloudflare's
/// `CF-Connecting-IP`, the seconds the Unix time the entry made it at, the
/// mark 16 bytes of HMAC-SHA256 of `fennec-client <address> <seconds>` under
/// the entry's token, base64url. A router with that token
/// (`fennec-shard --entry-token`) believes the address ([`entry`]); every
/// router drops the header from what it forwards, so a node never sees a
/// client's own claim.
pub const CLIENT_HEADER: &str = "fennec-client";

/// How far a [`CLIENT_HEADER`]'s time may lie from this machine's clock,
/// either way, in seconds. The mark is bound to the address and the time,
/// so a header seen on the wire -- in a log, past a proxy -- names that one
/// address, and for a minute at most: replayed, it moves that address's
/// refusal count, never another's, and a mark of the token alone would
/// have named any address for good. Both ways, since the entry's clock and
/// the router's are two machines'.
pub const CLIENT_WITHIN_SECS: u64 = 60;

/// The key a router checks the entry's marks with: `--entry-token`, its
/// padded blocks hashed once ([`crate::crypto::HmacKey`]).
#[derive(Clone)]
pub struct EntryKey(crate::crypto::HmacKey);

impl EntryKey {
    pub fn new(token: &str) -> EntryKey {
        EntryKey(crate::crypto::HmacKey::new(token.as_bytes()))
    }

    /// The mark of `address` at `seconds`, as the entry makes it.
    pub fn mark(&self, address: &str, seconds: &str) -> [u8; 22] {
        let mac = self.0.mac(&[
            b"fennec-client ",
            address.as_bytes(),
            b" ",
            seconds.as_bytes(),
        ]);
        b64url_16(&mac[..16])
    }
}

/// Why a [`CLIENT_HEADER`] named no one: the request is then the
/// connection's, as it would be without the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unnamed {
    /// Its mark is not the entry's for its address and time -- another
    /// token, a client sending the header itself -- or it is not of the
    /// form at all.
    BadMark,
    /// Its mark is the entry's, made further than [`CLIENT_WITHIN_SECS`]
    /// from this clock: replayed, or one of the two clocks is off.
    Stale,
}

/// What a [`CLIENT_HEADER`] value says, checked under `key` at `now` (Unix
/// seconds): the mark first, in constant time, then the time, so a stale
/// header is one the entry did make.
pub fn check_client(value: &str, key: &EntryKey, now: u64) -> Result<IpAddr, Unnamed> {
    let mut parts = value.trim().split(' ');
    let (Some(address), Some(seconds), Some(mark), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Unnamed::BadMark);
    };
    if !crate::crypto::ct_eq(mark.as_bytes(), &key.mark(address, seconds)) {
        return Err(Unnamed::BadMark);
    }
    // Made by the entry from an integer and an address; anything else is
    // another maker's, believed in nothing.
    let (Ok(at), Ok(ip)) = (seconds.parse::<u64>(), address.parse::<IpAddr>()) else {
        return Err(Unnamed::BadMark);
    };
    if at.abs_diff(now) > CLIENT_WITHIN_SECS {
        return Err(Unnamed::Stale);
    }
    // The mark is over the text the entry was given; the address is the
    // one an IPv4 client is counted, logged and named onwards by.
    Ok(ip.to_canonical())
}

/// The client the global entry named for `req`, checked under `key`
/// ([`check_client`]) and taken for this request's in place of the
/// connection's peer ([`client_ip`]); `None` without the header, which
/// costs a request one look among its headers. A router asks it after
/// [`request`], and only for a request no other router relayed: a relayed
/// one's client is the relaying router's to name.
pub fn entry(req: &crate::http::Request, key: &EntryKey) -> Option<Result<IpAddr, Unnamed>> {
    let value = req.header(CLIENT_HEADER)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let named = check_client(value, key, now);
    if let Ok(ip) = named {
        NAMED.with(|n| n.set(Some(ip)));
    }
    Some(named)
}

/// The client the global entry named for the request this thread serves,
/// where it named one ([`entry`]).
#[inline]
pub fn named() -> Option<IpAddr> {
    NAMED.with(|n| n.get())
}

/// 16 bytes in base64url, unpadded: 22 characters, on the stack.
fn b64url_16(bytes: &[u8]) -> [u8; 22] {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = [0u8; 22];
    let mut o = 0;
    for chunk in bytes[..16].chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | ((*b as u32) << (16 - 8 * i)));
        for k in 0..chunk.len() + 1 {
            out[o] = A[((n >> (18 - 6 * k)) & 63) as usize];
            o += 1;
        }
    }
    out
}

/// The connection this thread serves.
pub fn connection(proto: &'static str, peer: Option<std::net::SocketAddr>) {
    WHO.with(|w| *w.borrow_mut() = Who { proto, peer });
}

/// The address the request this thread serves comes from: the client a
/// router forwarded it for, the client the global entry named, or the
/// connection's peer.
pub fn client_ip() -> Option<IpAddr> {
    ROUTED
        .with(|r| r.get())
        .or_else(named)
        .or_else(|| WHO.with(|w| w.borrow().peer.map(|p| p.ip())))
}

/// A value of an event's line.
pub enum Field<'a> {
    Text(&'a str),
    Int(u64),
    Bool(bool),
    /// Written with three decimals: a duration in milliseconds.
    Num(f64),
    /// Two integers, `[a,b]`: a named statement's version, `[history,
    /// change]`, as `statements` answers it.
    Pair(u64, u64),
    /// JSON the caller wrote, every string in it escaped
    /// (`json::escape_into`): the slow line's `bound`, a list of lists.
    Json(&'a str),
}

/// How much an event matters, as the line's `level` says it: what a log
/// collector takes for its status (Datadog's `level`, Elastic's
/// `log.level`) without a rule of its own.
#[derive(Clone, Copy)]
pub enum Level {
    Info,
    Warn,
}

/// Writes an event, with when, over what, from where and as whom.
pub fn event(name: &str, fields: &[(&str, Field)]) {
    let Some(log) = LOG.get() else {
        return;
    };
    let level = match name {
        "refused" | "quota" | "unwoken" | "clock" => Level::Warn,
        _ => Level::Info,
    };
    let line = line(name, level, fields);
    let mut f = log.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = f.write_all(line.as_bytes()) {
        crate::log!("audit log: {e}");
    }
}

/// An event's JSON line, its newline included: when, what, how much it
/// matters, over what, from where, the request's id, then `fields`. The
/// slow-statement log writes its lines with it too, so that one parser
/// reads both.
pub fn line(name: &str, level: Level, fields: &[(&str, Field)]) -> String {
    let at = fennec_core::time::now_ms().map_or_else(|_| "?".into(), fennec_core::time::format_iso);
    let mut line = String::with_capacity(192);
    let text = |line: &mut String, k: &str, v: &str| {
        line.push_str(",\"");
        line.push_str(k);
        line.push_str("\":");
        fennec_core::json::escape_into(line, v);
    };
    line.push_str("{\"at\":");
    fennec_core::json::escape_into(&mut line, &at);
    text(&mut line, "event", name);
    let level = match level {
        Level::Info => "info",
        Level::Warn => "warn",
    };
    text(&mut line, "level", level);
    WHO.with(|w| {
        let w = w.borrow();
        if !w.proto.is_empty() {
            text(&mut line, "proto", w.proto);
        }
        match (ROUTED.with(|r| r.get()).or_else(named), w.peer) {
            // The client the router forwarded for, and the router; or the
            // client the global entry named, and the entry.
            (Some(client), router) => {
                text(&mut line, "peer", &client.to_string());
                if let Some(r) = router {
                    text(&mut line, "via", &r.to_string());
                }
            }
            (None, Some(p)) => text(&mut line, "peer", &p.to_string()),
            (None, None) => {}
        }
    });
    crate::request_id::with(|id| {
        if !id.is_empty() {
            text(&mut line, "request_id", id);
        }
    });
    for (k, v) in fields {
        match v {
            Field::Text(t) => text(&mut line, k, t),
            Field::Int(n) => {
                line.push_str(&format!(",\"{k}\":{n}"));
            }
            Field::Bool(b) => {
                line.push_str(&format!(",\"{k}\":{b}"));
            }
            Field::Num(n) => {
                line.push_str(&format!(",\"{k}\":{n:.3}"));
            }
            Field::Pair(a, b) => {
                line.push_str(&format!(",\"{k}\":[{a},{b}]"));
            }
            Field::Json(j) => {
                line.push_str(&format!(",\"{k}\":{j}"));
            }
        }
    }
    line.push_str("}\n");
    line
}

/// Requests refused for their token (401), counted whether or not a log
/// is written: `fennec_refused_total`.
pub fn refused() -> u64 {
    REFUSED.load(Ordering::Relaxed)
}

static REFUSED: AtomicU64 = AtomicU64::new(0);

/// The statements of `text` counted as `shape` (`statements::record`): an
/// event, by its own shape, for each that changes the schema.
///
/// Each statement as the parser reads one (`fennec_ql::spans`): a
/// definition's `begin ... end` holds `;`s of its own, and split on `;` it
/// was logged as far as its first. Shaped as far as a definition's longest
/// text (`named::MAX_TEXT`), past the 1 000 bytes a count keeps, so one is
/// logged whole. A text the parser refuses is split on `;`, as it came.
pub fn statement(tenant: Option<&str>, text: &str, shape: &str, failed: bool) {
    if !on() {
        return;
    }
    // Most requests change no schema, and ask nothing more.
    if shape.split(';').any(changes_schema) {
        schema_events(tenant, text, shape, failed);
    }
}

/// [`statement`]'s events, out of line: a schema change is rare, and the
/// path every statement takes stays as short as it was.
#[cold]
#[inline(never)]
fn schema_events(tenant: Option<&str>, text: &str, shape: &str, failed: bool) {
    // The bound statements the request defined or dropped ([`bound`]).
    let changed = match BOUND.with(|b| b.get()) & HELD {
        0 => Vec::new(),
        _ => HELD_BOUND.with(|h| h.borrow().1.clone()),
    };
    // Each by its shape, and a scheduled statement defined or replaced by
    // its schedule as well, whose texts -- the cron expression, the zone --
    // the shape made parameters: the clause as written ([`schedule_of`]),
    // which holds no row's value.
    let mut each: Vec<(String, Option<&str>)> = Vec::new();
    match fennec_ql::spans(text) {
        Ok(spans) => {
            for (from, to) in spans {
                let s = text.get(from..to).unwrap_or_default();
                let s = s.trim_end_matches(|c: char| c == ';' || c.is_ascii_whitespace());
                if changes_schema(s) {
                    let mut one = String::new();
                    crate::statements::shape_to(s, &mut one, fennec_core::named::MAX_TEXT);
                    let schedule = statement_named(&one).and_then(|_| schedule_of(s));
                    each.push((one, schedule));
                }
            }
        }
        Err(_) => each.extend(
            shape
                .split(';')
                .filter(|o| changes_schema(o))
                .map(|o| (o.to_string(), None)),
        ),
    }
    for (one, schedule) in &each {
        let mut fields = vec![("statement", Field::Text(one.trim_ascii()))];
        if let Some(t) = tenant {
            fields.push(("tenant", Field::Text(t)));
        }
        fields.push(("failed", Field::Bool(failed)));
        // A bound statement defined, replaced or dropped names what it
        // binds -- which a drop's text does not say -- as the engine noted
        // it (`Runs::changed`).
        let bound =
            statement_named(one).and_then(|n| changed.iter().rev().find(|(name, ..)| name == n));
        // A webhook consumer names its hook, noted with no event: a drop's
        // text says nothing of it.
        let hook = bound.filter(|(_, _, e)| *e == 0);
        let bound = bound.filter(|(_, _, e)| *e != 0);
        let events = bound.map(|(_, _, e)| fennec_core::named::Binding::events_named(*e));
        if let (Some((_, c, _)), Some(e)) = (bound, &events) {
            fields.push(("bound_collection", Field::Text(c)));
            fields.push(("bound_events", Field::Text(e)));
        }
        if let Some((_, h, _)) = hook {
            fields.push(("hook", Field::Text(h)));
        }
        if let Some(sched) = schedule {
            fields.push(("schedule", Field::Text(sched)));
        }
        event("schema", &fields);
    }
}

/// The schedule clause of `create [or replace] statement <name>`'s text,
/// as written: `every <interval>` or `at '<cron>'`, and `in '<zone>'`
/// after it, up to the clause after it -- `None` for any other text. Read
/// as the listings read it (`named::schedule_text`), so the line and
/// `statements` name a schedule alike: the definition read again and its
/// schedule written out by its meaning cost the server 3 KB for a log
/// line.
fn schedule_of(s: &str) -> Option<&str> {
    fennec_core::named::schedule_text(s)
}

/// The statement a `create [or replace] statement` or a `drop statement
/// [if exists]` names, from its shape.
fn statement_named(shape: &str) -> Option<&str> {
    let mut words = shape.split_ascii_whitespace();
    let first = words.next()?;
    if !first.eq_ignore_ascii_case("create") && !first.eq_ignore_ascii_case("drop") {
        return None;
    }
    let mut word = words.next()?;
    if word.eq_ignore_ascii_case("or") {
        words.next()?;
        word = words.next()?;
    }
    if !word.eq_ignore_ascii_case("statement") {
        return None;
    }
    let mut name = words.next()?;
    if name.eq_ignore_ascii_case("if") {
        words.next()?;
        name = words.next()?;
    }
    Some(name.split('(').next().unwrap_or(name))
}

/// Whether a statement, or its shape, starts with a word changing the
/// schema.
fn changes_schema(one: &str) -> bool {
    let word = one
        .trim_ascii_start()
        .split(|c: char| c.is_ascii_whitespace())
        .next()
        .unwrap_or("");
    ["create", "drop", "alter", "compact"]
        .iter()
        .any(|w| word.eq_ignore_ascii_case(w))
}

/// An HTTP request answered with `status`: refused for its token (401), it
/// waits and is logged; one an admin route answered ([`admin_route`]) that
/// changes a node's tenants or a router's placement is logged. Nothing
/// here starts a count again: the status says nothing of whether a token
/// was verified, and only [`verified`] does.
pub fn http(req: &crate::http::Request, status: u16, peer: Option<std::net::SocketAddr>) {
    use crate::http::Method;
    let ip = peer.map(|p| p.ip());
    let path = req.target.split('?').next().unwrap_or("");
    // The request's own marks let go of here, its line written: a server
    // with no router's mark starts no request's flags again (`begin`), and
    // one request's route would be the next's on the connection.
    let flags = BOUND.with(|b| b.replace(b.get() & !(HOOKED | ADMIN | UNRUN)));
    if status == 401 && flags & HOOKED != 0 {
        hook_line(req, named().or(ip));
        return;
    }
    if status == 401 {
        REFUSED.fetch_add(1, Ordering::Relaxed);
        let mut fields = vec![
            ("method", Field::Text(req.method.name())),
            ("path", Field::Text(path)),
        ];
        if let Some(why) = REASON.with(|r| r.take()) {
            fields.push(("reason", Field::Text(why)));
        }
        event("refused", &fields);
        // Forwarded by the router, which waits it out by the client's
        // address: counted here, by the router's, it would hold every
        // client of the router to one count. Sent by the global entry, by
        // the client it named: by its own, every client behind the entry
        // would be Cloudflare's address. Counted as the kind it was refused
        // as, which the next request starts from a token's again.
        let kind = REFUSED_AS.with(|r| r.replace(Kind::Token));
        if ROUTED.with(|r| r.get()).is_none() {
            std::thread::sleep(failed_as(named().or(ip), kind));
        }
        return;
    }
    // MCP answers a tool's refusal inside a 200, so the line is written
    // whatever the status, beside it.
    if let Some((binding, why)) = UNWOKEN.with(|u| u.borrow_mut().take()) {
        event(
            "unwoken",
            &[
                ("method", Field::Text(req.method.name())),
                ("path", Field::Text(path)),
                ("binding", Field::Text(&binding)),
                ("reason", Field::Text(why)),
                ("http_status", Field::Int(status as u64)),
            ],
        );
    }
    // Each lets go of what it held, so the one not held writes nothing.
    if flags & (HELD | UNRUN) != 0 {
        not_run_line(req);
        bound_line(req, path, status);
    }
    // The route that answered judges, not the target's text: the routers
    // read the path's decoded segments, empty ones skipped. A tenant's read
    // for a router's query across tenants took its mark back
    // ([`admin_read`]); the router's own `POST /_shard/query` is the line,
    // its request id the one every node's read carries.
    if flags & ADMIN != 0
        && on()
        && !matches!(req.method, Method::Get | Method::Head | Method::Options)
    {
        event(
            "admin",
            &[
                ("method", Field::Text(req.method.name())),
                ("path", Field::Text(path)),
                // Not `status`, which a log collector takes for the line's
                // level: Datadog's reads `status` first, and a 200 is none.
                ("http_status", Field::Int(status as u64)),
            ],
        );
    }
}

/// A request refused for where it comes from before any route was chosen
/// -- a server asking no token answers only under this machine's name and
/// to its own origin (fennec-http's `open_refusal`, a token-less router's
/// twin) -- its `refused` line, `why` as its 403 says it, `http_status`
/// telling it from a token's 401. No route answered it, so it is no
/// `admin` line, whatever its path; a rebound page's write at `/_admin/`
/// is one such. No wait and no `fennec_refused_total`: nothing in it is a
/// credential to guess, and the count is of tokens refused.
#[cold]
pub fn refused_foreign(req: &crate::http::Request, why: &str) {
    if !on() {
        return;
    }
    let path = req.target.split('?').next().unwrap_or("");
    event(
        "refused",
        &[
            ("method", Field::Text(req.method.name())),
            ("path", Field::Text(path)),
            ("reason", Field::Text(why)),
            ("http_status", Field::Int(403)),
        ],
    );
}

/// A webhook event's 401 ([`hook_refused`]): its `refused` line, naming
/// the check, and its wait by the hooks' count -- no token's, and no
/// `fennec_refused_total`, which counts tokens refused; the hooks' own
/// family counts it. Its path is the hook's, decoded, where the path names
/// a hook's name, else `/_hooks/` alone: never a forger's 64 KiB.
/// Behind a router, the router waits it out.
#[cold]
fn hook_line(req: &crate::http::Request, ip: Option<IpAddr>) {
    let name = crate::hooks::named(req);
    let path = name.map_or("/_hooks/", |_| req.path.as_str());
    let mut fields = vec![
        ("method", Field::Text(req.method.name())),
        ("path", Field::Text(path)),
    ];
    if let Some(why) = REASON.with(|r| r.take()) {
        fields.push(("reason", Field::Text(why)));
    }
    event("refused", &fields);
    if ROUTED.with(|r| r.get()).is_none() {
        std::thread::sleep(crate::hooks::failed(ip, name));
    }
}

/// Refusals counted, by the address and a second key: a token's are its
/// [`Kind`]'s, a hook's its name's digest (`hooks::failed`), in a table of
/// their own of this type -- one copy of the map's code for both.
pub(crate) type Failures = HashMap<(IpAddr, u64), (u32, Instant)>;

/// The second key of a token's count: an address has one a [`Kind`].
#[cfg(test)]
const TOKENS: u64 = Kind::Token as u64;

/// The address a refusal is counted by, a token's and a hook's event's
/// alike: an IPv4 address mapped into IPv6 as itself, an IPv6 address by
/// its /64. A router listening on `[::]` sees a client reaching it over
/// IPv4 as `::ffff:a.b.c.d`, and the global entry names the same client
/// `a.b.c.d`: kept apart, one client had two counts, and its good token
/// through the entry cleared only one of them. A /64 is the least a
/// network is given -- the prefix SLAAC hands a link's hosts their
/// addresses from, a provider a customer one or more -- and every one of
/// its 2^64 addresses is theirs to send from: counted by the whole address,
/// a client guessing tokens started each new one at the first wait. Hosts
/// sharing a /64 share its count, as those behind a NAT share an IPv4's.
pub(crate) fn counted_ip(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

/// The key a count of refused credentials of `kind` is kept by
/// ([`counted_ip`]).
fn counted_as(ip: IpAddr, kind: Kind) -> (IpAddr, u64) {
    (counted_ip(ip), kind as u64)
}

/// The tokens' counts, and the order they were refused in.
#[derive(Default)]
struct Table {
    counts: Failures,
    /// Each refusal's key and time, the oldest first. A key refused again,
    /// or cleared, leaves its places before behind, passed over as they
    /// come to the front -- their time no longer its count's -- so the first
    /// place still its count's is the count refused longest ago, the one a
    /// full table lets go. A place is pushed once and taken once, and those
    /// passed over go once they are more than half as many as the counts
    /// ([`Table::kept`]): a refusal costs the same however full the table
    /// is, where a scan for the oldest was a pass over 10 000 counts for
    /// each new address, under the lock every verified token takes while any
    /// count is held.
    order: VecDeque<((IpAddr, u64), Instant)>,
}

impl Table {
    /// `key`'s count raised at `now`, the count refused longest ago let go
    /// first where `key` is new to a full table.
    fn count(&mut self, key: (IpAddr, u64), now: Instant) -> u32 {
        let last = |counts: &Failures, k: &(IpAddr, u64), at: Instant| {
            counts.get(k).is_some_and(|&(_, latest)| latest == at)
        };
        if self.counts.len() >= ADDRESSES && !self.counts.contains_key(&key) {
            while let Some((oldest, at)) = self.order.pop_front() {
                if last(&self.counts, &oldest, at) {
                    self.counts.remove(&oldest);
                    break;
                }
            }
        }
        let e = self.counts.entry(key).or_insert((0, now));
        if now.duration_since(e.1) > WINDOW {
            e.0 = 0;
        }
        e.0 = e.0.saturating_add(1);
        e.1 = now;
        let n = e.0;
        self.order.push_back((key, now));
        if self.order.len() > self.kept() {
            let counts = &self.counts;
            self.order.retain(|(k, at)| last(counts, k, *at));
        }
        n
    }

    /// The places [`Table::order`] holds at most before those passed over
    /// go: half as many again as the counts, each sweep then taking a third
    /// of them or more, three places looked at a refusal on the whole. At
    /// twice the counts the queue's buffer reached 32 768 places of 48 bytes
    /// beside a full table's 10 000 counts; at this, 16 384.
    fn kept(&self) -> usize {
        self.counts.len() + self.counts.len() / 2 + 1
    }
}

fn failures() -> &'static Mutex<Table> {
    static F: OnceLock<Mutex<Table>> = OnceLock::new();
    F.get_or_init(Default::default)
}

/// How long to wait before answering a refusal of a token to `peer`, the
/// failure counted.
pub fn failed(peer: Option<IpAddr>) -> Duration {
    failed_as(peer, Kind::Token)
}

/// [`failed`], the refused credential of `kind`.
pub fn failed_as(peer: Option<IpAddr>, kind: Kind) -> Duration {
    let base = DELAY_MS.load(Ordering::Relaxed);
    let Some(key) = peer.filter(|_| base > 0).map(|ip| counted_as(ip, kind)) else {
        return Duration::ZERO;
    };
    let mut table = failures().lock().unwrap_or_else(|e| e.into_inner());
    // Read under the lock, so the places are in the order of their times.
    let n = table.count(key, Instant::now());
    FAILING.store(table.counts.len() as u64, Ordering::Relaxed);
    wait(base, n)
}

/// What a refusal to `peer` would wait now, nothing counted. A test holds
/// the wait to this, and a request's time only from below: the sleep is
/// the system's to stretch. macOS gives the timers of a process whose QoS
/// it clamps a leeway of hundreds of milliseconds -- under `taskpolicy -c
/// background` a 50 ms wait slept 229 to 257 -- and a CI runner's refusal
/// of a 50 ms wait took 256.6 ms, which a bound of 200 read as the count
/// of another address.
///
/// Of the longest of the address's counts, a [`Kind`] each: a test reads
/// the count it moved without naming its kind.
pub fn would_wait(peer: Option<IpAddr>) -> Duration {
    let base = DELAY_MS.load(Ordering::Relaxed);
    let Some(ip) = peer.filter(|_| base > 0) else {
        return Duration::ZERO;
    };
    let table = failures().lock().unwrap_or_else(|e| e.into_inner());
    let before = KINDS
        .iter()
        .filter_map(|&kind| match table.counts.get(&counted_as(ip, kind)) {
            Some(&(n, at)) if at.elapsed() <= WINDOW => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    wait(base, before.saturating_add(1))
}

/// The wait after the `n`th failure in a row, `base` after the first.
fn wait(base: u64, n: u32) -> Duration {
    let doubled = base.saturating_mul(1u64 << (n - 1).min(16));
    Duration::from_millis(doubled).min(MOST)
}

/// A token the request this thread serves carries was verified good: the
/// server's token or a JWT (`authenticate`), the admin token, a
/// replication token, a scrape's token, a router's own `--token` -- each
/// where it is compared, never inferred from an answer. Its address's count
/// starts again ([`succeeded`]) -- the client's the global entry named,
/// where it named one ([`entry`]), never the entry's own; on a node the
/// router forwarded to, which counts nothing of the client's, the answer
/// tells the router instead ([`VERIFIED_HEADER`]), and the router calls
/// this for its client.
///
/// An address with no count takes no lock: one relaxed load, and a
/// thread-local's where the request came through the router.
///
/// A token's count alone ([`Kind::Token`]): a JWT verified starts the
/// JWTs' ([`verified_jwt`]).
pub fn verified() {
    verified_as(Kind::Token)
}

/// [`verified`] of a JSON Web Token: the count of refused JWTs starts
/// again, never a token's, so a scoped token's holder guessing the
/// server's or the admin's token waits its doubled waits, however many of
/// its own requests it sends between its guesses.
pub fn verified_jwt() {
    verified_as(Kind::Jwt)
}

/// A credential of `kind` was verified: its count starts again, here or
/// at the router that forwarded the request.
pub fn verified_as(kind: Kind) {
    if ROUTED.with(|r| r.get()).is_some() {
        let bit = match kind {
            Kind::Token => VERIFIED_TOKEN,
            Kind::Jwt => VERIFIED_JWT,
        };
        VERIFIED.with(|v| v.set((v.get() | bit) & !REFUSED_JWT));
        return;
    }
    if FAILING.load(Ordering::Relaxed) > 0 {
        succeeded_as(
            named().or_else(|| WHO.with(|w| w.borrow().peer).map(|p| p.ip())),
            kind,
        );
    }
}

/// The [`VERIFIED_HEADER`] line, onto an answer's `head`, where a token of
/// the forwarded request it answers was verified, and the
/// [`REFUSED_HEADER`] line where it was refused as a JWT's; taken, so the
/// next request on the connection starts without them.
pub fn push_verified(head: &mut String) {
    let told = VERIFIED.with(|v| v.replace(0));
    if told == 0 {
        return;
    }
    if told & VERIFIED_TOKEN != 0 {
        head.push_str(VERIFIED_HEADER);
        head.push_str(": 1\r\n");
    } else if told & VERIFIED_JWT != 0 {
        head.push_str(VERIFIED_HEADER);
        head.push_str(": jwt\r\n");
    } else if told & REFUSED_JWT != 0 {
        head.push_str(REFUSED_HEADER);
        head.push_str(": jwt\r\n");
    }
}

/// `peer`'s counts start again, of every kind: a test's start from
/// nothing.
pub fn succeeded(peer: Option<IpAddr>) {
    for kind in KINDS {
        succeeded_as(peer, kind);
    }
}

/// A credential of `kind` from `peer` was verified: its count starts
/// again, and no other.
pub fn succeeded_as(peer: Option<IpAddr>, kind: Kind) {
    if let Some(ip) = peer.filter(|_| FAILING.load(Ordering::Relaxed) > 0) {
        let key = counted_as(ip, kind);
        let mut table = failures().lock().unwrap_or_else(|e| e.into_inner());
        table.counts.remove(&key);
        FAILING.store(table.counts.len() as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The schedule clause as written, its zone with it, and nothing of
    /// the body or the clauses after it.
    #[test]
    fn a_schedule_is_named_as_written() {
        for (text, clause) in [
            (
                "create statement a every 15m as del t where n = 1",
                Some("every 15m"),
            ),
            (
                "CREATE OR REPLACE STATEMENT a EVERY 1 h IN 'Europe/Berlin' comment 'x' as del t",
                Some("EVERY 1 h IN 'Europe/Berlin'"),
            ),
            (
                "create statement a every 1d scans as del t",
                Some("every 1d"),
            ),
            (
                "create statement a at '0 3 * * 1-5'\n  in '+03:00'\nas del t where s = 'in'",
                Some("at '0 3 * * 1-5'\n  in '+03:00'"),
            ),
            ("create statement a at 'it''s' as del t", Some("at 'it''s'")),
            ("create statement a every 1h", Some("every 1h")),
            ("create statement a() as get t count", None),
            ("create statement a after del t as del u where id = 1", None),
            ("drop statement a", None),
        ] {
            assert_eq!(schedule_of(text), clause, "{text}");
        }
    }

    #[test]
    fn the_wait_doubles_to_its_ceiling_and_a_success_forgives() {
        let ip: Option<IpAddr> = Some("203.0.113.9".parse().unwrap());
        assert_eq!(would_wait(ip).as_millis(), 100);
        let waits: Vec<u128> = (0..8).map(|_| failed(ip).as_millis()).collect();
        assert_eq!(waits, [100, 200, 400, 800, 1600, 3200, 5000, 5000]);
        assert_eq!(would_wait(ip).as_millis(), 5000);
        succeeded(ip);
        // Asked, the next wait is told and nothing is counted.
        assert_eq!(would_wait(ip).as_millis(), 100);
        assert_eq!(would_wait(ip).as_millis(), 100);
        assert_eq!(failed(ip).as_millis(), 100);
        assert_eq!(would_wait(ip).as_millis(), 200);
        // Another address has a count of its own; no address waits none.
        assert_eq!(
            failed(Some("203.0.113.10".parse().unwrap())).as_millis(),
            100
        );
        assert_eq!(failed(None), Duration::ZERO);
    }

    /// The marks the entry makes (`clientMark` in entry.js, here worked out
    /// by Python's `hmac` under the entry tests' secret) are the ones a
    /// router checks, an IPv6 address among them; any other mark, form or
    /// time names no one.
    #[test]
    fn a_client_is_named_by_the_entrys_mark_alone_and_for_a_minute() {
        let key = EntryKey::new("entry-secret");
        let at = 1_800_000_000;
        let v4 = "203.0.113.7 1800000000 PZMHrGWzO9MIfpmNJNYSwg";
        let v6 = "2001:db8::7 1800000000 _m-TpM661bkvqasIAbM1cg";
        assert_eq!(
            check_client(v4, &key, at),
            Ok("203.0.113.7".parse().unwrap())
        );
        assert_eq!(
            check_client(v6, &key, at),
            Ok("2001:db8::7".parse().unwrap())
        );
        // Within a minute either way of this clock, and no further.
        for now in [at - 60, at + 60] {
            assert!(check_client(v4, &key, now).is_ok(), "{now}");
        }
        for now in [at - 61, at + 61, 0] {
            assert_eq!(check_client(v4, &key, now), Err(Unnamed::Stale), "{now}");
        }
        // The mark is the address's and the time's: either moved, or another
        // token, and it names no one.
        let bad = [
            "203.0.113.8 1800000000 PZMHrGWzO9MIfpmNJNYSwg",
            "203.0.113.7 1800000001 PZMHrGWzO9MIfpmNJNYSwg",
            "203.0.113.7 1800000000 PZMHrGWzO9MIfpmNJNYSwh",
            "203.0.113.7 1800000000 PZMHrGWzO9MIfpmNJNYSw",
            "203.0.113.7 1800000000",
            "203.0.113.7 1800000000 PZMHrGWzO9MIfpmNJNYSwg extra",
            "203.0.113.7",
            "",
        ];
        for value in bad {
            assert_eq!(
                check_client(value, &key, at),
                Err(Unnamed::BadMark),
                "{value}"
            );
        }
        assert_eq!(
            check_client(v4, &EntryKey::new("another"), at),
            Err(Unnamed::BadMark)
        );
        // Marked, but no address and no time: another maker's.
        let odd = |address: &str, seconds: &str| {
            let mark = key.mark(address, seconds);
            let mark = std::str::from_utf8(&mark).unwrap().to_string();
            check_client(&format!("{address} {seconds} {mark}"), &key, at)
        };
        assert_eq!(odd("example.com", "1800000000"), Err(Unnamed::BadMark));
        assert_eq!(odd("203.0.113.7", "soon"), Err(Unnamed::BadMark));
        assert_eq!(
            odd("203.0.113.7", "1800000000"),
            Ok("203.0.113.7".parse().unwrap())
        );
    }

    /// The client the entry named stands in for the connection's peer for
    /// that request alone: in an event's line and the slow statement's,
    /// which `line` writes alike, the entry beside it as `via`; the next
    /// request on the connection, naming none, is the connection's again.
    #[test]
    fn the_named_client_is_a_lines_peer_for_its_request_alone() {
        let key = EntryKey::new("entry-secret");
        let cloudflare: std::net::SocketAddr = "172.64.0.9:4410".parse().unwrap();
        connection("http", Some(cloudflare));
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .to_string();
        let mark = key.mark("203.0.113.7", &at);
        let value = format!("203.0.113.7 {at} {}", std::str::from_utf8(&mark).unwrap());
        let req = |headers: Vec<(String, String)>| crate::http::Request {
            method: crate::http::Method::Get,
            target: "/t/acme/notes".into(),
            path: "/t/acme/notes".into(),
            query: Vec::new(),
            headers,
            body: Vec::new(),
            keep_alive: true,
        };
        let named_req = req(vec![(CLIENT_HEADER.into(), value)]);
        assert_eq!(request(&named_req, None), None);
        assert_eq!(
            entry(&named_req, &key),
            Some(Ok("203.0.113.7".parse().unwrap()))
        );
        assert_eq!(client_ip(), Some("203.0.113.7".parse().unwrap()));
        let slow = line("slow", Level::Warn, &[("duration_ms", Field::Num(12.5))]);
        assert!(
            slow.contains(r#""peer":"203.0.113.7","via":"172.64.0.9:4410""#),
            "{slow}"
        );

        let next = req(Vec::new());
        assert_eq!(request(&next, None), None);
        assert_eq!(entry(&next, &key), None);
        assert_eq!(client_ip(), Some(cloudflare.ip()));
        let slow = line("slow", Level::Warn, &[]);
        assert!(slow.contains(r#""peer":"172.64.0.9:4410""#), "{slow}");
        assert!(!slow.contains("via"), "{slow}");
    }

    /// An IPv4 client is one count whether a dual-stack listener saw it as
    /// `::ffff:a.b.c.d` or the entry named it `a.b.c.d`, and a name the
    /// entry gave in the mapped form is the address itself.
    #[test]
    fn an_ipv4_address_mapped_into_ipv6_is_counted_as_itself() {
        let v4: Option<IpAddr> = Some("198.51.100.77".parse().unwrap());
        let mapped: Option<IpAddr> = Some("::ffff:198.51.100.77".parse().unwrap());
        succeeded(v4);
        assert_eq!(failed(mapped).as_millis(), 100);
        assert_eq!(would_wait(v4).as_millis(), 200);
        assert_eq!(failed(v4).as_millis(), 200);
        assert_eq!(would_wait(mapped).as_millis(), 400);
        succeeded(mapped);
        assert_eq!(would_wait(v4).as_millis(), 100);
        // A real IPv6 address is its /64's, apart from every IPv4 one.
        let v6: Option<IpAddr> = Some("2001:db8::77".parse().unwrap());
        assert_eq!(failed(v6).as_millis(), 100);
        assert_eq!(would_wait(v4).as_millis(), 100);
        succeeded(v6);

        let key = EntryKey::new("entry-secret");
        let mark = key.mark("::ffff:198.51.100.77", "1800000000");
        let value = format!(
            "::ffff:198.51.100.77 1800000000 {}",
            std::str::from_utf8(&mark).unwrap()
        );
        let plain: IpAddr = "198.51.100.77".parse().unwrap();
        assert_eq!(check_client(&value, &key, 1_800_000_000), Ok(plain));
    }

    /// The key keeps an IPv6 address's first 64 bits, and an IPv4 address
    /// whole, mapped into IPv6 or not.
    #[test]
    fn an_ipv6_address_is_counted_by_its_64() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for (given, counted) in [
            ("2001:db8:1:2:3:4:5:6", "2001:db8:1:2::"),
            ("2001:db8:1:2:ffff:ffff:ffff:ffff", "2001:db8:1:2::"),
            ("2001:db8:1:3::1", "2001:db8:1:3::"),
            ("fe80::1", "fe80::"),
            ("::1", "::"),
            ("::ffff:198.51.100.7", "198.51.100.7"),
            ("198.51.100.7", "198.51.100.7"),
        ] {
            assert_eq!(counted_ip(ip(given)), ip(counted), "{given}");
        }
    }

    /// A key new to a full table lets go of the count refused longest ago,
    /// and that one alone: a count refused again since stays, wherever its
    /// first refusal stands in the order. The places are never more than
    /// half as many again as the counts, however often one key is refused.
    #[test]
    fn a_full_table_lets_its_oldest_count_go() {
        let key = |i: u32| (IpAddr::V4(i.into()), TOKENS);
        let start = Instant::now();
        let at = |i: u32| start + Duration::from_micros(i.into());
        let mut t = Table::default();
        let n = ADDRESSES as u32;
        for i in 0..n {
            assert_eq!(t.count(key(i), at(i)), 1);
        }
        // The first refused again: the second is the oldest now.
        assert_eq!(t.count(key(0), at(n)), 2);
        assert_eq!(t.count(key(n), at(n + 1)), 1);
        assert_eq!(t.counts.len(), ADDRESSES);
        assert!(!t.counts.contains_key(&key(1)), "the oldest went");
        assert_eq!(t.counts[&key(0)].0, 2, "a count refused since stays");
        assert!(t.counts.contains_key(&key(2)));
        // One more lets the next go, and no other.
        assert_eq!(t.count(key(n + 1), at(n + 2)), 1);
        assert!(!t.counts.contains_key(&key(2)));
        assert!(t.counts.contains_key(&key(3)));
        for i in 0..5 * n {
            t.count(key(0), at(n + 3 + i));
            assert!(t.order.len() <= t.kept(), "{}", t.order.len());
        }
        assert!(t.order.capacity() <= 16_384, "{}", t.order.capacity());
        assert_eq!(t.counts.len(), ADDRESSES);
        assert_eq!(t.counts[&key(0)].0, 2 + 5 * n);
    }

    #[test]
    fn the_mark_is_hmac_sha256s_first_sixteen_bytes_in_base64url() {
        let key = EntryKey::new("k");
        let mac = crate::crypto::hmac_sha256(b"k", b"fennec-client 198.51.100.1 42");
        let text = crate::crypto::b64url_encode(&mac[..16]);
        assert_eq!(
            std::str::from_utf8(&key.mark("198.51.100.1", "42")).unwrap(),
            text
        );
        // Every byte value, through the encoder on the stack.
        for b in 0..=255u8 {
            let bytes = [b; 16];
            assert_eq!(
                std::str::from_utf8(&b64url_16(&bytes)).unwrap(),
                crate::crypto::b64url_encode(&bytes)
            );
        }
    }
}
