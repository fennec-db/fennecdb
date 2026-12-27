//! MCP, the Model Context Protocol: fennecdb as the search and memory tool
//! an agent calls -- Claude Code, Cursor, Claude Desktop, an agent
//! framework -- rather than a retrieval pipeline fixed ahead of time.
//!
//! The revision implemented is **2026-07-28**
//! (<https://modelcontextprotocol.io/specification/2026-07-28>), which is
//! stateless: every request names its revision and the client's
//! capabilities in `_meta`, there is no handshake and no session, and
//! `server/discover` says what is here. Beside it the handshake revisions
//! clients still speak -- 2025-11-25, 2025-06-18 and 2025-03-26: an
//! `initialize` first, then requests -- served the same way and without a
//! session, as a "dual-era" server: a request carrying `_meta`'s version
//! is the new era's, an `initialize` the old one's. The official
//! TypeScript client of October 2026 opens in the old era unless told
//! otherwise, and so do the agents built on it.
//!
//! Two transports, one answer ([`answer`]): Streamable HTTP as `POST /_mcp`
//! of `fennec-server --mcp` (and `/t/<tenant>/_mcp` of a tenant node, which a
//! router forwards as any tenant path), and stdio as `fennec mcp`
//! ([`serve_lines`] over a local file, [`bridge`] to a server's endpoint).
//! A JSON-RPC batch is refused: no revision since 2025-06-18 has one.
//!
//! **A tool call is a statement, run as `/query` runs one.** The token is
//! the request's, held to its rules by the same rewrite (`scoped`), so a
//! scoped token's agent sees exactly what its `/query` sees; a write goes
//! through `/query`'s own path -- read-only mode, the tenant's quotas, the
//! memory ceiling, the fsync -- and the tools that write are off unless the
//! server is started with `--mcp-write` (`--mcp-memory` for the memory
//! tools alone). A value is never spliced into a statement's text: a
//! filter is parsed on its own and refused unless it is a condition and
//! nothing more, names are checked against FennecQL's rule, and every value
//! is a parameter. An answer past `--mcp-max-rows` or `--mcp-max-bytes` is
//! refused with what to narrow, never cut: a model told nothing of the cut
//! takes the half answer for the whole.
//!
//! What was left out: resources and prompts. A collection as a resource is
//! what `schema` answers already, and the clients that matter here put
//! tools in front of the model and resources behind a person's click; a
//! prompt is a recipe the docs give. Neither is advertised, so no client
//! asks.

pub mod bridge;
mod tools;

pub use tools::memory_schema;

use crate::access::Who;
use crate::api;
use crate::http::{Method, Request, Response};
use crate::Config;
use fennec_core::json;
use fennec_core::prelude::*;
use std::cell::Cell;
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

/// The stateless revision: a request carrying it in `_meta` is served by
/// it alone.
pub const MODERN: &str = "2026-07-28";

/// The handshake revisions, newest first: an `initialize` naming one of
/// them is answered with it, one naming another with the first.
pub const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

/// Every revision served, as `server/discover` and a version refused list
/// them.
const SUPPORTED: &str = r#"["2026-07-28","2025-11-25","2025-06-18","2025-03-26"]"#;

// JSON-RPC's codes, and the three the 2026-07-28 revision defines.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

/// What `--mcp` and its options turn on.
#[derive(Clone, Debug)]
pub struct Options {
    /// The `write` tool (`--mcp-write`): put, insert, set and del, held to
    /// the token's grants. Off, no tool writes but the memory ones.
    pub write: bool,
    /// The collection `remember`, `recall` and `forget` keep memories in
    /// (`--mcp-memory <collection>`); `None` lists none of them.
    pub memory: Option<String>,
    /// The most rows an answer holds (`--mcp-max-rows`).
    pub max_rows: usize,
    /// The most bytes an answer's JSON takes (`--mcp-max-bytes`).
    pub max_bytes: usize,
    /// Tool calls a second a caller may make, a bucket a second deep
    /// (`--mcp-calls-per-sec`); 0 counts none.
    pub calls_per_sec: u32,
}

/// The most rows a tool may be told to answer: a ranking's
/// (`MAX_NEAR_ROWS`), which no `limit` past it is taken over.
pub const MAX_ROWS: usize = fennec_core::engine::MAX_NEAR_ROWS;

/// [`Options::max_rows`] as `flag` was given it, `--mcp-max-rows` or
/// `fennec mcp`'s `--max-rows`: refused past [`MAX_ROWS`], where 50 000 read
/// as 10 000 told its writer nothing until a call was refused.
pub fn rows(flag: &str, v: &str) -> std::result::Result<usize, String> {
    match v.parse::<usize>() {
        Ok(n) if (1..=MAX_ROWS).contains(&n) => Ok(n),
        _ => Err(format!("{flag} expects rows, 1 to {MAX_ROWS}, got `{v}`")),
    }
}

/// Refuses `c` as the collection an agent's memories are kept in, `flag`'s:
/// one that is no name, and one of the server's own, whose name starts with
/// `_` and which no statement writes -- `remember` was offered, and refused
/// at every call.
pub fn memory_named(flag: &str, c: &str) -> std::result::Result<(), String> {
    let begins = |ch: char| ch.is_alphabetic() || ch == '_';
    let named = c.chars().next().is_some_and(begins)
        && c.chars().all(|ch| ch.is_alphanumeric() || ch == '_');
    if !named {
        return Err(format!(
            "{flag} names a collection, and `{c}` is not a name"
        ));
    }
    if fennec_core::declared::own(c) {
        return Err(format!(
            "{flag} names an app's collection, and `{c}`, starting with `_`, is the server's own"
        ));
    }
    Ok(())
}

impl Default for Options {
    /// A hundred rows and 64 KB: about 16 000 tokens of JSON, inside the
    /// 25 000 tokens Claude Code takes from a tool before it warns, and a
    /// page of search results with room to spare. Twenty calls a second is
    /// past what an agent's turn makes and short of a loop gone wrong.
    fn default() -> Options {
        Options {
            write: false,
            memory: None,
            max_rows: 100,
            max_bytes: 64 << 10,
            calls_per_sec: 20,
        }
    }
}

/// What a call runs against: the database, the server's configuration,
/// who is asking, and how a tool's statement runs.
pub struct Ctx<'a> {
    pub db: &'a Arc<RwLock<Database>>,
    pub cfg: &'a Config,
    pub who: &'a Who,
    pub opts: &'a Options,
    pub run: Run,
    /// The tenant a tenant node serves the session for: its write refused
    /// for a freeze or a lapsed lease is told to come back, and its audit
    /// line names it. `None` over a single database.
    pub tenant: Option<&'a crate::tenants::Tenant>,
}

/// How a tool's statements run: a read and a write, each a function chosen
/// by who serves the session. Functions rather than a flag, so that a
/// binary that never names [`Run::served`] -- the shell's `fennec mcp` --
/// links none of `/query`'s path.
#[derive(Clone, Copy)]
pub struct Run {
    read: fn(&Ctx, Statement, &[Value]) -> std::result::Result<api::Response2, tools::Outcome>,
    write: fn(&Ctx, &str, &[Value]) -> Response,
}

impl Run {
    /// As a server runs a client's statement: pinned when long, and a
    /// write through `POST /query`'s own path.
    pub fn served() -> Run {
        Run {
            read: tools::read_served,
            write: tools::write_served,
        }
    }

    /// Over a database this process holds for one caller.
    pub fn local() -> Run {
        Run {
            read: tools::read_local,
            write: tools::write_local,
        }
    }
}

/// An answer to one message: the HTTP status it goes out with, and its
/// JSON -- none for a notification, which is answered 202 over HTTP and
/// with nothing over stdio.
pub struct Reply {
    pub status: u16,
    pub body: Option<String>,
}

impl Reply {
    fn error(status: u16, id: Option<&Value>, code: i64, message: &str) -> Reply {
        Reply::error_with(status, id, code, message, None)
    }

    fn error_with(
        status: u16,
        id: Option<&Value>,
        code: i64,
        message: &str,
        data: Option<&str>,
    ) -> Reply {
        let mut out = String::from("{\"jsonrpc\":\"2.0\"");
        // An id that could not be read is left out, as the revision has it
        // for an error answering no request.
        if let Some(id) = id {
            out.push_str(",\"id\":");
            json::value_into(&mut out, id);
        }
        out.push_str(",\"error\":{\"code\":");
        json::int_into(&mut out, code);
        out.push_str(",\"message\":");
        json::escape_into(&mut out, message);
        if let Some(d) = data {
            out.push_str(",\"data\":");
            out.push_str(d);
        }
        out.push_str("}}");
        Reply {
            status,
            body: Some(out),
        }
    }
}

/// `POST /_mcp`: the Streamable HTTP binding, one JSON-RPC message a
/// request, answered with one JSON object -- never a stream, since no tool
/// here has anything to say before its answer.
pub(crate) fn http(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    tenant: Option<&crate::tenants::Tenant>,
) -> Response {
    // A scoped `write`'s runs of the statements bound to it are charged to
    // the caller's `--call-rate` as `/query`'s are (`calls::Runs`).
    let (opts, who) = match admit(cfg, req, Some(db)) {
        Ok(admitted) => admitted,
        Err(refused) => return refused,
    };
    let Ok(text) = std::str::from_utf8(&req.body) else {
        let r = Reply::error(400, None, PARSE_ERROR, "the body is not UTF-8");
        return Response::json(400, r.body.unwrap_or_default());
    };
    let ctx = Ctx {
        db,
        cfg,
        who: &who,
        opts,
        run: Run::served(),
        tenant,
    };
    let reply = answer(&ctx, text, Some(req));
    match reply.body {
        // A notification, 202; a client's response, which nothing here
        // asked for, 400.
        None => Response::empty(reply.status),
        Some(body) => Response::json(reply.status, body),
    }
}

/// What the endpoint refuses a request for before it reads its body, in
/// the order the binding asks: MCP off, where the request comes from, its
/// method, its token. Apart from [`http`] so that the connection asks it
/// before a request waits for anything (`Fennec-After`): a request refused
/// here is refused at once, not after the wait.
pub(crate) fn admit<'a>(
    cfg: &'a Config,
    req: &Request,
    db: Option<&Arc<RwLock<Database>>>,
) -> std::result::Result<(&'a Options, Who), Response> {
    let Some(opts) = cfg.mcp.as_deref() else {
        return Err(Response::error(
            404,
            "MCP is off: start the server with --mcp",
        ));
    };
    // Before the token, as the binding asks of every connection: a page
    // on another origin, or one a DNS name was rebound under, is refused
    // whatever it sends. Asked of a server with a token too, which the
    // connection's own check (`crate::open_refusal`) leaves alone.
    let open = cfg.token.is_none() && cfg.access.is_none();
    let flag = open.then_some("--http-token");
    if let Some(why) = crate::cors::foreign(cfg.cors.as_deref(), flag, cfg.tls.is_some(), req) {
        let body = Reply::error(403, None, INVALID_REQUEST, &why).body;
        return Err(Response::json(403, body.unwrap_or_default()));
    }
    match req.method {
        Method::Post => {}
        // No stream to open with a GET and no session to end with a
        // DELETE: 2026-07-28 has neither, and a 2025 client takes 405 for
        // "this server keeps none".
        _ => {
            return Err(
                Response::error(405, "the MCP endpoint takes one JSON-RPC message a POST")
                    .header("Allow", "POST"),
            )
        }
    }
    // A key makes a write once, and no tool's write here keeps one: each
    // goes through `/query`'s path with no header. The router and the
    // entry Worker send a POST carrying one again past a connection cut
    // before its answer, so a cut `remember`, `write` or writing `call_`
    // would be made twice. Refused before anything runs, the request sent
    // again is refused again.
    if req.header("idempotency-key").is_some() {
        let why = "the MCP endpoint takes no Idempotency-Key: a tool's write is not kept by \
                   one, and a call whose answer was cut may have been made -- read before \
                   calling it again";
        let body = Reply::error(400, None, INVALID_REQUEST, why).body;
        return Err(Response::json(400, body.unwrap_or_default()));
    }
    Ok((opts, crate::authenticate(cfg, req, db)?))
}

/// One JSON-RPC message, read.
struct Message {
    /// `None`: a notification.
    id: Option<Value>,
    method: Option<String>,
    params: Vec<(String, Value)>,
    /// A response from the client, to a request this server never sends.
    response: bool,
}

fn member<'a>(members: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn read(text: &str) -> std::result::Result<Message, Reply> {
    let v = json::parse_json(text.trim()).map_err(|e| {
        // Past the request's budget of values the message is too large,
        // as a body past `max_body` is: 413, no tool run.
        let why = match e {
            Error::Query(m) if crate::api::past_values_in(&m) => {
                return Reply::error(413, None, INVALID_REQUEST, &m)
            }
            Error::Query(m) => m,
            e => e.to_string(),
        };
        Reply::error(400, None, PARSE_ERROR, &format!("Parse error: {why}"))
    })?;
    let members = match v {
        Value::Object(m) => m,
        Value::List(_) => {
            return Err(Reply::error(
                400,
                None,
                INVALID_REQUEST,
                "a JSON-RPC batch: MCP takes one message at a time since 2025-06-18",
            ))
        }
        _ => {
            return Err(Reply::error(
                400,
                None,
                INVALID_REQUEST,
                "a JSON-RPC message is an object",
            ))
        }
    };
    let id = match member(&members, "id") {
        None => None,
        Some(v @ (Value::Int(_) | Value::Text(_))) => Some(v.clone()),
        Some(_) => {
            return Err(Reply::error(
                400,
                None,
                INVALID_REQUEST,
                "a request's id is a string or an integer, never null",
            ))
        }
    };
    if member(&members, "jsonrpc") != Some(&Value::Text("2.0".into())) {
        return Err(Reply::error(
            400,
            id.as_ref(),
            INVALID_REQUEST,
            "not JSON-RPC 2.0: `jsonrpc` must be \"2.0\"",
        ));
    }
    let method = match member(&members, "method") {
        None => None,
        Some(Value::Text(m)) => Some(m.clone()),
        Some(_) => {
            return Err(Reply::error(
                400,
                id.as_ref(),
                INVALID_REQUEST,
                "`method` is a string",
            ))
        }
    };
    let params = match member(&members, "params") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => {
            return Err(Reply::error(
                400,
                id.as_ref(),
                INVALID_PARAMS,
                "`params` is an object",
            ))
        }
    };
    let (result, error) = (member(&members, "result"), member(&members, "error"));
    let response = result.is_some() || error.is_some();
    // A request and a response are two shapes (JSON-RPC 2.0, MCP's base
    // protocol): a message naming a method beside a result or an error was
    // run as the request, where a proxy or an auditor sorting messages by
    // `result` took it for an answer. A `null` one is none: a client
    // writing one envelope type with its empty members (Jackson's default,
    // a Go struct without `omitempty`) names no result.
    let carries = |v: Option<&Value>| v.is_some_and(|v| !matches!(v, Value::Null));
    if method.is_some() && (carries(result) || carries(error)) {
        return Err(Reply::error(
            400,
            id.as_ref(),
            INVALID_REQUEST,
            "a message is a request or a response: one naming its `method` carries no `result` or `error`",
        ));
    }
    Ok(Message {
        id,
        method,
        params,
        response,
    })
}

/// The era a request is served in.
#[derive(Clone, Copy, PartialEq)]
enum Era {
    /// 2026-07-28: its version and the client's capabilities in `_meta`.
    Modern,
    /// A handshake revision, by the version its client negotiated -- or,
    /// over HTTP, by its `MCP-Protocol-Version` header.
    Legacy,
}

/// Answers one JSON-RPC message, from either transport: `http` is the
/// request it came in, whose headers the 2026-07-28 binding checks against
/// the body; stdio has none.
pub fn answer(ctx: &Ctx, text: &str, http: Option<&Request>) -> Reply {
    let msg = match read(text) {
        Ok(m) => m,
        Err(reply) => return reply,
    };
    let Some(method) = &msg.method else {
        // A response: this server sends no request for one to answer.
        return match msg.response {
            true => Reply {
                status: 400,
                body: None,
            },
            false => Reply::error(
                400,
                msg.id.as_ref(),
                INVALID_REQUEST,
                "a message names its `method`",
            ),
        };
    };
    let Some(id) = &msg.id else {
        // A notification -- `notifications/initialized`, a cancel -- is
        // taken and nothing is said back: no call here runs long enough to
        // be cancelled while another is read.
        return Reply {
            status: 202,
            body: None,
        };
    };
    let meta = match member(&msg.params, "_meta") {
        Some(Value::Object(m)) => m.as_slice(),
        _ => &[],
    };
    let modern = match member(meta, "io.modelcontextprotocol/protocolVersion") {
        Some(Value::Text(v)) => Some(v.as_str()),
        Some(_) => {
            return Reply::error(
                400,
                Some(id),
                INVALID_PARAMS,
                "`_meta`'s io.modelcontextprotocol/protocolVersion is a string",
            )
        }
        None => None,
    };
    if method == "initialize" {
        return initialize(id, &msg.params);
    }
    let era = match modern {
        Some(v) => {
            if v != MODERN {
                return unsupported(id, v);
            }
            if !matches!(
                member(meta, "io.modelcontextprotocol/clientCapabilities"),
                Some(Value::Object(_))
            ) {
                return Reply::error(
                    400,
                    Some(id),
                    INVALID_PARAMS,
                    "a 2026-07-28 request names the client's capabilities in `_meta`: io.modelcontextprotocol/clientCapabilities",
                );
            }
            if let Some(req) = http {
                let name = match method.as_str() {
                    "tools/call" => match member(&msg.params, "name") {
                        Some(Value::Text(n)) => Some(n.as_str()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(why) = mismatch(req, v, method, name) {
                    return Reply::error(400, Some(id), HEADER_MISMATCH, &why);
                }
            }
            Era::Modern
        }
        None => {
            if let Some(v) = http.and_then(|r| r.header("mcp-protocol-version")) {
                let v = v.trim();
                if v == MODERN {
                    return Reply::error(
                        400,
                        Some(id),
                        INVALID_PARAMS,
                        "a 2026-07-28 request carries its version in `_meta`: io.modelcontextprotocol/protocolVersion",
                    );
                }
                if !LEGACY.contains(&v) {
                    return unsupported(id, v);
                }
            }
            Era::Legacy
        }
    };
    dispatch(ctx, id, method, &msg.params, era)
}

/// `UnsupportedProtocolVersionError`, with every version served.
fn unsupported(id: &Value, asked: &str) -> Reply {
    let mut data = format!("{{\"supported\":{SUPPORTED},\"requested\":");
    json::escape_into(&mut data, asked);
    data.push('}');
    Reply::error_with(
        400,
        Some(id),
        UNSUPPORTED_VERSION,
        "Unsupported protocol version",
        Some(&data),
    )
}

/// What the 2026-07-28 binding's headers say against the body, where they
/// disagree: an intermediary routes by the headers and the server runs the
/// body, so the two must be one request.
fn mismatch(req: &Request, version: &str, method: &str, name: Option<&str>) -> Option<String> {
    let header = |h: &str, want: &str, decode: bool| -> Option<String> {
        let Some(got) = req.header(h) else {
            return Some(format!("Header mismatch: the {h} header is missing"));
        };
        let got = got.trim();
        let got = match decode {
            true => match decoded(got) {
                Some(v) => v,
                None => return Some(format!("Header mismatch: {h} is not valid base64")),
            },
            false => got.to_string(),
        };
        (got != want).then(|| {
            format!("Header mismatch: {h} header value '{got}' does not match body value '{want}'")
        })
    };
    header("MCP-Protocol-Version", version, false)
        .or_else(|| header("Mcp-Method", method, false))
        .or_else(|| name.and_then(|n| header("Mcp-Name", n, true)))
}

/// A header value as the binding encodes one that is not plain ASCII:
/// `=?base64?...?=` around the UTF-8 bytes.
fn decoded(v: &str) -> Option<String> {
    match v
        .strip_prefix("=?base64?")
        .and_then(|r| r.strip_suffix("?="))
    {
        Some(b64) => String::from_utf8(crate::crypto::b64_decode(b64)?).ok(),
        None => Some(v.to_string()),
    }
}

/// `initialize`, the handshake revisions' first request: the version the
/// client asked for when it is one served here, the newest one otherwise
/// -- the client goes on with it or leaves. Its three members are the
/// revision's to require: a version that is no string, capabilities that
/// are no object or a client named without its name and version are
/// refused (`-32602`), where a missing version was read as none and given
/// the newest -- a broken client got a handshake rather than its error.
fn initialize(id: &Value, params: &[(String, Value)]) -> Reply {
    fn text<'a>(m: &'a [(String, Value)], k: &str) -> Option<&'a str> {
        match member(m, k) {
            Some(Value::Text(v)) => Some(v.as_str()),
            _ => None,
        }
    }
    let refuse = |why: &str| Reply::error(400, Some(id), INVALID_PARAMS, why);
    let Some(asked) = text(params, "protocolVersion") else {
        return refuse("`initialize` names its protocolVersion, a string");
    };
    if !matches!(member(params, "capabilities"), Some(Value::Object(_))) {
        return refuse("`initialize` names the client's capabilities, an object");
    }
    let named = match member(params, "clientInfo") {
        Some(Value::Object(info)) => text(info, "name").and(text(info, "version")).is_some(),
        _ => false,
    };
    if !named {
        return refuse(
            "`initialize` names its clientInfo, an object whose name and version are strings",
        );
    }
    let version = LEGACY.iter().find(|v| **v == asked).unwrap_or(&LEGACY[0]);
    let mut body = String::from("\"protocolVersion\":");
    json::escape_into(&mut body, version);
    body.push_str(",\"capabilities\":{\"tools\":{\"listChanged\":false}},\"serverInfo\":");
    server_info(&mut body);
    body.push_str(",\"instructions\":");
    json::escape_into(&mut body, &instructions(None));
    result(id, Era::Legacy, &body)
}

fn server_info(out: &mut String) {
    out.push_str("{\"name\":\"fennecdb\",\"title\":\"fennecdb\",\"version\":");
    json::escape_into(out, fennec_core::VERSION);
    out.push('}');
}

/// A result: `body` is its members, written without the braces. In the
/// 2026-07-28 era it says it is complete and who answered.
fn result(id: &Value, era: Era, body: &str) -> Reply {
    let mut out = String::from("{\"jsonrpc\":\"2.0\",\"id\":");
    json::value_into(&mut out, id);
    out.push_str(",\"result\":{");
    out.push_str(body);
    if era == Era::Modern {
        if !body.is_empty() {
            out.push(',');
        }
        out.push_str(
            "\"resultType\":\"complete\",\"_meta\":{\"io.modelcontextprotocol/serverInfo\":",
        );
        server_info(&mut out);
        out.push('}');
    }
    out.push_str("}}");
    Reply {
        status: 200,
        body: Some(out),
    }
}

/// What the model is told of this server before its first call.
fn instructions(opts: Option<&Options>) -> String {
    let mut s = String::from(
        "fennecdb: collections of rows. Call `schema` first: it gives each collection as the \
         FennecQL that makes it -- @text fields are searched by words, @hnsw vector fields by an \
         embedding, @hash and @sorted fields filter fast. `search` ranks rows by words, by an \
         embedding (yours to compute, with the model the collection was filled with) or both; \
         `query` runs a FennecQL read (get <collection> where <condition> order <field> limit <n>, \
         aggregates, count; SQL's SELECT ... FROM ... JOIN ... WHERE is read too; a text goes in single \
         quotes and a name without quotes: status = 'paid'); `get` reads rows by id. Values always go \
         in `params` as $1, $2, never into the text. A `call_<name>` tool, where there are any, runs a statement the \
         database keeps under that name, its arguments typed values. An answer too large is \
         refused rather than cut: narrow the filter, ask for fewer fields or rows.",
    );
    if let Some(o) = opts {
        if o.write {
            s.push_str(" `write` runs one put, insert, set or del.");
        }
        if o.memory.is_some() {
            s.push_str(
                " `remember` keeps a fact for later conversations and `recall` finds the ones \
                 that match what you ask; recall before you answer from what you know of the user.",
            );
        }
    }
    s
}

fn dispatch(ctx: &Ctx, id: &Value, method: &str, params: &[(String, Value)], era: Era) -> Reply {
    match method {
        "server/discover" if era == Era::Modern => {
            let mut body = format!("\"supportedVersions\":{SUPPORTED}");
            body.push_str(
                ",\"capabilities\":{\"tools\":{\"listChanged\":false}},\"instructions\":",
            );
            json::escape_into(&mut body, &instructions(Some(ctx.opts)));
            body.push_str(",\"ttlMs\":300000,\"cacheScope\":\"private\"");
            result(id, era, &body)
        }
        // A handshake revision's liveness check; 2026-07-28 has none.
        "ping" if era == Era::Legacy => result(id, era, ""),
        "tools/list" => {
            let mut body = String::from("\"tools\":");
            tools::list_into(&mut body, ctx);
            // The list is the server's options' and the token's statements:
            // it changes with a restart, or with a statement defined or
            // dropped, rarely; a client lists again within the ttl.
            if era == Era::Modern {
                body.push_str(",\"ttlMs\":300000,\"cacheScope\":\"private\"");
            }
            result(id, era, &body)
        }
        "tools/call" => call(ctx, id, params, era),
        _ => Reply::error(
            // A 2026-07-28 client tells an unknown method from a server with
            // no MCP endpoint by the JSON-RPC body of the 404.
            if era == Era::Modern { 404 } else { 200 },
            Some(id),
            METHOD_NOT_FOUND,
            &format!("Method not found: {method}"),
        ),
    }
}

/// `tools/call`: an unknown tool or a call that is not one is a protocol
/// error, which a model can do little with; everything the tool itself
/// refuses -- an argument, a statement, a token's rules, a bound -- comes
/// back as its result with `isError`, which the model reads and corrects.
fn call(ctx: &Ctx, id: &Value, params: &[(String, Value)], era: Era) -> Reply {
    let Some(Value::Text(name)) = member(params, "name") else {
        return Reply::error(
            200,
            Some(id),
            INVALID_PARAMS,
            "tools/call names its tool: params.name",
        );
    };
    let args = match member(params, "arguments") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Object(m)) => m.as_slice(),
        Some(_) => {
            return Reply::error(
                200,
                Some(id),
                INVALID_PARAMS,
                "a tool's arguments are an object",
            )
        }
    };
    // A statement's tool where the token's list holds it -- one it may not
    // call is the unknown tool a missing statement's is -- and whether it
    // writes, for the audit log.
    let statement = name
        .strip_prefix("call_")
        .and_then(|s| Some((s, tools::callable(ctx, s)?)));
    let tool = match statement {
        Some(_) => Some(tools::Tool::Call),
        None => tools::Tool::named(name, ctx.opts),
    };
    let Some(tool) = tool else {
        return Reply::error(
            200,
            Some(id),
            INVALID_PARAMS,
            &format!("Unknown tool: {name}"),
        );
    };
    let outcome = match admitted(ctx) {
        // The wait to the millisecond, and in seconds rounded up, as
        // `Retry-After` counts them.
        Err(wait_ms) => tools::Outcome::come_back(
            429,
            format!(
                "too many tool calls: this server takes {} a second from one caller; call again in {wait_ms} ms",
                ctx.opts.calls_per_sec
            ),
            wait_ms,
        ),
        Ok(()) => {
            // A scoped token's tool call is a request of its own, held to
            // `--request-max-rows` as `/query` is (`crate::examined`): the
            // endpoint is judged before `handle_for` takes the guard.
            let _rows = crate::examined(ctx.cfg, ctx.who);
            let outcome = match statement {
                Some((s, _)) => tools::call(ctx, s, args),
                None => tools::run(ctx, tool, args),
            };
            tools::bounded(outcome, ctx.opts)
        }
    };
    let writes = statement.map_or(tool.writes(), |(_, writes)| writes);
    counted(tool, name, writes, &outcome, ctx.tenant.map(|t| t.name()));
    let mut body = String::new();
    outcome.result_into(&mut body);
    result(id, era, &body)
}

// ------------------------------------------------------------ a call's bounds

/// What a `call_<name>` tool's call is held to where `/query`'s path runs
/// it: its answer's rows and bytes, and whether the session takes writes.
#[derive(Clone, Copy)]
struct Bound {
    rows: usize,
    bytes: usize,
    /// `--mcp-write`, asked again under the lock the call runs under
    /// ([`writes_refused`]): the tool list asked it of the statement as it
    /// was then, and a `drop` and a `create` may land in between.
    write: bool,
}

thread_local! {
    /// The bound a `call_<name>` tool's call is held to, set while the
    /// call runs through `/query`'s path on this thread ([`bounded_call`]),
    /// which asks it where it answers: a reading call as it reads, a
    /// writing one before its block lands. None anywhere else: a client's
    /// call is held to `--call-max-rows` alone.
    static BOUND: Cell<Option<Bound>> = const { Cell::new(None) };
}

/// `f`, a call tool's statement through `/query`'s path, with its answer
/// held to `opts`' bounds there.
pub(super) fn bounded_call<R>(opts: &Options, f: impl FnOnce() -> R) -> R {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            BOUND.with(|b| b.set(None));
        }
    }
    BOUND.with(|b| {
        b.set(Some(Bound {
            rows: opts.max_rows,
            bytes: opts.max_bytes,
            write: opts.write,
        }))
    });
    let _clear = Clear;
    f()
}

/// Why an answer of `rows` rows, `/query`'s `body`, is past the bounds of
/// the call tool running on this thread -- `None` where it is not, or no
/// call tool runs: a model is never told half an answer, nor leaves a
/// write it was not told of.
pub(crate) fn past(rows: usize, body: &[u8]) -> Option<String> {
    let Bound {
        rows: most_rows,
        bytes: most_bytes,
        ..
    } = BOUND.with(Cell::get)?;
    if rows > most_rows {
        return Some(format!(
            "the statement answered {rows} rows, past this server's bound of {most_rows} \
             (--mcp-max-rows): refused rather than cut, and nothing it wrote kept. Call it with \
             arguments that narrow what it answers"
        ));
    }
    let bytes = tools::answer_len(body);
    (bytes > most_bytes).then(|| {
        format!(
            "the statement's answer is {bytes} bytes, past this server's bound of {most_bytes} \
             (--mcp-max-bytes): refused rather than cut, and nothing it wrote kept"
        )
    })
}

/// Whether a call tool runs on this thread: one question of a thread-local,
/// all a request that is not one pays.
pub(crate) fn holding() -> bool {
    BOUND.with(Cell::get).is_some()
}

/// The rows an answer holds, as a tool counts them: a join's flat ones.
pub(crate) fn rows_of(resp: &api::Response2) -> usize {
    match resp {
        api::Response2::Rows(rs) => rs.answered().rows.len(),
        _ => 0,
    }
}

/// [`past`] of an answer not written yet, written by the counted writer
/// to its bound of bytes and no further ([`api::render_any`]'s `most`): an
/// answer of 10 times the bound was written whole to be measured.
pub(crate) fn past_answer(resp: &api::Response2) -> Option<String> {
    let bound = BOUND.with(Cell::get)?;
    let rows = rows_of(resp);
    if rows > bound.rows {
        return past(rows, &[]);
    }
    let written = api::render_any(resp, fennec_core::VERSION, bound.bytes);
    match written.status {
        413 => Some(past_bytes(bound.bytes)),
        _ => past(rows, &written.body),
    }
}

/// The bytes an answer may hold on this thread as it is written: `ceiling`,
/// `--http-max-answer-bytes`, or the call tool's `--mcp-max-bytes` where
/// one runs and that is less -- an answer past it is refused, so nothing
/// of it is written past it ([`past_writer`]).
pub(crate) fn answer_most(ceiling: usize) -> usize {
    match BOUND.with(Cell::get) {
        Some(bound) => bound.bytes.min(ceiling),
        None => ceiling,
    }
}

/// The call tool's refusal of an answer the counted writer stopped at its
/// bound ([`answer_most`]), in [`past`]'s words; `None` where no call tool
/// runs, or the server's own ceiling stopped it, which says so itself.
pub(crate) fn past_writer(e: &Error, ceiling: usize) -> Option<String> {
    let bound = BOUND.with(Cell::get)?;
    match e {
        Error::Query(m) if m.starts_with(json::PAST_ANSWER) && bound.bytes < ceiling => {
            Some(past_bytes(bound.bytes))
        }
        _ => None,
    }
}

/// [`past`]'s words of an answer stopped past `most` bytes as it was
/// written: its size is not known, nothing having written it whole.
#[cold]
#[inline(never)]
fn past_bytes(most: usize) -> String {
    format!(
        "the statement's answer is more than {most} bytes, past this server's bound of {most} \
         (--mcp-max-bytes): refused rather than cut, and nothing it wrote kept"
    )
}

/// Why a call tool's `stmt` may not run here: it writes, as the statement
/// of its name is under the lock `db` is held by, and the session takes no
/// writes (`--mcp-write`). The tool list asked that of the statement as it
/// was, under a lock let go before the call: a `drop` and a `create`
/// landing between made a reading tool's call a write, which only the lock
/// it runs under can tell. `None` for any other statement, or where no call
/// tool runs on this thread; a statement there is none of is refused as the
/// call runs.
pub(crate) fn writes_refused(db: &Database, stmt: &Statement) -> Option<Response> {
    let Statement::Call(c) = stmt else {
        return None;
    };
    let bound = BOUND.with(Cell::get)?;
    if bound.write || db.call_reads(c) != Some(false) {
        return None;
    }
    Some(Response::error(
        403,
        &format!(
            "statement `{}` writes, and this server takes no writes over MCP (--mcp-write): it \
             was made again since its tool was listed. List the tools again",
            c.name
        ),
    ))
}

/// Opens the block a call tool's write runs in, so that its answer is held
/// to the bounds before it lands ([`land`]): `false`, opening none, where
/// no call tool runs on this thread. A call tool's statement that writes
/// where the session takes no writes is refused here, under the write lock
/// it would run under ([`writes_refused`]). A refusal comes with whether it
/// was read from what other writes left (`crate::refusal_durability`): the
/// statement's definition is; a block left open, the one refusal of
/// `begin`, is not. Boxed, as a refusal alone pays for it: a `Response`
/// and a `bool` beside it make every `Result` of the call past clippy's
/// bound for an error.
pub(crate) fn open(
    db: &mut Database,
    stmt: &Statement,
) -> std::result::Result<bool, Box<(Response, bool)>> {
    if BOUND.with(Cell::get).is_none() {
        return Ok(false);
    }
    if let Some(refused) = writes_refused(db, stmt) {
        return Err(Box::new((refused, true)));
    }
    db.begin()
        .map(|_| true)
        .map_err(|e| Box::new((crate::error_response(&e), false)))
}

/// Lands the block [`open`] opened, or puts it back: where the statement
/// failed, or its answer is past the bounds -- refused then (413) -- or the
/// block cannot land. What to answer in place of the answer, if anything,
/// and whether that refusal was read from what other writes left: the
/// rows past the bounds and a quota's 507 are, a storage error's is not
/// (`crate::read_from_writes`).
pub(crate) fn land(
    db: &mut Database,
    r: &fennec_core::error::Result<api::Response2>,
) -> Option<(Response, bool)> {
    let why = match r {
        Ok(resp) => past_answer(resp),
        Err(_) => {
            db.rollback();
            return None;
        }
    };
    if let Some(why) = why {
        db.rollback();
        return Some((Response::error(413, &why), true));
    }
    // A block the sink refuses is put back by `commit` itself.
    db.commit()
        .err()
        .map(|e| (crate::error_response(&e), crate::read_from_writes(&e)))
}

// ------------------------------------------------------------ rate

/// A caller's tool calls: a token bucket, refilled at the rate, holding a
/// second's worth.
struct Bucket {
    tokens: f64,
    at: Instant,
}

/// Callers the map holds at most: past it, the one called longest ago goes
/// as a new one comes ([`room_for_one`]), never every count -- cleared whole
/// there, a client calling as that many subjects forgave each one, its own
/// spent bucket among them.
const CALLERS: usize = 4096;

static BUCKETS: Mutex<Option<std::collections::HashMap<String, Bucket>>> = Mutex::new(None);

/// Whether the caller may make one more call now, or in how many
/// milliseconds it may.
fn admitted(ctx: &Ctx) -> std::result::Result<(), u64> {
    admitted_at(ctx, Instant::now())
}

/// [`admitted`] at `now`. A caller is a scoped token's issuer and subject,
/// or for the server's own token -- which every unscoped client shares --
/// the address it calls from, each in the database it calls: one agent in
/// a loop is held back, not every agent on the server's token with it.
/// Keyed by `sub` alone, one subject shared a bucket across every tenant
/// of a node, and another issuer's user of the same `sub` spent it.
fn admitted_at(ctx: &Ctx, now: Instant) -> std::result::Result<(), u64> {
    let rate = ctx.opts.calls_per_sec;
    if rate == 0 {
        return Ok(());
    }
    // The database by its address, as the process holds it: a tenant
    // closed and another opened in its place shares no spent bucket past a
    // second, a bucket holding a second's calls.
    let db = Arc::as_ptr(ctx.db) as usize;
    let key = match ctx.who {
        Who::Full => match crate::audit::client_ip() {
            Some(ip) => format!("{db:x}@{ip}"),
            None => format!("{db:x}"),
        },
        // The issuer by its length: a `sub` cannot be read as its end.
        Who::Scoped(s) => {
            let iss = s.issuer().unwrap_or("");
            let sub = s.subject().unwrap_or("");
            format!("{db:x}:{}:{iss}{sub}", iss.len())
        }
    };
    let key = key.as_str();
    let rate = rate as f64;
    let mut held = BUCKETS.lock().unwrap_or_else(|e| e.into_inner());
    let map = held.get_or_insert_with(Default::default);
    if map.len() >= CALLERS && !map.contains_key(key) {
        room_for_one(map, rate, now);
    }
    let b = map.entry(key.to_string()).or_insert(Bucket {
        tokens: rate,
        at: now,
    });
    b.tokens = (b.tokens + now.saturating_duration_since(b.at).as_secs_f64() * rate).min(rate);
    b.at = now;
    if b.tokens >= 1.0 {
        b.tokens -= 1.0;
        return Ok(());
    }
    Err(((1.0 - b.tokens) / rate * 1000.0).ceil() as u64)
}

/// Room in a full map for one more caller: every bucket full again by
/// `now` goes -- one as a caller new to the map would get, so forgetting it
/// forgives nothing -- and where none is, the one called longest ago. A
/// scan of the map, only as a caller new to a full one comes: a tool call
/// is a model's turn.
#[cold]
fn room_for_one(map: &mut std::collections::HashMap<String, Bucket>, rate: f64, now: Instant) {
    let full =
        |b: &Bucket| b.tokens + now.saturating_duration_since(b.at).as_secs_f64() * rate >= rate;
    map.retain(|_, b| !full(b));
    if map.len() < CALLERS {
        return;
    }
    let oldest = map.iter().min_by_key(|(_, b)| b.at).map(|(k, _)| k.clone());
    if let Some(k) = oldest {
        map.remove(&k);
    }
}

// ------------------------------------------------------------ counts

/// Calls by tool and by whether the tool refused. One set for the process,
/// not a shard a thread as the statements' counts are: a tool call is a
/// model's turn, thousands of times rarer than a statement, and no core
/// waits on another's cache line for it.
static CALLS: [[AtomicU64; 2]; tools::COUNT] =
    [const { [const { AtomicU64::new(0) }; 2] }; tools::COUNT];

/// Set once a server or a stdio session serves MCP: a server without it
/// writes no MCP family into `/_metrics`.
static ON: AtomicBool = AtomicBool::new(false);

/// Notes that this process serves MCP, for [`metrics`].
pub fn serving() {
    ON.store(true, Ordering::Relaxed);
}

/// A call of `tool`, `name` as the client named it -- a statement's tool by
/// its own, `call_transfer` -- counted, and where it `writes` logged, with
/// the `tenant` it wrote to on a tenant node, as a schema change's line
/// names it: without, a node's log could not say whose agent wrote. No
/// line names a caller beyond its address and request id.
fn counted(
    tool: tools::Tool,
    name: &str,
    writes: bool,
    outcome: &tools::Outcome,
    tenant: Option<&str>,
) {
    let failed = outcome.is_error();
    CALLS[tool as usize][failed as usize].fetch_add(1, Ordering::Relaxed);
    // An agent's write is named in the audit log, as an admin's change is;
    // its reads are not, as no read is.
    if writes && crate::audit::on() {
        use crate::audit::Field;
        // On the stack, sliced to the tenant's field where there is one:
        // built as a `Vec`, an allocation and its free, it cost an audited
        // write tool's call on a tenant node 1% (#966's independent check).
        let fields = [
            ("tool", Field::Text(name)),
            ("failed", Field::Bool(failed)),
            ("tenant", Field::Text(tenant.unwrap_or_default())),
        ];
        let n = if tenant.is_some() { 3 } else { 2 };
        crate::audit::event("mcp", &fields[..n]);
    }
}

/// The calls' counts, in `/_metrics`: `fennec_mcp_tool_calls_total`, by
/// tool and outcome. No collection is a label, nor a statement: a tool's
/// name is one of nine, every statement's tool counted as `call`.
pub(crate) fn metrics(out: &mut crate::metrics::Text) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    out.family(
        "fennec_mcp_tool_calls_total",
        "counter",
        "MCP tool calls answered, by tool and by whether the tool refused (isError).",
    );
    for tool in tools::Tool::ALL {
        for (i, outcome) in ["ok", "error"].iter().enumerate() {
            out.sample(
                "fennec_mcp_tool_calls_total",
                &[("tool", tool.name()), ("outcome", outcome)],
                CALLS[tool as usize][i].load(Ordering::Relaxed),
            );
        }
    }
}

// ------------------------------------------------------------ stdio

/// The longest message a stdio session reads, its `\n` counted, and the
/// longest answer the bridge reads: the HTTP endpoint's body ceiling, which
/// a line has no other.
pub(crate) const LINE_MOST: usize = 64 << 20;

/// What [`line_within`] read.
pub(crate) enum Line {
    /// The input ended.
    End,
    /// A line within the bound, its `\n` with it unless the input ended.
    Read,
    /// A line past the bound, read past and kept none of.
    Past,
}

/// The next line of `input` into `line`, read no further than `most` bytes
/// (at least one). Past them its rest is read and let go a buffer at a time
/// to its `\n`, so the line after it is served: a line read whole before it
/// was measured held as much memory as its sender wrote before a newline,
/// for ever with none. A line past the bound is known by its `most` bytes
/// read with no `\n` among them and a byte after them, never by a byte
/// more read into `line`: that byte doubled the buffer a line of 64 MiB had
/// filled, 128 MiB held for a message refused.
pub(crate) fn line_within(
    input: &mut impl BufRead,
    line: &mut Vec<u8>,
    most: usize,
) -> std::io::Result<Line> {
    line.clear();
    let room = u64::try_from(most).unwrap_or(u64::MAX);
    if (&mut *input).take(room).read_until(b'\n', line)? == 0 {
        return Ok(Line::End);
    }
    if line.len() < most || line.last() == Some(&b'\n') || input.fill_buf()?.is_empty() {
        return Ok(Line::Read);
    }
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let end = available.iter().position(|b| *b == b'\n');
        let n = end.map_or(available.len(), |i| i + 1);
        input.consume(n);
        if end.is_some() {
            break;
        }
    }
    *line = Vec::new();
    Ok(Line::Past)
}

/// The stdio binding over a database this process holds (`fennec mcp
/// --file`): a message a line in, an answer a line out, until the input
/// ends. Notifications and a client's responses are answered with nothing.
pub fn serve_lines(
    ctx: &Ctx,
    mut input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    serving();
    let mut line = Vec::new();
    loop {
        let reply = match line_within(&mut input, &mut line, LINE_MOST)? {
            Line::End => return Ok(()),
            Line::Past => Reply::error(
                400,
                None,
                INVALID_REQUEST,
                &format!("a message longer than {LINE_MOST} bytes"),
            ),
            Line::Read => match std::str::from_utf8(&line) {
                Ok(text) if text.trim().is_empty() => continue,
                Ok(text) => answer(ctx, text, None),
                Err(_) => Reply::error(400, None, PARSE_ERROR, "the line is not UTF-8"),
            },
        };
        // What a statement noted for the HTTP endpoint's counts, which a
        // stdio session keeps none of.
        crate::statements::clear();
        if let Some(body) = reply.body {
            output.write_all(body.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_value_in_base64_is_read_as_its_text() {
        assert_eq!(decoded("search").as_deref(), Some("search"));
        let enc = format!(
            "=?base64?{}?=",
            crate::crypto::b64_encode("Hello, 世界".as_bytes())
        );
        assert_eq!(decoded(&enc).as_deref(), Some("Hello, 世界"));
        assert_eq!(decoded("=?base64?***?="), None);
    }

    /// A line is read no further than its bound, and past it read past to
    /// its end a buffer at a time, keeping none of it, so the next line is
    /// read whole: whether the long one ends in its buffer, beyond it, or
    /// not at all.
    #[test]
    fn a_line_past_its_bound_is_read_past_and_the_next_one_is_served() {
        let read = |wire: &[u8]| {
            // A buffer of 4: the rest of a long line spans several.
            let mut r = std::io::BufReader::with_capacity(4, wire);
            let mut line = Vec::new();
            let mut got = Vec::new();
            loop {
                match line_within(&mut r, &mut line, 8).unwrap() {
                    Line::End => return got,
                    Line::Read => got.push(String::from_utf8(line.clone()).unwrap()),
                    Line::Past => {
                        assert_eq!(line.capacity(), 0, "kept what it read past");
                        got.push("PAST".into());
                    }
                }
            }
        };
        assert_eq!(read(b"1234567\nab\n"), ["1234567\n", "ab\n"]);
        // Eight bytes with the `\n` is the bound; nine is past it.
        assert_eq!(read(b"12345678\nab\n"), ["PAST", "ab\n"]);
        // Eight with no `\n`, the input ending after them, are within it.
        assert_eq!(read(b"ab\n12345678"), ["ab\n", "12345678"]);
        assert_eq!(
            read(b"123456789012345678901234567890\nab\n"),
            ["PAST", "ab\n"]
        );
        assert_eq!(read(b"123456789012345678901234567890"), ["PAST"]);
        assert_eq!(read(b"ab\n12345678901\n\ncd"), ["ab\n", "PAST", "\n", "cd"]);
    }

    /// A caller's calls are counted by its issuer, its subject and the
    /// database it calls: keyed by `sub` alone, one subject shared a
    /// bucket across every tenant of a node, and another issuer's user of
    /// the same `sub` spent it. A full map lets the count used longest ago
    /// go, never every count: cleared whole, a client sending as many
    /// subjects forgave each one -- its own spent bucket among them.
    #[test]
    fn a_callers_rate_is_its_own_in_each_database_and_a_full_map_forgives_no_one() {
        let access = crate::access::Access::new(
            b"a secret of more than thirty-two bytes, as HS256 wants",
            "* read\n",
        )
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let scoped = |claims: &str| {
            let token = access.mint(claims).unwrap();
            Who::Scoped(Arc::new(access.scope(&token, now).unwrap()))
        };
        let opts = Options {
            calls_per_sec: 1,
            ..Options::default()
        };
        let cfg = Config::default();
        let one = Arc::new(RwLock::new(Database::new()));
        let two = Arc::new(RwLock::new(Database::new()));
        // Each call a nanosecond after the one before: an order for the
        // map's oldest, and a refill of no bucket (one call a second).
        let start = Instant::now();
        let tick = std::cell::Cell::new(0u64);
        let call = |db: &Arc<RwLock<Database>>, who: &Who| {
            let ctx = Ctx {
                db,
                cfg: &cfg,
                who,
                opts: &opts,
                run: Run::local(),
                tenant: None,
            };
            tick.set(tick.get() + 1);
            admitted_at(&ctx, start + std::time::Duration::from_nanos(tick.get())).is_ok()
        };
        let vera = scoped(r#"{"sub":"vera-rate"}"#);
        assert!(call(&one, &vera));
        assert!(!call(&one, &vera), "a second's worth spent");
        assert!(call(&two, &vera), "another database is counted apart");
        let other = scoped(r#"{"sub":"vera-rate","iss":"https://other.example/"}"#);
        assert!(
            call(&one, &other),
            "another issuer's subject is counted apart"
        );

        // A map full of spent buckets, and one more caller: the one used
        // longest ago goes, and the others stay spent.
        let many: Vec<Who> = (0..CALLERS)
            .map(|i| scoped(&format!(r#"{{"sub":"rate-{i}"}}"#)))
            .collect();
        let third = Arc::new(RwLock::new(Database::new()));
        for who in &many {
            assert!(call(&third, who));
        }
        let late = scoped(r#"{"sub":"late"}"#);
        assert!(call(&third, &late));
        for held in [&many[1], &many[CALLERS / 2], &many[CALLERS - 1]] {
            assert!(
                !call(&third, held),
                "a full map forgave a caller it still held"
            );
        }
    }
}
