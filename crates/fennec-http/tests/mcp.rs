//! MCP over Streamable HTTP and stdio: the 2026-07-28 revision and the
//! handshake revisions beside it, every tool, a scoped token's agent seeing
//! what its `/query` sees, the bounds that refuse rather than cut, the
//! write tools off unless asked for, and a page from another origin -- or a
//! name rebound to this machine -- refused before its token is read.

use fennec_core::prelude::*;
use fennec_http::access::{Access, Who};
use fennec_http::mcp::{self, Options};
use fennec_http::tenants::Tenants;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";
const MODERN: &str = "2026-07-28";

/// Statements the tests of `call_<name>` tools define, as the server's
/// token defines them over `/query`: one that reads, one that reads the
/// caller's claims, one that writes and answers what it wrote, one that
/// writes and answers every row, and one that writes a text back.
const STATEMENTS: &[&str] = &[
    "create statement years($from int, $n int = 2) comment 'Titles from a year on, oldest first' \
     as get docs select title, year where year >= $from order year limit $n",
    "create statement mine() claims (sub text) as get docs select title where owner = $jwt.sub",
    "create statement stamp($x int) public as insert secrets {x: $x} returning id, x",
    "create statement grow($x int) public scans as begin insert secrets {x: $x}; \
     get secrets select x end",
    "create collection pads (t text)",
    "create statement pad($t text) public as insert pads {t: $t} returning t",
];

/// `sql` run over `/query` as the server's token, each answered 200.
fn define(n: &Node, sql: &[&str]) {
    let auth = format!("Bearer {ROOT}");
    for q in sql {
        let body = format!(r#"{{"query":"{q}"}}"#);
        let a = n.post_raw("POST", "/query", &[("Authorization", &auth)], &body);
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
}

/// A statement run by the clock is no tool, to the server's token or to a
/// scoped one whose `call` line names it: the clock runs it, and the
/// server's token alone runs it by hand, over `/query` -- never a model.
#[test]
fn a_scheduled_statement_is_no_tool() {
    let access = Arc::new(Access::new(SECRET, "docs read\nnightly call\n").unwrap());
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(access),
            mcp: Some(Arc::new(opts())),
            ..Config::default()
        },
        DOCS,
    );
    define(
        &n,
        &["create statement nightly at '0 3 * * *' scans as del secrets where x = 0"],
    );
    let scoped = n.token(r#"{"sub":"alice"}"#);
    for token in [ROOT, scoped.as_str()] {
        let tools = listed(&n, token);
        assert!(named(&tools, "call_nightly").is_none(), "{tools:?}");
    }
    let a = n.modern(
        Some(ROOT),
        7,
        "tools/call",
        r#"{"name":"call_nightly","arguments":{}}"#,
    );
    assert!(a.body.contains("\"error\""), "{}", a.body);
}

/// A 2026-07-28 `tools/list` as `token`: each tool by name.
fn listed(n: &Node, token: &str) -> Vec<(String, Value)> {
    let v = n.modern(Some(token), 2, "tools/list", "{}").json();
    match at(&v, &["result", "tools"]) {
        Value::List(t) => t
            .iter()
            .map(|t| (text(at(t, &["name"])).to_string(), t.clone()))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn named<'a>(tools: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    tools.iter().find(|(n, _)| n == name).map(|(_, t)| t)
}

/// Each statement the token may call is a tool of its own, `call_<name>`:
/// its arguments its typed `inputSchema`, its answer its `outputSchema`,
/// one that writes only under `--mcp-write`, one reading claims none of the
/// server's token's -- `as` is not a model's -- and every name one Claude's
/// and OpenAI's tool names take. A statement's tool is called as `/query`
/// calls it, its arguments values; `query` and `write` send a call to it.
#[test]
fn a_statement_is_a_tool_of_its_own_typed_by_its_signature() {
    let n = start(opts());
    define(&n, STATEMENTS);
    let tools = listed(&n, ROOT);
    let names: Vec<&str> = tools.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["schema", "search", "query", "get", "call_years"]);
    let years = named(&tools, "call_years").unwrap();
    assert_eq!(
        at(years, &["description"]),
        &Value::Text(
            "Titles from a year on, oldest first. An answer of more than 100 rows or 65536 \
             bytes is refused, not cut."
                .into()
        )
    );
    let json = |t: &str| fennec_core::json::parse_json(t).unwrap();
    assert_eq!(
        at(years, &["inputSchema"]),
        &json(
            r#"{"type":"object","properties":{"from":{"type":"integer","description":"int"},"n":{"type":"integer","default":2,"description":"int, 2 when absent"}},"required":["from"],"additionalProperties":false}"#
        )
    );
    assert_eq!(
        at(years, &["outputSchema"]),
        &json(
            r#"{"type":"object","properties":{"rows":{"type":"array","items":{"type":"object","properties":{"title":{"type":["string","null"]},"year":{"type":["integer","null"]}}}},"error":{"type":"string"},"status":{"type":"integer"},"retry_after":{"type":"integer"},"retry_after_ms":{"type":"integer"},"reason":{"type":"string"}},"anyOf":[{"required":["rows"]},{"required":["error","status"]}]}"#
        )
    );
    assert_eq!(
        at(years, &["annotations", "readOnlyHint"]),
        &Value::Bool(true)
    );

    let (err, s) = n.call(Some(ROOT), "call_years", r#"{"from":2024}"#);
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "title"]), &Value::Text("dog".into()));
    assert_eq!(at(&s, &["rows", "1", "year"]), &Value::Int(2025));
    assert_eq!(at(&s, &["rows", "2"]), &Value::Null);
    let (_, s) = n.call(Some(ROOT), "call_years", r#"{"from":2023,"n":1}"#);
    assert_eq!(at(&s, &["rows", "0", "title"]), &Value::Text("fox".into()));
    // Refused as `/query` refuses the call, for the model to correct.
    for (args, status) in [
        (r#"{"from":"2024"}"#, 400),
        (r#"{}"#, 400),
        (r#"{"from":2024,"to":2025}"#, 400),
    ] {
        let (err, s) = n.call(Some(ROOT), "call_years", args);
        assert!(err, "{args}: {s:?}");
        assert_eq!(at(&s, &["status"]), &Value::Int(status), "{args}: {s:?}");
    }
    // One the list leaves out is the tool no statement is: a protocol error.
    for tool in ["call_nope", "call_mine", "call_stamp", "call_"] {
        let a = n.modern(
            Some(ROOT),
            3,
            "tools/call",
            &format!(r#"{{"name":"{tool}","arguments":{{}}}}"#),
        );
        assert_eq!(error_code(&a), -32602, "{tool}: {}", a.body);
    }
    // With --mcp-write, the statements that write; an insert's alone adds.
    let w = start(Options {
        write: true,
        ..opts()
    });
    define(&w, STATEMENTS);
    for (tool, args) in [
        ("query", r#"{"query":"call years {from: 2024}"}"#),
        ("write", r#"{"statement":"call stamp {x: 1}"}"#),
    ] {
        let (err, s) = w.call(Some(ROOT), tool, args);
        assert!(err, "{tool}: {s:?}");
        assert!(text(at(&s, &["error"])).contains("its own tool"), "{s:?}");
    }
    let tools = listed(&w, ROOT);
    for (name, _) in &tools {
        let ok = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        assert!(ok, "{name}");
    }
    let stamp = named(&tools, "call_stamp").expect("call_stamp");
    assert!(named(&tools, "call_grow").is_some() && named(&tools, "call_mine").is_none());
    assert_eq!(
        at(stamp, &["annotations"]),
        &fennec_core::json::parse_json(
            r#"{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}"#
        )
        .unwrap()
    );
    let (err, s) = w.call(Some(ROOT), "call_stamp", r#"{"x":7}"#);
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "x"]), &Value::Int(7));
    // A handshake client lists and calls them alike.
    let l = w.legacy(Some("2025-11-25"), 4, "tools/list", "{}");
    assert!(l.body.contains(r#""name":"call_stamp""#), "{}", l.body);
    let c = w.legacy(
        Some("2025-11-25"),
        5,
        "tools/call",
        r#"{"name":"call_years","arguments":{"from":2025}}"#,
    );
    assert!(c.body.contains(r#""title":"cat""#), "{}", c.body);
}

/// A statement's tool's schemas say what its call reads and what the
/// server writes: an argument's timestamp as ISO 8601 text or epoch
/// milliseconds, both read; an answer's list's elements `null` too whatever
/// the list's own `required` -- typed as the list's, a required `[text]`
/// holding `["a", null]` failed the official clients' whole call -- a
/// nullable point typed, and a refusal's members beside the answer's.
#[test]
fn a_statement_tool_s_schemas_admit_what_the_server_writes() {
    let n = start(opts());
    define(
        &n,
        &[
            "create collection shelves (tags [text] required, grid [[int]], at geo, made timestamp)",
            "put shelves [{tags: ['a', null], grid: [[1, null], null], at: null, made: '2026-01-02T03:04:05Z'}]",
            "create statement since($from timestamp) as get shelves select tags, grid, at, made where made >= $from",
        ],
    );
    let tools = listed(&n, ROOT);
    let since = named(&tools, "call_since").expect("call_since");
    let json = |t: &str| fennec_core::json::parse_json(t).unwrap();
    assert_eq!(
        at(since, &["inputSchema", "properties", "from"]),
        &json(
            r#"{"type":["string","integer"],"format":"date-time","description":"timestamp (ISO 8601 text or epoch milliseconds)"}"#
        )
    );
    let item = at(
        since,
        &["outputSchema", "properties", "rows", "items", "properties"],
    );
    assert_eq!(
        item,
        &json(
            r#"{"tags":{"type":"array","items":{"type":["string","null"]}},
                "grid":{"type":["array","null"],"items":{"type":["array","null"],"items":{"type":["integer","null"]}}},
                "at":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},
                "made":{"type":["string","null"]}}"#
        )
    );
    for from in [r#""2026-01-01T00:00:00Z""#, "1767225600000"] {
        let (err, s) = n.call(Some(ROOT), "call_since", &format!(r#"{{"from":{from}}}"#));
        assert!(!err, "{from}: {s:?}");
        assert_eq!(
            at(&s, &["rows", "0", "tags"]),
            &json(r#"["a", null]"#),
            "{from}: {s:?}"
        );
    }
    // A refusal: the members the schema's second branch requires.
    let (err, s) = n.call(Some(ROOT), "call_since", r#"{"from":"soon"}"#);
    assert!(err, "{s:?}");
    assert!(matches!(at(&s, &["error"]), Value::Text(_)), "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(400), "{s:?}");
}

/// A statement's tool is held to `--mcp-max-rows` and `--mcp-max-bytes`
/// where `/query`'s path answers it: one that writes before its block
/// lands -- past them, refused (413) and put back, so a model is never told
/// half an answer nor leaves a write it was not told of -- and one that
/// reads as it reads.
#[test]
fn a_call_tool_past_its_bound_is_refused_and_its_writes_put_back() {
    let n = start(Options {
        write: true,
        max_rows: 2,
        max_bytes: 120,
        ..opts()
    });
    define(&n, STATEMENTS);
    let count = |c: &str| {
        let auth = format!("Bearer {ROOT}");
        let body = format!(r#"{{"query":"get {c} count"}}"#);
        let a = n.post_raw("POST", "/query", &[("Authorization", &auth)], &body);
        int(at(&a.json(), &["0", "count"]))
    };
    // 42 and 1: two rows, within the bound.
    let (err, s) = n.call(Some(ROOT), "call_grow", r#"{"x":1}"#);
    assert!(!err, "{s:?}");
    assert_eq!(count("secrets"), 2);
    // A third row is past it: refused, and the insert put back.
    let (err, s) = n.call(Some(ROOT), "call_grow", r#"{"x":2}"#);
    assert!(err, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(413));
    assert!(text(at(&s, &["error"])).contains("--mcp-max-rows"), "{s:?}");
    assert_eq!(count("secrets"), 2);
    // An answer past the bytes, the same.
    let (err, s) = n.call(Some(ROOT), "call_pad", r#"{"t":"short"}"#);
    assert!(!err, "{s:?}");
    let long = "x".repeat(200);
    let (err, s) = n.call(Some(ROOT), "call_pad", &format!(r#"{{"t":"{long}"}}"#));
    assert!(err && int(at(&s, &["status"])) == 413, "{s:?}");
    assert!(
        text(at(&s, &["error"])).contains("--mcp-max-bytes"),
        "{s:?}"
    );
    assert_eq!(count("pads"), 1);
    // A read past the rows is refused as it reads; a client's call through
    // `/query` is answered whole, held to no tool's bound.
    define(&n, &["put docs {title: 'owl', year: 2026, owner: 'carol'}"]);
    let (err, s) = n.call(Some(ROOT), "call_years", r#"{"from":2023,"n":3}"#);
    assert!(err && int(at(&s, &["status"])) == 413, "{s:?}");
    let auth = format!("Bearer {ROOT}");
    let a = n.post_raw(
        "POST",
        "/query",
        &[("Authorization", &auth)],
        r#"{"query":"call years {from: 2023, n: 3}"}"#,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(at(&a.json(), &["2", "title"]), &Value::Text("cat".into()));
    let a = n.post_raw(
        "POST",
        "/query",
        &[("Authorization", &auth)],
        r#"{"query":"call grow {x: 3}"}"#,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(count("secrets"), 3);
}

/// A scoped token's agent is handed the statements a `call` line grants
/// it, calls them as itself -- its claims the statement's -- and is told of
/// no other: an ungranted one is the unknown tool a missing one is.
#[test]
fn a_scoped_agent_calls_what_its_policy_grants() {
    let policy = "\
docs         read  where owner = $jwt.sub
years, mine  call
";
    let access = Arc::new(Access::new(SECRET, policy).unwrap());
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(access),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
        DOCS,
    );
    define(&n, STATEMENTS);
    let alice = n.token(r#"{"sub":"alice"}"#);
    let tools = listed(&n, &alice);
    let calls: Vec<&str> = tools
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| n.starts_with("call_"))
        .collect();
    assert_eq!(calls, ["call_mine", "call_years"]);
    let (err, s) = n.call(Some(&alice), "call_mine", "{}");
    assert!(!err, "{s:?}");
    assert_eq!(
        at(&s, &["rows"]),
        &fennec_core::json::parse_json(r#"[{"title":"fox"},{"title":"cat"}]"#).unwrap()
    );
    // The statement's authority: rows of every owner, which its `get docs`
    // would not show it.
    let (err, s) = n.call(Some(&alice), "call_years", r#"{"from":2024}"#);
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "title"]), &Value::Text("dog".into()));
    let a = n.modern(
        Some(&alice),
        3,
        "tools/call",
        r#"{"name":"call_stamp","arguments":{"x":1}}"#,
    );
    assert_eq!(error_code(&a), -32602, "{}", a.body);
    // A token granted `mine` that lacks the claim it declares -- held as
    // `null`, `""`, of another type or not at all -- may never call it, so
    // it is told nothing of its arguments: no tool, the unknown one.
    for claims in [
        r#"{"sub":null}"#,
        r#"{"sub":""}"#,
        r#"{"sub":{"id":1}}"#,
        "{}",
    ] {
        let t = n.token(claims);
        let tools = listed(&n, &t);
        assert!(named(&tools, "call_years").is_some(), "{claims}");
        assert!(named(&tools, "call_mine").is_none(), "{claims}");
        let a = n.modern(
            Some(&t),
            4,
            "tools/call",
            r#"{"name":"call_mine","arguments":{}}"#,
        );
        assert_eq!(error_code(&a), -32602, "{claims}: {}", a.body);
    }
}

/// Whether a statement's tool writes is asked again under the lock its call
/// runs under, never apart from it: a statement listed as a read, made
/// again as one that writes between the tool list's question and the
/// call's lock, is refused where the session takes no writes
/// (`--mcp-write`) -- never run, at whichever lock the call met it.
#[test]
fn a_tool_listed_as_a_read_never_writes_once_its_statement_does() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    let n = Arc::new(start(opts()));
    let reads = "create statement flip() public as get marks select id, v where v = 0";
    let writes = "create statement flip() public as insert marks {v: 1} returning id, v";
    define(&n, &["create collection marks (v int)", reads]);
    assert!(named(&listed(&n, ROOT), "call_flip").is_some());
    let line = |q: &str| {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, q);
        body + "}"
    };
    let stop = Arc::new(AtomicBool::new(false));
    let flipper = {
        let (stop, n) = (Arc::clone(&stop), Arc::clone(&n));
        let (reads, writes) = (line(reads), line(writes));
        let drop = line("drop statement flip");
        std::thread::spawn(move || {
            let auth = format!("Bearer {ROOT}");
            let mut i = 0;
            while !stop.load(Relaxed) {
                i += 1;
                let next = if i % 2 == 1 { &writes } else { &reads };
                let batch = format!("{drop}\n{next}");
                let a = n.post_raw("POST", "/batch", &[("Authorization", &auth)], &batch);
                assert_eq!(a.status, 200, "{}", a.body);
            }
        })
    };
    // Called until the swap has landed between the question and the lock
    // twice -- a refusal here, a write had it been asked apart from the
    // lock -- which a call in a hundred or so meets; the count of calls
    // bounds only that wait.
    let refused = Arc::new(AtomicUsize::new(0));
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let (n, refused) = (Arc::clone(&n), Arc::clone(&refused));
            std::thread::spawn(move || {
                for i in 0..2000 {
                    if refused.load(Relaxed) >= 2 {
                        break;
                    }
                    let a = n.modern(
                        Some(ROOT),
                        i,
                        "tools/call",
                        r#"{"name":"call_flip","arguments":{}}"#,
                    );
                    assert_eq!(a.status, 200, "{}", a.body);
                    let v = a.json();
                    // One that writes when the call asked: no tool.
                    if at(&v, &["error"]) != &Value::Null {
                        assert_eq!(error_code(&a), -32602, "{}", a.body);
                        continue;
                    }
                    let r = at(&v, &["result"]);
                    if at(r, &["isError"]) == &Value::Bool(true) {
                        let why = text(at(r, &["content", "0", "text"]));
                        assert!(why.contains("--mcp-write"), "{why}");
                        refused.fetch_add(1, Relaxed);
                        continue;
                    }
                    assert_eq!(
                        at(r, &["structuredContent", "rows"]),
                        &Value::List(Vec::new()),
                        "a tool with no --mcp-write wrote: {}",
                        a.body
                    );
                }
            })
        })
        .collect();
    let joined: Vec<_> = callers.into_iter().map(|c| c.join()).collect();
    stop.store(true, Relaxed);
    flipper.join().unwrap();
    for j in joined {
        j.unwrap();
    }
    let auth = format!("Bearer {ROOT}");
    let count = line("get marks count");
    let a = n.post_raw("POST", "/query", &[("Authorization", &auth)], &count);
    assert!(a.body.contains(r#""count":0"#), "{}", a.body);
    assert!(refused.load(Relaxed) >= 2, "no swap met a call's lock");
}

fn setup(db: &mut Database, sql: &[&str]) {
    for s in sql {
        db.execute(&fennec_ql::parse_one(s).unwrap()).unwrap();
    }
}

const DOCS: &[&str] = &[
    "create collection docs (title text, body text @text, embed vector<3> @hnsw(cosine), year int, owner text @hash)",
    "put docs [{title: \"fox\", body: \"the quick brown fox jumps\", embed: [1, 0, 0], year: 2023, owner: \"alice\"}, \
     {title: \"dog\", body: \"a lazy dog sleeps all day\", embed: [0, 1, 0], year: 2024, owner: \"bob\"}, \
     {title: \"cat\", body: \"the cat watches the fox\", embed: [0.9, 0.1, 0], year: 2025, owner: \"alice\"}]",
    "create collection secrets (x int)",
    "put secrets {x: 42}",
];

/// Calls a test makes are not held to a rate unless the test asks: the
/// buckets are the process's, and every unscoped test shares one.
fn opts() -> Options {
    Options {
        calls_per_sec: 0,
        ..Options::default()
    }
}

struct Node {
    port: u16,
    access: Option<Arc<Access>>,
}

fn serve(cfg: Config, sql: &[&str]) -> Node {
    fennec_http::audit::set_delay(0);
    let mut db = Database::new();
    // As a file's server whose scheduler watches it: a test defines a
    // scheduled statement to find it no tool.
    db.allow_schedules();
    setup(&mut db, sql);
    let access = cfg.access.clone();
    let server = Server::new(
        Arc::new(RwLock::new(db)),
        Config {
            addr: "127.0.0.1:0".into(),
            ..cfg
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, access }
}

/// A server with a token, MCP on with `o`.
fn start(o: Options) -> Node {
    serve(
        Config {
            token: Some(ROOT.into()),
            mcp: Some(Arc::new(o)),
            ..Config::default()
        },
        DOCS,
    )
}

const POLICY: &str = "\
docs     read,write  where owner = $jwt.sub
memories read,write  where owner = $jwt.sub
";

fn start_scoped(o: Options) -> Node {
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(access),
            mcp: Some(Arc::new(o)),
            ..Config::default()
        },
        DOCS,
    )
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        fennec_core::json::parse_json(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }
}

/// `v`'s member at `path`, `Null` where there is none.
fn at<'a>(v: &'a Value, path: &[&str]) -> &'a Value {
    static NULL: Value = Value::Null;
    let mut v = v;
    for p in path {
        v = match v {
            Value::Object(m) => m.iter().find(|(k, _)| k == p).map_or(&NULL, |(_, x)| x),
            Value::List(items) => p
                .parse::<usize>()
                .ok()
                .and_then(|i| items.get(i))
                .unwrap_or(&NULL),
            _ => &NULL,
        };
    }
    v
}

fn text(v: &Value) -> &str {
    match v {
        Value::Text(t) => t,
        other => panic!("not text: {other:?}"),
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        other => panic!("not an int: {other:?}"),
    }
}

impl Node {
    fn token(&self, claims: &str) -> String {
        self.access
            .as_ref()
            .expect("a server with tokens")
            .mint(claims)
            .unwrap()
    }

    /// A raw request to the endpoint.
    fn post_raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut head = format!("{method} {path} HTTP/1.1\r\n");
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            head.push_str(&format!("Host: 127.0.0.1:{}\r\n", self.port));
        }
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!(
            "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        s.write_all(head.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        Answer {
            status: head[9..12].parse().unwrap(),
            head: head.to_string(),
            body: body.to_string(),
        }
    }

    /// A 2026-07-28 request, with the headers its binding mirrors.
    fn modern(&self, token: Option<&str>, id: i64, method: &str, params: &str) -> Answer {
        self.modern_at("/_mcp", token, id, method, params)
    }

    fn modern_at(
        &self,
        path: &str,
        token: Option<&str>,
        id: i64,
        method: &str,
        params: &str,
    ) -> Answer {
        self.modern_with(path, token, id, method, params, &[])
    }

    /// [`Self::modern_at`], `extra` headers sent beside.
    fn modern_with(
        &self,
        path: &str,
        token: Option<&str>,
        id: i64,
        method: &str,
        params: &str,
        extra: &[(&str, &str)],
    ) -> Answer {
        let meta = format!(
            r#""_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/clientCapabilities":{{}},"io.modelcontextprotocol/clientInfo":{{"name":"test","version":"1"}}}}"#
        );
        let params = match params.trim() {
            "" | "{}" => format!("{{{meta}}}"),
            p => format!("{},{meta}}}", &p[..p.len() - 1]),
        };
        let body =
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        let name =
            fennec_core::json::parse_json(&params)
                .ok()
                .and_then(|p| match at(&p, &["name"]) {
                    Value::Text(t) => Some(t.clone()),
                    _ => None,
                });
        let auth = token.map(|t| format!("Bearer {t}"));
        let mut headers = vec![("MCP-Protocol-Version", MODERN), ("Mcp-Method", method)];
        if let (Some(n), "tools/call") = (&name, method) {
            headers.push(("Mcp-Name", n.as_str()));
        }
        if let Some(a) = &auth {
            headers.push(("Authorization", a.as_str()));
        }
        headers.extend_from_slice(extra);
        self.post_raw("POST", path, &headers, &body)
    }

    /// A tool's call, its result's members back: `isError` and what it
    /// answered.
    fn call(&self, token: Option<&str>, tool: &str, args: &str) -> (bool, Value) {
        let a = self.modern(
            token,
            7,
            "tools/call",
            &format!(r#"{{"name":"{tool}","arguments":{args}}}"#),
        );
        assert_eq!(a.status, 200, "{}", a.body);
        let v = a.json();
        let r = at(&v, &["result"]).clone();
        assert_eq!(
            at(&r, &["resultType"]),
            &Value::Text("complete".into()),
            "{}",
            a.body
        );
        let error = at(&r, &["isError"]) == &Value::Bool(true);
        // The text a model reads is the structured content, written out.
        let shown = text(at(&r, &["content", "0", "text"]));
        let structured = at(&r, &["structuredContent"]).clone();
        if !error {
            assert_eq!(fennec_core::json::parse_json(shown).unwrap(), structured);
        }
        (error, structured)
    }

    /// A handshake revision's request, `version` in its header.
    fn legacy(&self, version: Option<&str>, id: i64, method: &str, params: &str) -> Answer {
        let body =
            format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        let auth = format!("Bearer {ROOT}");
        let mut headers = vec![("Authorization", auth.as_str())];
        if let Some(v) = version {
            headers.push(("MCP-Protocol-Version", v));
        }
        self.post_raw("POST", "/_mcp", &headers, &body)
    }
}

fn error_code(a: &Answer) -> i64 {
    int(at(&a.json(), &["error", "code"]))
}

/// An agent is told how a text and a name are written before it writes one, in
/// the instructions and by both tools that take a statement: SQL's order, which
/// models write, reads a double-quoted word as a column, and told that double
/// quotes are text two of ours wrote `SET status = "paid"`, which is refused.
#[test]
fn an_agent_is_told_how_a_text_and_a_name_are_written() {
    let n = start(Options {
        write: true,
        ..opts()
    });
    let v = n.modern(Some(ROOT), 1, "server/discover", "{}").json();
    let mut said = vec![text(at(&v, &["result", "instructions"])).to_string()];
    for (name, tool) in listed(&n, ROOT) {
        if ["query", "write"].contains(&name.as_str()) {
            said.push(text(at(&tool, &["description"])).to_string());
        }
    }
    assert_eq!(said.len(), 3);
    for told in &said {
        assert!(told.contains("in single quotes"), "{told}");
        assert!(told.contains("a name without quotes"), "{told}");
    }
    // Written so it runs, and as they wrote it the refusal says how.
    let read = r#"{"query":"SELECT title FROM docs WHERE title = 'fox'"}"#;
    let (err, s) = n.call(Some(ROOT), "query", read);
    assert!(!err, "{s:?}");
    assert_eq!(int(at(&s, &["count"])), 1);
    let set = |value: &str| {
        let text = format!("UPDATE docs SET title = {value} WHERE title = 'fox'");
        let mut args = String::from("{\"statement\":");
        fennec_core::json::escape_into(&mut args, &text);
        args.push('}');
        n.call(Some(ROOT), "write", &args)
    };
    let (err, s) = set("\"paid\"");
    assert!(err, "{s:?}");
    assert!(format!("{s:?}").contains("'paid' for the text"), "{s:?}");
    let (err, s) = set("'paid'");
    assert!(!err, "{s:?}");
}

#[test]
fn a_2026_client_discovers_lists_and_calls_every_reading_tool() {
    let n = start(opts());
    let d = n.modern(Some(ROOT), 1, "server/discover", "{}");
    assert_eq!(d.status, 200, "{}", d.body);
    let v = d.json();
    assert_eq!(at(&v, &["id"]), &Value::Int(1));
    assert_eq!(text(at(&v, &["result", "supportedVersions", "0"])), MODERN);
    assert_eq!(text(at(&v, &["result", "resultType"])), "complete");
    assert_eq!(
        text(at(
            &v,
            &[
                "result",
                "_meta",
                "io.modelcontextprotocol/serverInfo",
                "name"
            ]
        )),
        "fennecdb"
    );
    assert!(text(at(&v, &["result", "instructions"])).contains("schema"));
    // No session is made, and none is echoed.
    assert!(
        !d.head.to_ascii_lowercase().contains("mcp-session-id"),
        "{}",
        d.head
    );

    let l = n.modern(Some(ROOT), 2, "tools/list", "{}");
    let v = l.json();
    let names: Vec<&str> = match at(&v, &["result", "tools"]) {
        Value::List(t) => t.iter().map(|t| text(at(t, &["name"]))).collect(),
        other => panic!("{other:?}"),
    };
    // The writing tools are off unless the server is told.
    assert_eq!(names, ["schema", "search", "query", "get"]);
    assert_eq!(at(&v, &["result", "ttlMs"]), &Value::Int(300_000));
    assert_eq!(
        at(&v, &["result", "tools", "1", "inputSchema", "type"]),
        &Value::Text("object".into())
    );

    let (err, s) = n.call(Some(ROOT), "schema", "{}");
    assert!(!err);
    let fennecql = text(at(&s, &["fennecql"]));
    assert!(
        fennecql.contains("create collection docs (title text, body text @text"),
        "{fennecql}"
    );
    assert_eq!(at(&s, &["collections", "0", "rows"]), &Value::Int(3));

    // By words: the snippet marks them; by an embedding; both, fused.
    let (err, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"fox"}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["count"]), &Value::Int(2));
    assert!(text(at(&s, &["rows", "0", "snippet"])).contains("**fox**"));
    assert!(matches!(at(&s, &["rows", "0", "_score"]), Value::Float(_)));
    // Vectors stay out of the rows.
    assert_eq!(at(&s, &["rows", "0", "embed"]), &Value::Null);
    let (_, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","vector":[0,1,0],"limit":1}"#,
    );
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "dog");
    // A word misspelt, and one begun, found when asked for, the snippet
    // marking the word the index holds.
    let (_, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"wtches"}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(0), "{s:?}");
    let (err, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"wtches","fuzzy":true}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "cat");
    assert!(text(at(&s, &["rows", "0", "snippet"])).contains("**watches**"));
    let (_, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"lazy slee","prefix":true}"#,
    );
    assert_eq!(
        text(at(&s, &["rows", "0", "snippet"])),
        "a **lazy** dog **sleeps** all day"
    );
    let (err, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"fox","fuzzy":"yes"}"#,
    );
    assert!(
        err && format!("{s:?}").contains("is true or false"),
        "{s:?}"
    );
    let (_, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"fox","vector":[1,0,0],"filter":"year >= $1","params":[2024],"fields":["title"]}"#,
    );
    // The words find the cat alone past 2024, the embedding the dog too.
    assert_eq!(at(&s, &["count"]), &Value::Int(2), "{s:?}");
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "cat");
    assert_eq!(text(at(&s, &["rows", "1", "title"])), "dog");
    assert_eq!(at(&s, &["rows", "0", "year"]), &Value::Null);

    let (_, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get docs where year < $1 order year","params":[2025]}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(2));
    assert_eq!(at(&s, &["rows", "0", "embed"]), &Value::Null);
    let (_, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get docs order year limit 1","include_vectors":true}"#,
    );
    assert!(matches!(at(&s, &["rows", "0", "embed"]), Value::List(_)));
    let (_, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get docs select owner, count(*) group owner"}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(2));
    let (_, s) = n.call(Some(ROOT), "query", r#"{"query":"get docs count"}"#);
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(3), "{s:?}");

    let (_, s) = n.call(Some(ROOT), "get", r#"{"collection":"docs","ids":[2,99]}"#);
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "dog");
    assert_eq!(at(&s, &["missing", "0"]), &Value::Int(99));
}

#[test]
fn what_a_tool_refuses_comes_back_for_the_model_to_correct() {
    let n = start(opts());
    let refused = |tool: &str, args: &str, has: &str| {
        let (err, s) = n.call(Some(ROOT), tool, args);
        assert!(err, "{tool} {args}: {s:?}");
        let why = text(at(&s, &["error"]));
        assert!(why.contains(has), "{tool} {args}: {why}");
        int(at(&s, &["status"]))
    };
    refused(
        "search",
        r#"{"collection":"docs"}"#,
        "takes `text`, `vector` or both",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","limt":3}"#,
        "no argument `limt`",
    );
    refused(
        "search",
        r#"{"collection":"docs","vector":[1,0]}"#,
        "holds vector<3>",
    );
    refused(
        "search",
        r#"{"collection":"nope","text":"x"}"#,
        "no collection `nope`",
    );
    refused(
        "search",
        r#"{"collection":"docs; del docs","text":"x"}"#,
        "cannot be written",
    );
    refused(
        "search",
        r#"{"collection":"secrets","text":"x"}"#,
        "no @text field",
    );
    // A filter is a condition, and nothing it holds closes on the
    // statement around it.
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"year > 1 limit 99"}"#,
        "condition alone",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"year > 1) or (1 = 1"}"#,
        "condition alone",
    );
    // Nor is a second condition read in the first's place.
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"year > 1 where year < 9"}"#,
        "`where` is written once",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"year = $2","params":[1]}"#,
        "the filter names $2, and `params` holds 1 value",
    );
    // Its values are counted as a query's are.
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"title != '$1'","params":["a"]}"#,
        "`params` holds 1 value, and the filter does not name $1: in quotes, `'$1'` is a text",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"title != '$1' and year > $2","params":["a",0]}"#,
        "`params` holds 2 values, and the filter does not name $1",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"year > $2","params":[[],0,1]}"#,
        "`params` holds 3 values, and the filter does not name $3",
    );
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","params":["a"]}"#,
        "`params` holds 1 value, and there is no filter to name $1",
    );
    // SQL's quoted column is no text of a filter, and a text worked out beside a
    // field is one.
    refused(
        "search",
        r#"{"collection":"docs","text":"fox","filter":"lower(\"title\") = $1","params":["a"]}"#,
        "`title`, not \"title\": double quotes make text here",
    );
    for args in [
        r#"{"collection":"docs","text":"fox","filter":"title != lower(\"A\")"}"#,
        r#"{"collection":"docs","text":"fox","filter":"year > $2","params":[[],0]}"#,
        r#"{"collection":"docs","text":"fox","params":[[]]}"#,
    ] {
        let (err, s) = n.call(Some(ROOT), "search", args);
        assert!(!err, "{args}: {s:?}");
        assert!(int(at(&s, &["count"])) > 0, "{args}: {s:?}");
    }
    refused("query", r#"{"query":"del docs"}"#, "query runs reads");
    refused("query", r#"{"query":"get docs where"}"#, "");
    // A value no `$n` names is one the model meant for a place.
    refused(
        "query",
        r#"{"query":"get docs where title = '$1'","params":["fox"]}"#,
        "1 parameter was given and the text does not name `$1`",
    );
    // A field compared with a value of another kind holds for every row or
    // for none, which a model reads as an answer.
    for op in ["<", "=", "!="] {
        let filter = format!(r#"year {op} $1","params":["2024"]}}"#);
        refused(
            "query",
            &format!(r#"{{"query":"get docs where {filter}"#),
            &format!(
                "`year` is int, and $1 is text: `{op}` between them holds for every row or for none"
            ),
        );
        refused(
            "search",
            &format!(r#"{{"collection":"docs","text":"fox","filter":"{filter}"#),
            "`year` is int, and",
        );
    }
    refused("get", r#"{"collection":"docs","ids":["a"]}"#, "row ids");
    assert_eq!(refused("query", r#"{"query":"get nope"}"#, "nope"), 404);
    // A number no `f32` holds is refused naming its element, as a write
    // and `near` refuse it: made an infinity, it went on as `null`.
    let huge = "`vector`, element 0: a vector's component is a number at most 3.4028235e38";
    refused(
        "search",
        r#"{"collection":"docs","vector":[1e300,0,0]}"#,
        huge,
    );
    // A flag is true or false, never read as false from another type.
    refused(
        "query",
        r#"{"query":"get docs","include_vectors":"yes"}"#,
        "`include_vectors` is true or false",
    );
    let m = start(Options {
        memory: Some("memories".into()),
        ..opts()
    });
    for (tool, args) in [
        ("remember", r#"{"text":"a","vector":[1e300,0,0]}"#),
        ("recall", r#"{"vector":[1e300,0,0]}"#),
    ] {
        let (err, s) = m.call(Some(ROOT), tool, args);
        assert!(err, "{tool}: {s:?}");
        assert!(text(at(&s, &["error"])).contains(huge), "{tool}: {s:?}");
        assert_eq!(at(&s, &["status"]), &Value::Int(400), "{tool}: {s:?}");
    }
    // Refused before anything was made of it: no memory collection.
    let (err, s) = m.call(Some(ROOT), "query", r#"{"query":"get memories"}"#);
    assert!(err && at(&s, &["status"]) == &Value::Int(404), "{s:?}");

    // An unknown tool is the protocol's error, not the tool's.
    let a = n.modern(
        Some(ROOT),
        3,
        "tools/call",
        r#"{"name":"write","arguments":{}}"#,
    );
    assert_eq!(error_code(&a), -32602, "{}", a.body);
    assert!(a.body.contains("Unknown tool: write"));
}

#[test]
fn an_answer_past_its_bound_is_refused_never_cut() {
    let o = Options {
        max_rows: 10,
        max_bytes: 2_000,
        ..opts()
    };
    let mut sql: Vec<String> = DOCS.iter().map(|s| s.to_string()).collect();
    sql.push("create collection many (n int, pad text)".into());
    let rows: Vec<String> = (0..25)
        .map(|i| format!("{{n: {i}, pad: \"{}\"}}", "x".repeat(200)))
        .collect();
    sql.push(format!("put many [{}]", rows.join(", ")));
    // Five children of each of the first three: a join's fifteen rows.
    sql.push("create collection kids (parent int @hash, k int)".into());
    let kids: Vec<String> = (0..15)
        .map(|i| format!("{{parent: {}, k: {i}}}", 1 + i / 5))
        .collect();
    sql.push(format!("put kids [{}]", kids.join(", ")));
    let sql: Vec<&str> = sql.iter().map(String::as_str).collect();
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            mcp: Some(Arc::new(o)),
            ..Config::default()
        },
        &sql,
    );
    let (err, s) = n.call(Some(ROOT), "query", r#"{"query":"get many select n"}"#);
    assert!(err, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(413));
    assert!(text(at(&s, &["error"])).contains("more than 10 rows"));
    // A limit past the bound is refused the same way; one inside it is
    // answered whole; a count is one row.
    let (err, _) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get many select n limit 50"}"#,
    );
    assert!(err);
    let (err, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get many select n limit $1","params":[10]}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["count"]), &Value::Int(10));
    let (err, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get many where n > 20 select n"}"#,
    );
    assert!(!err);
    assert_eq!(at(&s, &["count"]), &Value::Int(4));
    let (_, s) = n.call(Some(ROOT), "query", r#"{"query":"get many count"}"#);
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(25));
    // A join's rows are its flat ones: three parents' fifteen rows are
    // past the bound, which counted the parents and answered them all.
    let join = "SELECT m.n, k.k FROM many m JOIN kids k ON k.parent = m.id";
    let (err, s) = n.call(Some(ROOT), "query", &format!(r#"{{"query":"{join}"}}"#));
    assert!(err, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(413));
    let (err, s) = n.call(
        Some(ROOT),
        "query",
        &format!(r#"{{"query":"{join} ORDER BY m.n LIMIT 8"}}"#),
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["count"]), &Value::Int(8));
    // Ten rows of 200 bytes and more: past 2 000 bytes.
    let (err, s) = n.call(Some(ROOT), "query", r#"{"query":"get many limit 10"}"#);
    assert!(err);
    assert!(
        text(at(&s, &["error"])).contains("past this server's bound of 2000"),
        "{s:?}"
    );
    let (err, s) = n.call(
        Some(ROOT),
        "search",
        r#"{"collection":"docs","text":"fox","limit":11}"#,
    );
    assert!(err && text(at(&s, &["error"])).contains("between 1 and 10"));
    let ids: Vec<String> = (1..=11).map(|i| i.to_string()).collect();
    let (err, s) = n.call(
        Some(ROOT),
        "get",
        &format!(r#"{{"collection":"many","ids":[{}]}}"#, ids.join(",")),
    );
    assert!(err && int(at(&s, &["status"])) == 413);
    // Ten rows the row bound holds, past the bytes: the counted writer
    // stops at the row that passed them, its size never written whole.
    let (err, s) = n.call(
        Some(ROOT),
        "get",
        &format!(r#"{{"collection":"many","ids":[{}]}}"#, ids[..10].join(",")),
    );
    assert!(err && int(at(&s, &["status"])) == 413, "{s:?}");
    assert!(
        text(at(&s, &["error"])).contains("more than 2000 bytes"),
        "{s:?}"
    );
}

#[test]
fn a_scoped_token_s_agent_sees_what_its_query_sees() {
    let n = start_scoped(Options {
        write: true,
        memory: Some("memories".into()),
        ..opts()
    });
    let alice = n.token(r#"{"sub":"alice"}"#);
    let bob = n.token(r#"{"sub":"bob"}"#);
    // Its own collections alone, and no count of the rows it may not read.
    let (_, s) = n.call(Some(&alice), "schema", "{}");
    let fennecql = text(at(&s, &["fennecql"]));
    assert!(
        fennecql.contains("collection docs") && !fennecql.contains("secrets"),
        "{fennecql}"
    );
    assert_eq!(at(&s, &["collections", "0", "rows"]), &Value::Null);
    let (err, s) = n.call(Some(&alice), "schema", r#"{"collection":"secrets"}"#);
    assert!(err && text(at(&s, &["error"])).contains("no collection `secrets`"));

    let (_, s) = n.call(
        Some(&alice),
        "search",
        r#"{"collection":"docs","text":"fox dog cat"}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(2), "{s:?}");
    let (_, s) = n.call(
        Some(&bob),
        "search",
        r#"{"collection":"docs","vector":[1,0,0],"limit":5}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(1));
    assert_eq!(text(at(&s, &["rows", "0", "owner"])), "bob");
    let (_, s) = n.call(Some(&bob), "query", r#"{"query":"get docs"}"#);
    assert_eq!(at(&s, &["count"]), &Value::Int(1));
    let (_, s) = n.call(Some(&bob), "get", r#"{"collection":"docs","ids":[1,2,3]}"#);
    assert_eq!(at(&s, &["count"]), &Value::Int(1));
    assert_eq!(
        at(&s, &["missing"]),
        &Value::List(vec![Value::Int(1), Value::Int(3)])
    );
    let (err, _) = n.call(Some(&bob), "query", r#"{"query":"get secrets"}"#);
    assert!(err);
    // Its rules are asked of a row before the query's own terms: one
    // failing over alice's row says nothing of what it holds.
    for pivot in ["m", "z"] {
        let q = format!(
            r#"{{"query":"get docs where id = 1 and 1 / (case when body >= '{pivot}' then 0 else 1 end) = 1"}}"#
        );
        let (err, s) = n.call(Some(&bob), "query", &q);
        assert!(!err, "{pivot}: {s:?}");
        assert_eq!(at(&s, &["count"]), &Value::Int(0), "{pivot}");
    }
    // Nor is it told a plan, which counts the rows they hide.
    let (err, s) = n.call(Some(&bob), "query", r#"{"query":"explain get docs"}"#);
    assert!(err && int(at(&s, &["status"])) == 403, "{s:?}");
    assert!(
        text(at(&s, &["error"])).contains("`explain` is the server token's"),
        "{s:?}"
    );
    let (err, s) = n.call(Some(ROOT), "query", r#"{"query":"explain get docs"}"#);
    assert!(!err, "{s:?}");

    // A write is held to the rules as the row it writes: bob's put is
    // his, and alice's row is not his to change.
    let (err, s) = n.call(
        Some(&bob),
        "write",
        r#"{"statement":"insert docs {title: $1}","params":["mine"]}"#,
    );
    assert!(!err, "{s:?}");
    let (_, s) = n.call(
        Some(&bob),
        "query",
        r#"{"query":"get docs where title = 'mine' select owner"}"#,
    );
    assert_eq!(text(at(&s, &["rows", "0", "owner"])), "bob");
    let (err, s) = n.call(
        Some(&bob),
        "write",
        r#"{"statement":"set docs {title: 'taken'} where id = 1 require 1"}"#,
    );
    assert!(err, "{s:?}");
    let (_, s) = n.call(Some(ROOT), "get", r#"{"collection":"docs","ids":[1]}"#);
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "fox");
    // Schema changes are nobody's over MCP, the server's token's neither.
    let (err, s) = n.call(
        Some(ROOT),
        "write",
        r#"{"statement":"drop collection docs"}"#,
    );
    assert!(err && int(at(&s, &["status"])) == 403, "{s:?}");

    // Memories: the collection is the server token's to make, then each
    // user keeps and recalls their own.
    let (err, s) = n.call(Some(&alice), "remember", r#"{"text":"alice likes tabs"}"#);
    assert!(err, "{s:?}");
    assert!(text(at(&s, &["error"])).contains("create collection if not exists memories"));
    let (err, s) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"the server keeps its notes"}"#,
    );
    assert!(!err, "{s:?}");
    let (err, _) = n.call(
        Some(&alice),
        "remember",
        r#"{"text":"alice likes tabs","tags":["style"]}"#,
    );
    assert!(!err);
    let (err, _) = n.call(
        Some(&bob),
        "remember",
        r#"{"text":"bob likes spaces","tags":["style"]}"#,
    );
    assert!(!err);
    let (_, s) = n.call(Some(&alice), "recall", r#"{"text":"likes tabs spaces"}"#);
    assert_eq!(at(&s, &["count"]), &Value::Int(1), "{s:?}");
    assert_eq!(text(at(&s, &["memories", "0", "text"])), "alice likes tabs");
    let (_, s) = n.call(Some(&bob), "recall", r#"{"tags":["style"]}"#);
    assert_eq!(text(at(&s, &["memories", "0", "text"])), "bob likes spaces");
    let alices = int(at(
        &n.call(Some(&alice), "recall", "{}").1,
        &["memories", "0", "id"],
    ));
    let (err, s) = n.call(Some(&bob), "forget", &format!(r#"{{"id":{alices}}}"#));
    assert!(
        err && text(at(&s, &["error"])).contains("no memory"),
        "{s:?}"
    );
    let (err, _) = n.call(Some(&alice), "forget", &format!(r#"{{"id":{alices}}}"#));
    assert!(!err);
    let (_, s) = n.call(Some(&alice), "recall", "{}");
    assert_eq!(at(&s, &["count"]), &Value::Int(0));
}

/// A token whose rules name the fields a read shows: the `schema` tool
/// lists those alone, `query` and `get` answer each row with the fields of
/// the rules admitting it, and `search` ranks by no field some row does
/// not show -- its agent sees what its `/query` sees.
#[test]
fn a_scoped_agent_sees_the_fields_its_rules_show() {
    let policy = "\
docs  read(title, year)  where year >= 2024       for reader
docs  read               where owner = $jwt.sub   for reader
docs  read(title)                                 for viewer
";
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(Arc::new(Access::new(SECRET, policy).unwrap())),
            mcp: Some(Arc::new(opts())),
            ..Config::default()
        },
        DOCS,
    );
    let viewer = n.token(r#"{"sub":"v","role":"viewer"}"#);
    let (_, s) = n.call(Some(&viewer), "schema", "{}");
    let fennecql = text(at(&s, &["fennecql"]));
    assert!(fennecql.contains("title"), "{fennecql}");
    for hidden in ["body", "embed", "year", "owner"] {
        assert!(!fennecql.contains(hidden), "{hidden}: {fennecql}");
    }
    let (_, s) = n.call(Some(&viewer), "get", r#"{"collection":"docs","ids":[1]}"#);
    assert_eq!(text(at(&s, &["rows", "0", "title"])), "fox");
    assert_eq!(at(&s, &["rows", "0", "body"]), &Value::Null, "{s:?}");
    let (err, s) = n.call(
        Some(&viewer),
        "query",
        r#"{"query":"get docs select body"}"#,
    );
    assert!(err && int(at(&s, &["status"])) == 403, "{s:?}");

    // Bob reads his dog whole, alice's cat by its title and year alone.
    let bob = n.token(r#"{"sub":"bob","role":"reader"}"#);
    let (_, s) = n.call(Some(&bob), "query", r#"{"query":"get docs order id"}"#);
    assert_eq!(at(&s, &["count"]), &Value::Int(2), "{s:?}");
    assert_eq!(
        text(at(&s, &["rows", "0", "body"])),
        "a lazy dog sleeps all day"
    );
    assert_eq!(text(at(&s, &["rows", "1", "title"])), "cat");
    assert_eq!(at(&s, &["rows", "1", "body"]), &Value::Null, "{s:?}");
    assert_eq!(at(&s, &["rows", "1", "owner"]), &Value::Null, "{s:?}");
    // The cat's words would rank it: `match` over a body it does not show.
    for args in [
        r#"{"collection":"docs","text":"fox"}"#,
        r#"{"collection":"docs","vector":[1,0,0]}"#,
    ] {
        let (err, s) = n.call(Some(&bob), "search", args);
        assert!(err && int(at(&s, &["status"])) == 403, "{args}: {s:?}");
    }
    // Over his own, which a rule shows whole, it searches.
    let (err, s) = n.call(
        Some(&bob),
        "search",
        r#"{"collection":"docs","text":"dog","filter":"owner = $1","params":["bob"]}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["count"]), &Value::Int(1), "{s:?}");
}

/// An agent whose token holds `"sub": null` is held to what the same
/// token's `/query` is: `owner = $jwt.sub` does not apply to it, and the
/// draft no one owns is not its to read, search or change.
#[test]
fn a_null_subject_s_agent_reads_and_writes_no_ones_rows() {
    let mut sql = DOCS.to_vec();
    sql.push("put docs {title: \"draft\", body: \"an unowned fox\", year: 2026}");
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(Arc::new(Access::new(SECRET, POLICY).unwrap())),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
        &sql,
    );
    let anonymous = n.token(r#"{"sub":null}"#);
    for (tool, args) in [
        ("query", r#"{"query":"get docs"}"#),
        ("get", r#"{"collection":"docs","ids":[4]}"#),
        ("search", r#"{"collection":"docs","text":"fox"}"#),
        (
            "write",
            r#"{"statement":"set docs {title: 'taken'} where id = 4"}"#,
        ),
        ("write", r#"{"statement":"insert docs {title: 'mine'}"}"#),
    ] {
        let (err, s) = n.call(Some(&anonymous), tool, args);
        assert!(err, "{tool} {args}: {s:?}");
        assert!(!format!("{s:?}").contains("unowned"), "{tool}: {s:?}");
    }
    let (_, s) = n.call(Some(&anonymous), "schema", "{}");
    assert!(!text(at(&s, &["fennecql"])).contains("docs"), "{s:?}");
    let (_, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get docs select title order id"}"#,
    );
    assert_eq!(at(&s, &["count"]), &Value::Int(4));
    assert_eq!(text(at(&s, &["rows", "3", "title"])), "draft");
}

#[test]
fn memories_are_found_by_words_then_by_meaning_and_go_when_they_expire() {
    let n = start(Options {
        memory: Some("notes".into()),
        ..opts()
    });
    // Nothing kept yet: nothing recalled, and nothing made.
    let (err, s) = n.call(Some(ROOT), "recall", r#"{"text":"anything"}"#);
    assert!(!err && at(&s, &["count"]) == &Value::Int(0));
    // Text alone first: the collection is made without a vector field...
    let (err, s) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"the deploy runs on fridays","tags":["ops"]}"#,
    );
    assert!(!err, "{s:?}");
    // ...and given one at the first memory that comes with a vector.
    let (err, s) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"staging is eu-west-1","vector":[0,0,1]}"#,
    );
    assert!(!err, "{s:?}");
    let (err, s) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"wrong size","vector":[0,1]}"#,
    );
    assert!(
        err && text(at(&s, &["error"])).contains("vector<3>"),
        "{s:?}"
    );
    let (err, _) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"a passing thought","expires_in":"1ms"}"#,
    );
    assert!(!err);
    std::thread::sleep(Duration::from_millis(5));
    let (_, s) = n.call(Some(ROOT), "schema", r#"{"collection":"notes"}"#);
    assert!(
        text(at(&s, &["fennecql"])).contains("vector vector<3> @hnsw(cosine"),
        "{s:?}"
    );
    // By words; by meaning, fused with the words; the latest first; the
    // one that expired out of every read.
    let (_, s) = n.call(
        Some(ROOT),
        "recall",
        r#"{"text":"when does the deploy run"}"#,
    );
    assert_eq!(
        text(at(&s, &["memories", "0", "text"])),
        "the deploy runs on fridays"
    );
    let (_, s) = n.call(
        Some(ROOT),
        "recall",
        r#"{"text":"which region","vector":[0,0.1,1]}"#,
    );
    assert_eq!(
        text(at(&s, &["memories", "0", "text"])),
        "staging is eu-west-1",
        "{s:?}"
    );
    let (_, s) = n.call(Some(ROOT), "recall", "{}");
    assert_eq!(at(&s, &["count"]), &Value::Int(2), "{s:?}");
    assert_eq!(
        text(at(&s, &["memories", "0", "text"])),
        "staging is eu-west-1"
    );
    assert_eq!(at(&s, &["memories", "0", "vector"]), &Value::Null);
    let (_, s) = n.call(Some(ROOT), "recall", r#"{"tags":["ops"]}"#);
    assert_eq!(at(&s, &["count"]), &Value::Int(1));
    let (err, s) = n.call(
        Some(ROOT),
        "remember",
        r#"{"text":"x","expires_in":"soon"}"#,
    );
    assert!(err && text(at(&s, &["error"])).contains("30m, 12h or 7d"));
}

#[test]
fn the_docs_give_the_memory_collection_remember_makes() {
    // site/content/docs/mcp.html's recipe is run by fennec-core's
    // tests/mcp_docs.rs; this holds its collection to the tool's.
    let page = include_str!("../../../site/content/docs/mcp.html");
    let made = mcp::memory_schema("memories", Some(3))
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    assert!(page.contains(&made), "the page lacks `{made}`");
}

#[test]
fn the_binding_s_headers_must_say_what_the_body_says() {
    let n = start(opts());
    let auth = format!("Bearer {ROOT}");
    let body = |method: &str, params: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"{method}","params":{{{params}"_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/clientCapabilities":{{}}}}}}}}"#
        )
    };
    let post = |headers: &[(&str, &str)], b: &str| {
        let mut h = vec![("Authorization", auth.as_str())];
        h.extend_from_slice(headers);
        n.post_raw("POST", "/_mcp", &h, b)
    };
    let list = body("tools/list", "");
    let a = post(&[("Mcp-Method", "tools/list")], &list);
    assert_eq!((a.status, error_code(&a)), (400, -32020), "{}", a.body);
    let a = post(
        &[
            ("MCP-Protocol-Version", MODERN),
            ("Mcp-Method", "tools/call"),
        ],
        &list,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32020));
    assert!(a.body.contains("does not match"), "{}", a.body);
    let call = body("tools/call", r#""name":"schema","arguments":{},"#);
    let a = post(
        &[
            ("MCP-Protocol-Version", MODERN),
            ("Mcp-Method", "tools/call"),
        ],
        &call,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32020), "{}", a.body);
    let a = post(
        &[
            ("MCP-Protocol-Version", MODERN),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "search"),
        ],
        &call,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32020));
    // A name may come in base64, as the binding encodes one.
    let encoded = format!("=?base64?{}?=", fennec_http::crypto::b64_encode(b"schema"));
    let a = post(
        &[
            ("MCP-Protocol-Version", MODERN),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", &encoded),
        ],
        &call,
    );
    assert_eq!(a.status, 200, "{}", a.body);

    // A revision not served names the ones that are.
    let old = body("tools/list", "").replace(MODERN, "1900-01-01");
    let a = post(
        &[
            ("MCP-Protocol-Version", "1900-01-01"),
            ("Mcp-Method", "tools/list"),
        ],
        &old,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32022));
    let v = a.json();
    assert_eq!(text(at(&v, &["error", "data", "requested"])), "1900-01-01");
    assert_eq!(
        text(at(&v, &["error", "data", "supported", "1"])),
        "2025-11-25"
    );
    // The client's capabilities are not optional.
    let bare = format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"tools/list","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}"}}}}}}"#
    );
    let a = post(
        &[
            ("MCP-Protocol-Version", MODERN),
            ("Mcp-Method", "tools/list"),
        ],
        &bare,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32602));
    // An unknown method is a 404 with a JSON-RPC body, which a client
    // tells from a server with no endpoint by.
    let a = n.modern(Some(ROOT), 6, "resources/list", "{}");
    assert_eq!((a.status, error_code(&a)), (404, -32601));
    // `ping` is the handshake revisions'; 2026-07-28 has none.
    let a = n.modern(Some(ROOT), 6, "ping", "{}");
    assert_eq!(a.status, 404);
}

#[test]
fn a_handshake_client_initializes_and_calls_without_a_session() {
    let n = start(opts());
    let init = r#"{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"old","version":"1"}}"#;
    let a = n.legacy(None, 1, "initialize", init);
    assert_eq!(a.status, 200, "{}", a.body);
    let v = a.json();
    assert_eq!(text(at(&v, &["result", "protocolVersion"])), "2025-06-18");
    assert_eq!(
        at(&v, &["result", "capabilities", "tools", "listChanged"]),
        &Value::Bool(false)
    );
    assert_eq!(text(at(&v, &["result", "serverInfo", "name"])), "fennecdb");
    // The 2026-07-28 members stay out of an older revision's results.
    assert_eq!(at(&v, &["result", "resultType"]), &Value::Null);
    assert!(!a.head.to_ascii_lowercase().contains("mcp-session-id"));
    // A version not served is answered with the newest that is.
    let a = n.legacy(
        None,
        1,
        "initialize",
        r#"{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"old","version":"1"}}"#,
    );
    assert_eq!(
        text(at(&a.json(), &["result", "protocolVersion"])),
        "2025-11-25"
    );
    // Its three members are required, each of its type: refused, not
    // given the newest revision.
    for (params, names) in [
        (
            r#"{"capabilities":{},"clientInfo":{"name":"c","version":"1"}}"#,
            "protocolVersion",
        ),
        (
            r#"{"protocolVersion":20251125,"capabilities":{},"clientInfo":{"name":"c","version":"1"}}"#,
            "protocolVersion",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","clientInfo":{"name":"c","version":"1"}}"#,
            "capabilities",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","capabilities":[],"clientInfo":{"name":"c","version":"1"}}"#,
            "capabilities",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","capabilities":{}}"#,
            "clientInfo",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"c"}}"#,
            "clientInfo",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"c","version":1}}"#,
            "clientInfo",
        ),
        (
            r#"{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":"c 1"}"#,
            "clientInfo",
        ),
    ] {
        let a = n.legacy(None, 7, "initialize", params);
        assert_eq!(
            (a.status, error_code(&a)),
            (400, -32602),
            "{params}: {}",
            a.body
        );
        assert_eq!(at(&a.json(), &["id"]), &Value::Int(7));
        assert!(
            text(at(&a.json(), &["error", "message"])).contains(names),
            "{}",
            a.body
        );
    }

    let a = n.post_raw(
        "POST",
        "/_mcp",
        &[
            ("Authorization", &format!("Bearer {ROOT}")),
            ("MCP-Protocol-Version", "2025-06-18"),
        ],
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    assert_eq!((a.status, a.body.as_str()), (202, ""));
    let a = n.legacy(Some("2025-06-18"), 2, "ping", "{}");
    assert_eq!(
        a.json(),
        fennec_core::json::parse_json(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#).unwrap()
    );
    let a = n.legacy(Some("2025-06-18"), 3, "tools/list", "{}");
    assert_eq!(
        text(at(&a.json(), &["result", "tools", "0", "name"])),
        "schema"
    );
    // With no header a request is 2025-03-26's, as the binding allows.
    let a = n.legacy(
        None,
        4,
        "tools/call",
        r#"{"name":"query","arguments":{"query":"get docs count"}}"#,
    );
    let v = a.json();
    assert_eq!(
        at(&v, &["result", "isError"]),
        &Value::Bool(false),
        "{}",
        a.body
    );
    assert_eq!(
        at(&v, &["result", "structuredContent", "rows", "0", "count"]),
        &Value::Int(3)
    );
    let a = n.legacy(Some("1999-01-01"), 5, "tools/list", "{}");
    assert_eq!((a.status, error_code(&a)), (400, -32022));
    let a = n.legacy(Some(MODERN), 5, "tools/list", "{}");
    assert_eq!((a.status, error_code(&a)), (400, -32602));
    let a = n.legacy(Some("2025-11-25"), 6, "prompts/list", "{}");
    assert_eq!((a.status, error_code(&a)), (200, -32601));
}

#[test]
fn what_is_not_one_request_is_refused_by_the_transport() {
    let n = start(opts());
    let auth = format!("Bearer {ROOT}");
    let h = [("Authorization", auth.as_str())];
    for method in ["GET", "DELETE", "PUT"] {
        let a = n.post_raw(method, "/_mcp", &h, "");
        assert_eq!(a.status, 405, "{method}");
        assert!(a.head.contains("Allow: POST"), "{}", a.head);
    }
    let a = n.post_raw("POST", "/_mcp", &h, "{nope");
    assert_eq!((a.status, error_code(&a)), (400, -32700));
    assert_eq!(at(&a.json(), &["id"]), &Value::Null);
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &h,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32600));
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &h,
        r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
    );
    assert_eq!((a.status, error_code(&a)), (400, -32600));
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &h,
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
    );
    assert_eq!(a.status, 400);
    // A client's response to a request this server never sends.
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &h,
        r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
    );
    assert_eq!(a.status, 400);
    // A request carrying a result or an error is no request: refused, and
    // the tool it names never runs.
    for extra in [r#""result":{}"#, r#""error":{"code":1,"message":"m"}"#] {
        let a = n.post_raw(
            "POST",
            "/_mcp",
            &h,
            &format!(
                r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"query","arguments":{{"query":"get docs count"}}}},{extra}}}"#
            ),
        );
        assert_eq!((a.status, error_code(&a)), (400, -32600), "{}", a.body);
        assert_eq!(at(&a.json(), &["id"]), &Value::Int(3));
        assert_eq!(at(&a.json(), &["result"]), &Value::Null, "{}", a.body);
        // A notification likewise.
        let a = n.post_raw(
            "POST",
            "/_mcp",
            &h,
            &format!(r#"{{"jsonrpc":"2.0","method":"notifications/initialized",{extra}}}"#),
        );
        assert_eq!((a.status, error_code(&a)), (400, -32600), "{}", a.body);
    }
    // A `null` result and error are none: a client writing its envelope's
    // empty members is served.
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &h,
        r#"{"jsonrpc":"2.0","id":4,"method":"ping","result":null,"error":null}"#,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(at(&a.json(), &["id"]), &Value::Int(4));
    assert_eq!(at(&a.json(), &["error"]), &Value::Null, "{}", a.body);
    // Without the token, 401 as anywhere; a stranger's token likewise.
    let a = n.post_raw(
        "POST",
        "/_mcp",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
    );
    assert_eq!(a.status, 401);
    assert!(a.head.contains("WWW-Authenticate: Bearer"));
}

#[test]
fn another_origin_and_a_rebound_name_are_refused_before_the_token() {
    // An open server on loopback: what a DNS rebinding attack reaches.
    let open = serve(
        Config {
            mcp: Some(Arc::new(opts())),
            ..Config::default()
        },
        DOCS,
    );
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let a = open.post_raw(
        "POST",
        "/_mcp",
        &[
            ("Host", "evil.example:8080"),
            ("Origin", "http://evil.example:8080"),
        ],
        ping,
    );
    assert_eq!(a.status, 403, "{}", a.body);
    assert!(a.body.contains("not this machine's"), "{}", a.body);
    let a = open.post_raw("POST", "/_mcp", &[("Origin", "https://evil.example")], ping);
    assert_eq!(a.status, 403);
    let own = format!("http://127.0.0.1:{}", open.port);
    let a = open.post_raw("POST", "/_mcp", &[("Origin", own.as_str())], ping);
    assert_eq!(a.status, 200, "{}", a.body);
    let a = open.post_raw("POST", "/_mcp", &[("Host", "localhost:9")], ping);
    assert_eq!(a.status, 200);
    // A server with a token reaches past a name of its own, and a page of
    // the origin --http-cors names reaches it.
    let guarded = serve(
        Config {
            token: Some(ROOT.into()),
            cors: Some("https://app.example".into()),
            mcp: Some(Arc::new(opts())),
            ..Config::default()
        },
        DOCS,
    );
    let auth = format!("Bearer {ROOT}");
    let a = guarded.post_raw(
        "POST",
        "/_mcp",
        &[("Host", "db.example"), ("Authorization", &auth)],
        ping,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let a = guarded.post_raw(
        "POST",
        "/_mcp",
        &[("Origin", "https://app.example"), ("Authorization", &auth)],
        ping,
    );
    assert_eq!(a.status, 200);
    let a = guarded.post_raw(
        "POST",
        "/_mcp",
        &[
            ("Origin", "https://other.example"),
            ("Authorization", &auth),
        ],
        ping,
    );
    assert_eq!(a.status, 403);
}

#[test]
fn the_write_tool_is_off_until_asked_for_and_then_writes_rows_alone() {
    let n = start(Options {
        write: true,
        ..opts()
    });
    let (err, s) = n.call(
        Some(ROOT),
        "write",
        r#"{"statement":"insert docs {title: $1, year: $2}","params":["new",2026]}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["affected"]), &Value::Int(1));
    let (err, s) = n.call(Some(ROOT), "write", r#"{"statement":"set docs {year: year + 1} where title = $1 returning title, year","params":["new"]}"#);
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "year"]), &Value::Int(2027));
    let (err, s) = n.call(
        Some(ROOT),
        "write",
        r#"{"statement":"del docs where id = 999 require 1"}"#,
    );
    assert!(err && int(at(&s, &["status"])) == 412, "{s:?}");
    assert_eq!(at(&s, &["reason"]), &Value::Null, "{s:?}");
    // A `require` that says why: the reason beside the words, as /query's
    // 412 gives it, for the model to tell one refusal from another by.
    let (err, s) = n.call(
        Some(ROOT),
        "write",
        r#"{"statement":"del docs where id = 999 require 1 else 'no such doc'"}"#,
    );
    assert!(err && int(at(&s, &["status"])) == 412, "{s:?}");
    assert_eq!(at(&s, &["reason"]), &Value::Text("no such doc".into()));
    // Its values are counted as `/query`'s, an empty list no value too many.
    let counted = |tool: &str, text: &str, params: &str| {
        let args = format!(r#"{{"{text}","params":{params}}}"#);
        let (err, s) = n.call(Some(ROOT), tool, &args);
        assert!(!err, "{tool} {args}: {s:?}");
        s
    };
    let set = r#"statement":"set docs {year: year + $3} where title = $2"#;
    let s = counted("write", set, r#"[[], "new", 1]"#);
    assert_eq!(at(&s, &["affected"]), &Value::Int(1));
    let read = r#"query":"get docs where title = $2 select year"#;
    let s = counted("query", read, r#"[[], "new"]"#);
    assert_eq!(at(&s, &["rows", "0", "year"]), &Value::Int(2028));
    for (stmt, has) in [
        ("get docs", "a read goes through query"),
        ("create collection x (a int)", "not made over MCP"),
        ("compact", "not made over MCP"),
        ("create index on docs (year) @sorted", "not made over MCP"),
    ] {
        let (err, s) = n.call(Some(ROOT), "write", &format!(r#"{{"statement":"{stmt}"}}"#));
        assert!(
            err && text(at(&s, &["error"])).contains(has),
            "{stmt}: {s:?}"
        );
    }
    // A server that takes no writes takes none over MCP either.
    let ro = serve(
        Config {
            token: Some(ROOT.into()),
            read_only: true,
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
        DOCS,
    );
    let (err, s) = ro.call(
        Some(ROOT),
        "write",
        r#"{"statement":"insert docs {title: 'x'}"}"#,
    );
    assert!(err && int(at(&s, &["status"])) == 403, "{s:?}");
}

/// A call its client marked as a read (`Fennec-Read: replica`) runs
/// read-only, as every route does: the endpoint answered before the mark
/// was read, and a router sends a marked request to a replica -- or again
/// to home, its answer lost, since a read cannot run twice.
#[test]
fn a_write_tool_call_marked_as_a_read_is_refused() {
    let n = start(Options {
        write: true,
        ..opts()
    });
    let body = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"write","arguments":{"statement":"insert docs {title: 'marked'}"}}}"#;
    let auth = format!("Bearer {ROOT}");
    let marked = [
        ("Authorization", auth.as_str()),
        ("MCP-Protocol-Version", "2025-06-18"),
        ("Fennec-Read", "replica"),
    ];
    let a = n.post_raw("POST", "/_mcp", &marked, body);
    assert_eq!(a.status, 200, "{}", a.body);
    let v = a.json();
    assert_eq!(
        at(&v, &["result", "isError"]),
        &Value::Bool(true),
        "{}",
        a.body
    );
    let r = at(&v, &["result", "structuredContent"]);
    assert_eq!(int(at(r, &["status"])), 403, "{}", a.body);
    assert!(
        text(at(r, &["error"])).contains("Fennec-Read: replica only reads"),
        "{}",
        a.body
    );
    let (err, s) = n.call(
        Some(ROOT),
        "query",
        r#"{"query":"get docs where title = 'marked' count"}"#,
    );
    assert!(!err, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(0), "{s:?}");
    // A read marked so is answered as any.
    let read = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"query","arguments":{"query":"get docs count"}}}"#;
    let a = n.post_raw("POST", "/_mcp", &marked, read);
    let v = a.json();
    assert_eq!(
        at(&v, &["result", "isError"]),
        &Value::Bool(false),
        "{}",
        a.body
    );
    // And a value the mark does not take is refused before the call.
    let wrong = [
        ("Authorization", auth.as_str()),
        ("MCP-Protocol-Version", "2025-06-18"),
        ("Fennec-Read", "nearest"),
    ];
    assert_eq!(n.post_raw("POST", "/_mcp", &wrong, read).status, 400);
}

#[test]
fn a_caller_past_its_rate_is_told_when_to_call_again() {
    let n = start_scoped(Options {
        calls_per_sec: 2,
        ..opts()
    });
    // A subject of this test's own: the buckets are the process's.
    let t = n.token(r#"{"sub":"rate-test"}"#);
    let mut refused = 0;
    for _ in 0..8 {
        let (err, s) = n.call(Some(&t), "schema", "{}");
        if err {
            assert_eq!(at(&s, &["status"]), &Value::Int(429));
            // When, in seconds, as every 429 of the server says it, and
            // the wait itself to the millisecond, as its words say it.
            assert_eq!(at(&s, &["retry_after"]), &Value::Int(1), "{s:?}");
            let Value::Int(ms) = at(&s, &["retry_after_ms"]) else {
                panic!("no retry_after_ms: {s:?}");
            };
            assert!((1..=1000).contains(ms), "{s:?}");
            let words = format!("call again in {ms} ms");
            assert!(text(at(&s, &["error"])).contains(&words), "{s:?}");
            refused += 1;
        }
    }
    assert!(refused >= 1, "eight calls at once, two a second");
}

#[test]
fn a_tenant_s_endpoint_is_under_its_prefix_and_bound_to_its_token() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-mcp-tenants-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    for name in ["acme", "globex"] {
        let t = tenants.create(name).unwrap();
        setup(&mut t.db.write().unwrap(), DOCS);
    }
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            access: Some(Arc::clone(&access)),
            admin_token: Some("adm".into()),
            mcp: Some(Arc::new(opts())),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let n = Node {
        port,
        access: Some(access),
    };
    let acme = n.token(r#"{"sub":"alice","tenant":"acme"}"#);
    let a = n.modern_at(
        "/t/acme/_mcp",
        Some(&acme),
        1,
        "tools/call",
        r#"{"name":"query","arguments":{"query":"get docs"}}"#,
    );
    let v = a.json();
    assert_eq!(
        at(&v, &["result", "structuredContent", "count"]),
        &Value::Int(2),
        "{}",
        a.body
    );
    let a = n.modern_at("/t/globex/_mcp", Some(&acme), 1, "tools/list", "{}");
    assert_eq!(a.status, 403, "{}", a.body);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stdio_answers_a_line_with_a_line_and_a_notification_with_nothing() {
    let mut db = Database::new();
    setup(&mut db, DOCS);
    let db = Arc::new(RwLock::new(db));
    let cfg = Config::default();
    let o = Options {
        memory: Some("memories".into()),
        ..opts()
    };
    let ctx = mcp::Ctx {
        db: &db,
        cfg: &cfg,
        who: &Who::Full,
        opts: &o,
        run: mcp::Run::local(),
        tenant: None,
    };
    let meta = format!(
        r#""_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/clientCapabilities":{{}}}}"#
    );
    let input = format!(
        "{}\n{}\n\n{}\n{}\nnot json\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        format_args!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"remember","arguments":{{"text":"stdio works"}},{meta}}}}}"#
        ),
        format_args!(
            r#"{{"jsonrpc":"2.0","id":"three","method":"tools/call","params":{{"name":"recall","arguments":{{"text":"stdio"}},{meta}}}}}"#
        ),
    );
    let mut out = Vec::new();
    mcp::serve_lines(&ctx, input.as_bytes(), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert!(lines[0].contains("\"protocolVersion\":\"2025-11-25\""));
    assert!(lines[1].contains("\"remembered\":1"), "{}", lines[1]);
    let v = fennec_core::json::parse_json(lines[2]).unwrap();
    assert_eq!(text(at(&v, &["id"])), "three");
    assert_eq!(
        text(at(
            &v,
            &["result", "structuredContent", "memories", "0", "text"]
        )),
        "stdio works"
    );
    assert!(lines[3].contains("-32700"));
}

/// A line of stdio's 64 MiB is served; one past it is answered as one past
/// it and read past, held no further than its bound, and the line after it
/// is served.
#[test]
fn a_stdio_line_past_its_bound_is_refused_and_the_next_is_served() {
    let mut db = Database::new();
    setup(&mut db, DOCS);
    let db = Arc::new(RwLock::new(db));
    let cfg = Config::default();
    let o = opts();
    let ctx = mcp::Ctx {
        db: &db,
        cfg: &cfg,
        who: &Who::Full,
        opts: &o,
        run: mcp::Run::local(),
        tenant: None,
    };
    // A line of the bound, its `\n` counted, is answered; one byte more is
    // not.
    let most = 64 << 20;
    let mut input = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec();
    input.resize(most - 1, b' ');
    input.push(b'\n');
    input.resize(2 * most + 1, b' ');
    input.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    mcp::serve_lines(&ctx, &input[..], &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    let pong = |id: i64| {
        fennec_core::json::parse_json(&format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#))
            .unwrap()
    };
    assert_eq!(fennec_core::json::parse_json(lines[0]).unwrap(), pong(1));
    let v = fennec_core::json::parse_json(lines[1]).unwrap();
    assert_eq!(at(&v, &["error", "code"]), &Value::Int(-32600));
    assert!(text(at(&v, &["error", "message"])).contains("longer than 67108864 bytes"));
    assert_eq!(fennec_core::json::parse_json(lines[2]).unwrap(), pong(2));
}

#[test]
fn the_bridge_carries_a_stdio_client_to_a_server_s_endpoint() {
    let n = start_scoped(Options {
        memory: Some("memories".into()),
        ..opts()
    });
    let bob = n.token(r#"{"sub":"bob"}"#);
    let up = mcp::bridge::Upstream::parse(&format!("http://127.0.0.1:{}/_mcp", n.port), Some(bob))
        .unwrap();
    let meta = format!(
        r#""_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/clientCapabilities":{{}}}}"#
    );
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        // The handshake's version goes out as the header from here on.
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query","arguments":{"query":"get docs"}}}"#.to_string(),
        format!(r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"get","arguments":{{"collection":"docs","ids":[2]}},{meta}}}}}"#),
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#.to_string(),
    ]
    .join("\n");
    let mut out = Vec::new();
    mcp::bridge::bridge(&up, input.as_bytes(), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    let v = fennec_core::json::parse_json(lines[1]).unwrap();
    // Bob's rows alone: the server held the bridge's token to its rules.
    assert_eq!(
        at(&v, &["result", "structuredContent", "count"]),
        &Value::Int(1),
        "{}",
        lines[1]
    );
    let v = fennec_core::json::parse_json(lines[2]).unwrap();
    assert_eq!(
        text(at(
            &v,
            &["result", "structuredContent", "rows", "0", "owner"]
        )),
        "bob",
        "{}",
        lines[2]
    );

    // A token the server refuses, and a server that is not there, are the
    // bridge's own errors, answering the request they stopped.
    let wrong = mcp::bridge::Upstream::parse(
        &format!("http://127.0.0.1:{}/_mcp", n.port),
        Some("nope".into()),
    )
    .unwrap();
    let mut out = Vec::new();
    mcp::bridge::bridge(
        &wrong,
        &b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n"[..],
        &mut out,
    )
    .unwrap();
    let v = fennec_core::json::parse_json(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(at(&v, &["id"]), &Value::Int(9));
    assert!(
        text(at(&v, &["error", "message"])).contains("fennec mcp: the server answered 401"),
        "{v:?}"
    );
    let gone = mcp::bridge::Upstream::parse("http://127.0.0.1:9/_mcp", None).unwrap();
    let mut out = Vec::new();
    mcp::bridge::bridge(
        &gone,
        &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n"[..],
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8(out).unwrap().contains("could not reach"));
}

/// `fennec mcp --url https://...`: the bridge reaches a server serving
/// HTTPS, its certificate held to the process's CAs (`--tls-ca`), every
/// message on one kept connection.
#[cfg(feature = "tls")]
#[test]
fn the_bridge_reaches_an_https_endpoint() {
    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/certs");
    fennec_http::dial::trust_ca(certs.join("ca.pem").to_str().unwrap()).unwrap();
    let tls = fennec_http::conn::Tls::from_pem_files(
        &certs.join("server.pem"),
        &certs.join("server.key"),
    )
    .unwrap();
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            mcp: Some(Arc::new(opts())),
            tls: Some(Arc::new(tls)),
            ..Config::default()
        },
        DOCS,
    );
    let url = format!("https://localhost:{}/_mcp", n.port);
    let up = mcp::bridge::Upstream::parse(&url, Some(ROOT.into())).unwrap();
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query","arguments":{"query":"get docs"}}}"#,
    ]
    .join("\n");
    let mut out = Vec::new();
    mcp::bridge::bridge(&up, input.as_bytes(), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    let v = fennec_core::json::parse_json(lines[1]).unwrap();
    assert!(
        matches!(at(&v, &["result", "structuredContent", "count"]), Value::Int(n) if *n > 0),
        "{}",
        lines[1]
    );
}

#[test]
fn tool_calls_are_counted_by_tool_in_the_metrics() {
    let n = start(opts());
    n.call(Some(ROOT), "schema", "{}");
    n.call(Some(ROOT), "search", r#"{"collection":"docs"}"#);
    let a = n.post_raw(
        "GET",
        "/_metrics",
        &[("Authorization", &format!("Bearer {ROOT}"))],
        "",
    );
    let count = |line: &str| -> u64 {
        a.body
            .lines()
            .find(|l| l.starts_with(line))
            .and_then(|l| l.rsplit(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no `{line}` in\n{}", a.body))
    };
    // Other tests of the binary count beside these: at least.
    assert!(count(r#"fennec_mcp_tool_calls_total{tool="schema",outcome="ok"}"#) >= 1);
    assert!(count(r#"fennec_mcp_tool_calls_total{tool="search",outcome="error"}"#) >= 1);
}

/// The server's own collections are no agent's: under an unfiltered `*`
/// rule a scoped agent is told one is not there by every tool, byte for
/// byte as a collection no database holds, and the server's token reads
/// it and writes it by none.
#[test]
fn the_servers_own_collections_are_no_agents() {
    let access = Arc::new(Access::new(SECRET, "*  read,write\n").unwrap());
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            access: Some(access),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
        &[
            "create collection _consumers (key text @text, n int, v vector<3> @hnsw(cosine))",
            "put _consumers {key: \"k\", n: 1, v: [1, 0, 0]}",
            "create collection docs (t text)",
        ],
    );
    let alice = n.token(r#"{"sub":"alice"}"#);
    let (_, s) = n.call(Some(&alice), "schema", "{}");
    assert!(!format!("{s:?}").contains("_consumers"), "{s:?}");
    let tools = |c: &str| {
        [
            ("schema", format!(r#"{{"collection":"{c}"}}"#)),
            ("search", format!(r#"{{"collection":"{c}","text":"k"}}"#)),
            (
                "search",
                format!(
                    r#"{{"collection":"{c}","vector":[1,0,0],"filter":"n = $1","params":[1]}}"#
                ),
            ),
            (
                "search",
                format!(r#"{{"collection":"{c}","text":"k","fields":["nosuch"]}}"#),
            ),
            ("query", format!(r#"{{"query":"get {c}"}}"#)),
            (
                "query",
                format!(r#"{{"query":"get {c} where nosuch = 1"}}"#),
            ),
            ("query", format!(r#"{{"query":"describe {c}"}}"#)),
            (
                "query",
                format!(r#"{{"query":"get docs lookup {c} on key = t"}}"#),
            ),
            ("get", format!(r#"{{"collection":"{c}","ids":[1]}}"#)),
            ("write", format!(r#"{{"statement":"del {c} where n = 1"}}"#)),
            (
                "write",
                format!(r#"{{"statement":"insert {c} {{key: 'x'}}"}}"#),
            ),
            (
                "write",
                format!(r#"{{"statement":"set {c} {{n: 2}} where n = 1"}}"#),
            ),
        ]
    };
    let call = |tool: &str, args: &str| {
        let a = n.modern(
            Some(&alice),
            7,
            "tools/call",
            &format!(r#"{{"name":"{tool}","arguments":{args}}}"#),
        );
        (a.status, a.body)
    };
    for ((tool, args), (_, none)) in tools("_consumers").iter().zip(&tools("_none")) {
        let (status, body) = call(tool, args);
        assert!(body.contains(r#""isError":true"#), "{tool} {args}: {body}");
        assert_eq!(
            (status, body.replace("_consumers", "_none")),
            call(tool, none),
            "{tool} {args}: told apart from a missing collection"
        );
    }
    let (err, s) = n.call(Some(ROOT), "query", r#"{"query":"get _consumers count"}"#);
    assert!(!err, "{s:?}");
    let (err, s) = n.call(
        Some(ROOT),
        "write",
        r#"{"statement":"insert _consumers {key: 'x'}"}"#,
    );
    assert!(
        err && text(at(&s, &["error"])).contains("the server's own"),
        "{s:?}"
    );
    let (_, s) = n.call(Some(ROOT), "query", r#"{"query":"get _consumers count"}"#);
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(1), "{s:?}");
}

/// `--mcp-calls-per-sec` through the node's endpoints: a caller is its
/// issuer and subject in the tenant it calls. Keyed by `sub` alone, one
/// subject's calls to one tenant spent its bucket in every other, and
/// another issuer's user of the same name spent it too.
#[test]
fn a_callers_rate_is_its_own_in_each_tenant_through_the_endpoint() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-mcp-rates-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    for name in ["acme", "globex"] {
        let t = tenants.create(name).unwrap();
        setup(&mut t.db.write().unwrap(), DOCS);
    }
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            access: Some(Arc::clone(&access)),
            admin_token: Some("adm".into()),
            mcp: Some(Arc::new(Options {
                calls_per_sec: 1,
                ..opts()
            })),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let n = Node {
        port,
        access: Some(access),
    };
    // One call a second: the first of a bucket is let in, the second in the
    // same second refused, with when to call again.
    let call = |path: &str, token: &str| {
        let a = n.modern_at(
            path,
            Some(token),
            1,
            "tools/call",
            r#"{"name":"schema","arguments":{}}"#,
        );
        assert_eq!(a.status, 200, "{}", a.body);
        let v = a.json();
        match at(&v, &["result", "isError"]) == &Value::Bool(true) {
            true => {
                let s = at(&v, &["result", "structuredContent"]);
                assert_eq!(at(s, &["status"]), &Value::Int(429), "{}", a.body);
                false
            }
            false => true,
        }
    };
    // Spent in acme: a second's worth, however slow the calls come.
    let vera = n.token(r#"{"sub":"vera-endpoint","tenant":["acme","globex"]}"#);
    assert!(
        (0..10).any(|_| !call("/t/acme/_mcp", &vera)),
        "ten calls at once, one a second"
    );
    // A bucket of its own is full: its first call is let in, whatever the
    // clock did meanwhile.
    assert!(
        call("/t/globex/_mcp", &vera),
        "another tenant is counted apart"
    );
    let other = n.token(
        r#"{"sub":"vera-endpoint","iss":"https://other.example/","tenant":["acme","globex"]}"#,
    );
    assert!(
        call("/t/acme/_mcp", &other),
        "another issuer's subject is counted apart"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A tenant's write tool, while the tenant is frozen for a move or its
/// lease has lapsed, is told to come back -- status 503, `retry_after` 1
/// -- as `/query` is, nothing written: inside the transport's 200 it was
/// answered as a server in read-only mode, which an agent gives up on.
/// `remember`'s collection, refused alike, is not said to be this token's
/// to make. Let in again, the same calls write.
#[test]
fn a_write_tool_on_a_tenant_being_moved_is_told_to_come_back() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-mcp-moved-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Tenants::new(&dir).unwrap().with_lease();
    let lease = Arc::clone(tenants.lease().unwrap());
    let grant = || assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
    grant();
    let tenants = Arc::new(tenants);
    let t = tenants.create("acme").unwrap();
    setup(&mut t.db.write().unwrap(), DOCS);
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            mcp: Some(Arc::new(Options {
                write: true,
                memory: Some("memories".into()),
                ..opts()
            })),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let n = Node { port, access: None };
    let call = |tool: &str, args: &str| {
        let a = n.modern_at(
            "/t/acme/_mcp",
            None,
            7,
            "tools/call",
            &format!(r#"{{"name":"{tool}","arguments":{args}}}"#),
        );
        assert_eq!(a.status, 200, "{tool}: {}", a.body);
        let v = a.json();
        let error = at(&v, &["result", "isError"]) == &Value::Bool(true);
        (error, at(&v, &["result", "structuredContent"]).clone())
    };
    let write = r#"{"statement":"insert docs {title: $1}","params":["moved"]}"#;
    let remember = r#"{"text":"the move ran","vector":[1,0,0]}"#;
    let told_to_come_back = |why: &str| {
        for (tool, args) in [("write", write), ("remember", remember)] {
            let (error, s) = call(tool, args);
            assert!(error, "{why}: {tool}: {s:?}");
            assert_eq!(
                at(&s, &["status"]),
                &Value::Int(503),
                "{why}: {tool}: {s:?}"
            );
            assert_eq!(
                at(&s, &["retry_after"]),
                &Value::Int(1),
                "{why}: {tool}: {s:?}"
            );
            let said = text(at(&s, &["error"]));
            assert!(
                !said.contains("read-only") && !said.contains("this token"),
                "{why}: {tool}: {said}"
            );
        }
        // A read passes a freeze and a lapsed lease, as a `get` does.
        let (error, s) = call("query", r#"{"query":"get docs count"}"#);
        assert!(!error, "{why}: {s:?}");
        assert_eq!(
            at(&s, &["rows", "0", "count"]),
            &Value::Int(3),
            "{why}: {s:?}"
        );
    };
    tenants.freeze("acme").unwrap();
    told_to_come_back("frozen");
    tenants.thaw("acme").unwrap();
    assert!(lease.grant(0, "e1", None).is_ok());
    told_to_come_back("lapsed");
    grant();
    assert!(
        t.db.read().unwrap().collection("memories").is_err(),
        "no memory collection made"
    );
    for (tool, args) in [("write", write), ("remember", remember)] {
        let (error, s) = call(tool, args);
        assert!(!error, "{tool}: {s:?}");
    }
    let (_, s) = call("query", r#"{"query":"get docs count"}"#);
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(4), "{s:?}");
    drop(t);
    let _ = std::fs::remove_dir_all(dir);
}

/// A write its client marked `Fennec-Read: replica`, or a server in
/// read-only mode ran, keeps its own 403 on a tenant frozen for a move or
/// one whose lease places it on another node -- a read replica's copy --
/// as `/query`'s does: told to come back, a marked write went to the same
/// replica again, where the router sends it, and never learnt to drop the
/// header. An unmarked write on the home node is still told to come back.
/// Mutation: `write_served` turning every tenant's 403 into the 503.
#[test]
fn a_write_tool_its_mark_or_its_server_runs_read_only_keeps_its_403() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-mcp-marked-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Tenants::new(&dir).unwrap().with_lease();
    let lease = Arc::clone(tenants.lease().unwrap());
    assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
    let tenants = Arc::new(tenants);
    let t = tenants.create("acme").unwrap();
    setup(&mut t.db.write().unwrap(), DOCS);
    // The node itself and the same node's tenants served read-only.
    let node = |read_only: bool| {
        let server = Server::with_tenants(
            Arc::clone(&tenants),
            Config {
                addr: "127.0.0.1:0".into(),
                admin_token: Some("adm".into()),
                read_only,
                mcp: Some(Arc::new(Options {
                    write: true,
                    ..opts()
                })),
                ..Config::default()
            },
        );
        let listener = server.bind().unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let _ = server.serve_on(listener);
        });
        Node { port, access: None }
    };
    let (home, read_only) = (node(false), node(true));
    let marked = [("Fennec-Read", "replica")];
    // The `write` tool's refusal, beside `/query`'s answer to the same
    // write: the tool's status, `retry_after` and words, and `/query`'s
    // status and body.
    let refused = |n: &Node, extra: &[(&str, &str)]| {
        let a = n.modern_with(
            "/t/acme/_mcp",
            None,
            7,
            "tools/call",
            r#"{"name":"write","arguments":{"statement":"insert docs {title: $1}","params":["kept"]}}"#,
            extra,
        );
        assert_eq!(a.status, 200, "{}", a.body);
        let v = a.json();
        assert_eq!(
            at(&v, &["result", "isError"]),
            &Value::Bool(true),
            "{}",
            a.body
        );
        let s = at(&v, &["result", "structuredContent"]).clone();
        let q = n.post_raw(
            "POST",
            "/t/acme/query",
            extra,
            r#"{"query":"insert docs {title: 'kept'}"}"#,
        );
        (s, q)
    };
    let keeps_its_403 = |why: &str| {
        for (n, extra, words) in [
            (&home, &marked[..], "Fennec-Read"),
            (&read_only, &[][..], "read-only mode"),
        ] {
            let (s, q) = refused(n, extra);
            assert_eq!(q.status, 403, "{why}: /query: {}", q.body);
            assert!(q.body.contains(words), "{why}: /query: {}", q.body);
            assert_eq!(at(&s, &["status"]), &Value::Int(403), "{why}: {s:?}");
            assert_eq!(at(&s, &["retry_after"]), &Value::Null, "{why}: {s:?}");
            assert!(text(at(&s, &["error"])).contains(words), "{why}: {s:?}");
        }
    };
    tenants.freeze("acme").unwrap();
    keeps_its_403("frozen");
    tenants.thaw("acme").unwrap();
    assert!(lease
        .grant(60_000, "e1", Some(vec!["other".into()]))
        .is_ok());
    keeps_its_403("placed elsewhere");
    let (s, q) = refused(&home, &[]);
    assert_eq!(q.status, 503, "/query: {}", q.body);
    assert_eq!(at(&s, &["status"]), &Value::Int(503), "{s:?}");
    assert_eq!(at(&s, &["retry_after"]), &Value::Int(1), "{s:?}");
    let a = home.modern_at(
        "/t/acme/_mcp",
        None,
        7,
        "tools/call",
        r#"{"name":"query","arguments":{"query":"get docs count"}}"#,
    );
    let count = at(
        &a.json(),
        &["result", "structuredContent", "rows", "0", "count"],
    )
    .clone();
    assert_eq!(count, Value::Int(3), "nothing written: {}", a.body);
    drop(t);
    let _ = std::fs::remove_dir_all(dir);
}

/// A server whose home is a bucket runs a write read-only while it may
/// take none -- its archive past the lag bound -- and `/query` answers it
/// 503 to come back; a write tool says so too, in the home's own words,
/// where it said the server was in read-only mode. A marked write keeps
/// its 403. Mutation: `come_back` asking no home.
#[test]
fn a_write_tool_on_a_bucket_home_taking_no_write_is_told_to_come_back() {
    /// Reads and answers under its lease, its archive too far behind for
    /// a write.
    struct Lagging;
    impl fennec_http::Home for Lagging {
        fn writes(&self) -> std::result::Result<(), String> {
            Err("the archive is 9 s behind the bucket, past its lag bound".into())
        }
        fn reads(&self) -> std::result::Result<(), String> {
            Ok(())
        }
        fn answers(&self) -> std::result::Result<(), String> {
            Ok(())
        }
        fn figures(&self) -> fennec_http::HomeFigures {
            fennec_http::HomeFigures::default()
        }
    }
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            home: Some(Arc::new(Lagging)),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
        DOCS,
    );
    let auth = format!("Bearer {ROOT}");
    let q = n.post_raw(
        "POST",
        "/query",
        &[("Authorization", &auth)],
        r#"{"query":"insert docs {title: 'lagging'}"}"#,
    );
    assert_eq!(q.status, 503, "{}", q.body);
    let write = r#"{"statement":"insert docs {title: $1}","params":["lagging"]}"#;
    let (error, s) = n.call(Some(ROOT), "write", write);
    assert!(error, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(503), "{s:?}");
    assert_eq!(at(&s, &["retry_after"]), &Value::Int(1), "{s:?}");
    assert!(text(at(&s, &["error"])).contains("lag bound"), "{s:?}");
    let a = n.modern_with(
        "/_mcp",
        Some(ROOT),
        7,
        "tools/call",
        &format!(r#"{{"name":"write","arguments":{write}}}"#),
        &[("Fennec-Read", "replica")],
    );
    let v = a.json();
    let s = at(&v, &["result", "structuredContent"]);
    assert_eq!(at(s, &["status"]), &Value::Int(403), "{}", a.body);
    assert!(
        text(at(s, &["error"])).contains("Fennec-Read"),
        "{}",
        a.body
    );
    let (error, s) = n.call(Some(ROOT), "query", r#"{"query":"get docs count"}"#);
    assert!(!error, "{s:?}");
    assert_eq!(at(&s, &["rows", "0", "count"]), &Value::Int(3), "{s:?}");
}

/// An `Idempotency-Key` is refused at the endpoint before anything runs,
/// a single database's and a tenant's alike (400, `-32600`): no tool's
/// write keeps one, and the router and the entry Worker send a keyed POST
/// again past a cut connection, which would make a cut write twice.
#[test]
fn the_endpoint_refuses_an_idempotency_key_before_anything_runs() {
    let n = start(Options {
        write: true,
        ..opts()
    });
    let auth = format!("Bearer {ROOT}");
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"write","arguments":{"statement":"insert secrets {x: 7}"}}}"#;
    for key in ["k-1", ""] {
        let a = n.post_raw(
            "POST",
            "/_mcp",
            &[
                ("Authorization", &auth),
                ("MCP-Protocol-Version", "2025-11-25"),
                ("Idempotency-Key", key),
            ],
            body,
        );
        assert_eq!(a.status, 400, "{}", a.body);
        assert_eq!(error_code(&a), -32600, "{}", a.body);
        assert!(a.body.contains("Idempotency-Key"), "{}", a.body);
    }
    let (_, s) = n.call(Some(ROOT), "query", r#"{"query":"get secrets count"}"#);
    assert_eq!(
        at(&s, &["rows", "0", "count"]),
        &Value::Int(1),
        "nothing written: {s:?}"
    );

    let dir = std::env::temp_dir().join(format!(
        "fennec-mcp-keyed-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    let t = tenants.create("acme").unwrap();
    setup(&mut t.db.write().unwrap(), DOCS);
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let tn = Node { port, access: None };
    let a = tn.post_raw(
        "POST",
        "/t/acme/_mcp",
        &[
            ("MCP-Protocol-Version", "2025-11-25"),
            ("Idempotency-Key", "k-2"),
        ],
        body,
    );
    assert_eq!(a.status, 400, "{}", a.body);
    assert_eq!(error_code(&a), -32600, "{}", a.body);
    let g = t.db.read().unwrap();
    let all = fennec_ql::parse_one("get secrets").unwrap();
    assert_eq!(g.query(&all, &[]).unwrap().rows().unwrap().rows.len(), 1);
    drop(g);
    drop(t);
    let _ = std::fs::remove_dir_all(dir);
}

/// A message past the request's budget of values (`Config::max_values`) is
/// 413 before any tool runs, a JSON-RPC error naming the bound; one inside
/// it whose tool reads its parameters again through `/query`'s path, past
/// it there, is the tool's 413 -- an argument is counted twice -- and
/// nothing it would have written is.
#[test]
fn a_message_past_the_budget_of_values_is_413() {
    let n = serve(
        Config {
            token: Some(ROOT.into()),
            mcp: Some(Arc::new(Options {
                write: true,
                ..opts()
            })),
            max_values: 1000,
            ..Config::default()
        },
        DOCS,
    );
    let titles = |k: usize| vec!["\"fox\""; k].join(",");
    let read = |k: usize| {
        format!(
            r#"{{"query":"get docs select title where title in $1","params":[[{}]]}}"#,
            titles(k)
        )
    };
    let a = n.modern(
        Some(ROOT),
        3,
        "tools/call",
        &format!(r#"{{"name":"query","arguments":{}}}"#, read(2000)),
    );
    assert_eq!(a.status, 413, "{}", a.body);
    assert_eq!(error_code(&a), -32600);
    assert!(a.body.contains("more than 1000 values"), "{}", a.body);
    let (err, s) = n.call(Some(ROOT), "query", &read(600));
    assert!(err, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(413));
    let del = format!(
        r#"{{"statement":"del docs where title in $1","params":[[{}]]}}"#,
        titles(600)
    );
    let (err, s) = n.call(Some(ROOT), "write", &del);
    assert!(err, "{s:?}");
    assert_eq!(at(&s, &["status"]), &Value::Int(413));
    // Within it, read twice.
    let (err, s) = n.call(Some(ROOT), "query", &read(300));
    assert!(!err, "{s:?}");
    assert!(format!("{s:?}").contains("fox"), "{s:?}");
}
