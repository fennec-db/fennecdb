//! `--request-max-rows` (`docs/design/quotas.md#a-requests-rows`): the
//! rows one request of a scoped token examines, a `/batch`'s statements
//! together, refused 400 naming the bound past them on every route that
//! runs a statement -- `/query`, `/batch`, a collection's REST, an MCP
//! tool call, a subscription's seed -- never cut; a call's body held to
//! `--call-max-rows` instead; the server's token and a bound of 0 held to
//! nothing.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::mcp::Options;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";
const POLICY: &str = "small  read\nlarge  read\ntiny  read,write\nevery  call\n";
/// The bound the servers below are told: `small`'s thousand rows fit it,
/// `large`'s two thousand and two of `small`'s scans do not.
const BOUND: usize = 1500;

struct Node {
    port: u16,
    access: Arc<Access>,
    server: Arc<Server>,
}

struct Answer {
    status: u16,
    body: String,
}

/// A server whose scoped callers are held to `rows`, over `small` (1 000
/// rows), `large` (2 000) and `tiny` (ten, `k` `k0` to `k9`), no field
/// indexed, and the statement `every`, which reads every row of `large`.
fn node(rows: usize) -> Node {
    fennec_http::audit::set_delay(0);
    fennec_ql::install();
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let db = Arc::new(RwLock::new(Database::new()));
    {
        let mut db = db.write().unwrap();
        for (c, n) in [("small", 1000), ("large", 2000)] {
            let made = format!("create collection {c} (n int, k text)");
            db.execute(&fennec_ql::parse_one(&made).unwrap()).unwrap();
            let docs: Vec<String> = (0..n)
                .map(|i| format!("{{n: {i}, k: 'k{}'}}", i % 5))
                .collect();
            let put = format!("put {c} [{}]", docs.join(", "));
            db.execute(&fennec_ql::parse_one(&put).unwrap()).unwrap();
        }
        let docs: Vec<String> = (0..10).map(|i| format!("{{n: {i}, k: 'k{i}'}}")).collect();
        for st in [
            "create collection tiny (n int, k text)".to_string(),
            format!("put tiny [{}]", docs.join(", ")),
        ] {
            db.execute(&fennec_ql::parse_one(&st).unwrap()).unwrap();
        }
        let every = "create statement every() as get large select n where n = -1";
        db.execute(&fennec_ql::parse_one(every).unwrap()).unwrap();
    }
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        access: Some(Arc::clone(&access)),
        call_rate: 0,
        request_rate: 0,
        request_max_rows: rows,
        mcp: Some(Arc::new(Options::default())),
        ..Config::default()
    };
    let server = Arc::new(Server::new(db, cfg));
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = Arc::clone(&server);
    std::thread::spawn(move || {
        let _ = serving.serve_on(listener);
    });
    Node {
        port,
        access,
        server,
    }
}

/// One request on a connection of its own. A stream is read until its
/// first `seed` or `error` event.
fn ask(port: u16, token: &str, method: &str, target: &str, headers: &str, body: &str) -> Answer {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         {headers}Content-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let stream = target.ends_with("/changes");
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&out);
        if stream && (text.contains("event: error\n") || text.contains("event: seed\n")) {
            break;
        }
    }
    let out = String::from_utf8_lossy(&out).into_owned();
    let body = out
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_string();
    Answer {
        status: out[9..12].parse().unwrap(),
        body,
    }
}

fn line(q: &str) -> String {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    body
}

impl Node {
    fn scoped(&self) -> String {
        self.access.mint(r#"{"sub":"alice"}"#).unwrap()
    }

    fn ask(&self, token: &str, method: &str, target: &str, headers: &str, body: &str) -> Answer {
        ask(self.port, token, method, target, headers, body)
    }

    fn query(&self, token: &str, q: &str) -> Answer {
        self.ask(token, "POST", "/query", "", &line(q))
    }

    /// MCP's `query` tool, as a model calls it.
    fn mcp_query(&self, token: &str, q: &str) -> Answer {
        const MODERN: &str = "2026-07-28";
        let mut args = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut args, q);
        args.push('}');
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"query","arguments":{args},"_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/clientCapabilities":{{}},"io.modelcontextprotocol/clientInfo":{{"name":"test","version":"1"}}}}}}}}"#
        );
        let headers = format!(
            "MCP-Protocol-Version: {MODERN}\r\nMcp-Method: tools/call\r\nMcp-Name: query\r\n"
        );
        self.ask(token, "POST", "/_mcp", &headers, &body)
    }
}

/// Each way a scoped token's statement runs, once within the bound and
/// once past it: past it the request is refused naming `--request-max-rows`
/// -- 400, or the tool's or the stream's error -- and nothing of it is
/// answered.
#[test]
fn a_scoped_request_past_its_rows_is_refused_on_every_route() {
    let node = node(BOUND);
    let alice = node.scoped();
    let refused = |a: &Answer, what: &str| {
        assert!(
            a.body.contains("--request-max-rows"),
            "{what}: {} {}",
            a.status,
            a.body
        );
    };
    // `/query`: a scan of a thousand rows, then of two thousand.
    let a = node.query(&alice, "get small select n where n = -1");
    assert_eq!(a.status, 200, "{}", a.body);
    let a = node.query(&alice, "get large select n where n = -1");
    assert_eq!(a.status, 400, "{}", a.body);
    refused(&a, "/query");
    // `/batch`: two scans of a thousand, one budget for both.
    let batch = [
        line("get small select n where n = -1"),
        line("get small select n where n = -2"),
    ];
    let a = node.ask(&alice, "POST", "/batch", "", &batch.join("\n"));
    assert_eq!(a.status, 400, "{}", a.body);
    refused(&a, "/batch");
    // A collection's REST read, its filter on a field no index holds.
    let a = node.ask(&alice, "GET", "/small?n=eq.-1", "", "");
    assert_eq!(a.status, 200, "{}", a.body);
    let a = node.ask(&alice, "GET", "/large?n=eq.-1", "", "");
    assert_eq!(a.status, 400, "{}", a.body);
    refused(&a, "REST");
    // An MCP tool call, a request of its own.
    let a = node.mcp_query(&alice, "get small select n where n = -1");
    assert!(!a.body.contains(r#""isError":true"#), "{}", a.body);
    let a = node.mcp_query(&alice, "get large select n where n = -1");
    assert!(a.body.contains(r#""isError":true"#), "{}", a.body);
    refused(&a, "MCP");
    // A subscription's seed, told in its `error` event.
    let a = node.ask(&alice, "GET", "/small/changes", "", "");
    assert!(a.body.contains("event: seed\n"), "{}", a.body);
    let a = node.ask(&alice, "GET", "/large/changes", "", "");
    assert!(a.body.contains("event: error\n"), "{}", a.body);
    refused(&a, "a subscription");
    // A facet's pass is charged: a thousand rows read, then counted.
    let a = node.query(&alice, "get small select n where n >= 0 facet k limit 1");
    assert_eq!(a.status, 400, "{}", a.body);
    refused(&a, "a facet");
}

/// A call's body is held to `--call-max-rows` alone: its two thousand
/// rows are its own, past the request's bound.
#[test]
fn a_call_is_held_to_its_own_rows() {
    let node = node(BOUND);
    let alice = node.scoped();
    let a = node.ask(&alice, "POST", "/_call/every", "", r#"{"params":{}}"#);
    assert_eq!(a.status, 200, "{}", a.body);
    let a = node.query(&alice, "call every");
    assert_eq!(a.status, 200, "{}", a.body);
}

/// The server's token is held to nothing, and a bound of 0 holds no one.
#[test]
fn the_server_token_and_a_bound_of_zero_are_unheld() {
    for (rows, token) in [(BOUND, None), (0, Some(()))] {
        let node = node(rows);
        let caller = match token {
            None => ROOT.to_string(),
            Some(()) => node.scoped(),
        };
        let a = node.query(&caller, "get large select n where n = -1");
        assert_eq!(a.status, 200, "{rows}: {}", a.body);
        let batch = [
            line("get large select n where n = -1"),
            line("get large select n where n = -2"),
        ];
        let a = node.ask(&caller, "POST", "/batch", "", &batch.join("\n"));
        assert_eq!(a.status, 200, "{rows}: {}", a.body);
        let a = node.ask(&caller, "GET", "/large/changes", "", "");
        assert!(a.body.contains("event: seed\n"), "{rows}: {}", a.body);
    }
}

/// A scoped stream's every turn is held to the bound as a request is: its
/// filter's inner `get` is answered again at the turn after a write to
/// `small`, and once `small` has grown past the bound that turn is
/// refused, told in its `error` event, where it went on uncharged.
#[test]
fn a_scoped_streams_turn_is_held_to_the_bound() {
    let node = node(BOUND);
    let alice = node.scoped();
    // Seeded within it: the inner `get` reads `small`'s thousand rows.
    let mut s = TcpStream::connect(("127.0.0.1", node.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(
        s,
        "GET /tiny/changes?where=k+in+(get+small+select+k+where+n+%3E%3D+0) HTTP/1.1\r\n\
         Host: localhost\r\nAuthorization: Bearer {alice}\r\n\r\n"
    )
    .unwrap();
    let mut seen = String::new();
    let mut buf = [0u8; 8192];
    let mut until = |seen: &mut String, what: &[&str]| loop {
        if what.iter().any(|w| seen.contains(w)) {
            return;
        }
        let n = s.read(&mut buf).unwrap_or(0);
        assert!(n > 0, "the stream ended: {seen}");
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    };
    until(&mut seen, &["event: seed\n", "event: error\n"]);
    assert!(seen.contains("event: seed\n"), "{seen}");
    let seeded = seen.len();
    // `small` grown past the bound, a row naming `k9` among its rows, so
    // the shape holds one more of `tiny`'s rows.
    let docs: Vec<String> = (0..600).map(|i| format!("{{n: {i}, k: 'k9'}}")).collect();
    let a = node.query(ROOT, &format!("put small [{}]", docs.join(", ")));
    assert_eq!(a.status, 200, "{}", a.body);
    until(&mut seen, &["event: change\n", "event: error\n"]);
    let after = &seen[seeded..];
    assert!(after.contains("event: error\n"), "{after}");
    assert!(after.contains("--request-max-rows"), "{after}");
}

/// A held write's runs (`Fennec-Wait`) are one request: the run a write
/// woke starts from the rows its first run left, and is refused where it
/// would have been given the bound again.
#[test]
fn a_held_writes_runs_share_its_rows() {
    let node = node(BOUND);
    let alice = node.scoped();
    let port = node.port;
    // Each run reads `small` whole for its inner `get`, a thousand rows of
    // the 1 500, and finds nothing to write until a row of `small` says
    // `zz`.
    let held = std::thread::spawn(move || {
        ask(
            port,
            &alice,
            "POST",
            "/query",
            "Fennec-Wait: 20000\r\n",
            &line("set tiny {k: 'done'} where n in (get small select n where k = 'zz')"),
        )
    });
    // Held: its first run wrote nothing.
    let t = std::time::Instant::now();
    while node.server.waits().held < 1 {
        assert!(!held.is_finished(), "answered before it was held");
        assert!(t.elapsed() < Duration::from_secs(20), "never held");
        std::thread::sleep(Duration::from_millis(1));
    }
    let a = node.query(ROOT, "insert small {n: 5, k: 'zz'}");
    assert_eq!(a.status, 200, "{}", a.body);
    let a = held.join().unwrap();
    assert_eq!(a.status, 400, "{}", a.body);
    assert!(a.body.contains("--request-max-rows"), "{}", a.body);
    let a = node.query(ROOT, "get tiny select n where k = 'done'");
    assert_eq!(a.body.matches("\"n\"").count(), 0, "{}", a.body);
}
