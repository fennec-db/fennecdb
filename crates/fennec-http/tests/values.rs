//! A request reads into at most `Config::max_values` values
//! (docs/design/http.md#a-bodys-values): `/query`'s parameters to the
//! value, `/batch`'s lines together, a REST document's `json` field and a
//! statement's literal list each refused 413 naming the bound, nothing
//! written and no key kept; a held write's every run read into a budget of
//! its own; and a named statement's stored text charged to no request.

use fennec_core::prelude::*;
use fennec_http::{Config, Server};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const MAX: usize = 1000;

struct Node {
    port: u16,
    server: Arc<Server>,
}

fn start() -> Node {
    fennec_http::audit::set_delay(0);
    let mut db = Database::new();
    for sql in [
        "create collection t (name text, n int, data json)",
        "put t {name: \"seed\", n: 0}",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        max_connections: 0,
        max_values: MAX,
        ..Config::default()
    };
    let server = Arc::new(Server::new(Arc::new(RwLock::new(db)), cfg));
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = Arc::clone(&server);
    std::thread::spawn(move || {
        let _ = s.serve_on(listener);
    });
    Node { port, server }
}

/// One request on a connection of its own: its status and body.
fn post(port: u16, path: &str, body: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut w = s.try_clone().unwrap();
    let mut head = format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    w.write_all(head.as_bytes()).unwrap();
    w.write_all(body.as_bytes()).unwrap();
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut len = 0;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    (status, String::from_utf8(body).unwrap())
}

fn query(port: u16, sql: &str, params: &str) -> (u16, String) {
    post(port, "/query", &body(sql, params), &[])
}

fn body(sql: &str, params: &str) -> String {
    let mut b = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut b, sql);
    b.push_str(&format!(",\"params\":{params}}}"));
    b
}

/// `n` strings, as JSON's list of them.
fn strings(n: usize) -> String {
    format!("[{}]", vec!["\"a\""; n].join(","))
}

fn count(port: u16) -> String {
    query(port, "get t count", "[]").1
}

/// Refused as too large, naming the bound.
fn past(a: &(u16, String)) {
    assert_eq!(a.0, 413, "{}", a.1);
    assert!(a.1.contains(&format!("more than {MAX} values")), "{}", a.1);
}

#[test]
fn a_query_reads_its_budget_to_the_value_and_is_refused_past_it() {
    let n = start();
    let sql = "get t where name in $1";
    // Its statement kept: the text is read once (`api::parsed`), and the
    // body's values are each request's whole count.
    assert_eq!(query(n.port, sql, "[[\"x\"]]").0, 200);
    // The body's two members a value each, the list parameter one, and
    // its elements.
    let a = query(n.port, sql, &format!("[{}]", strings(MAX - 3)));
    assert_eq!(a.0, 200, "{}", a.1);
    past(&query(n.port, sql, &format!("[{}]", strings(MAX - 2))));
    // The next request has its own.
    assert_eq!(query(n.port, sql, "[[\"x\"]]").0, 200);
}

#[test]
fn a_batch_is_one_budget_and_says_its_line() {
    let n = start();
    let line = body("get t where name in $1", &format!("[{}]", strings(400)));
    let two = [line.as_str(), line.as_str()].join("\n");
    assert_eq!(post(n.port, "/batch", &two, &[]).0, 200);
    let three = [line.as_str(), line.as_str(), line.as_str()].join("\n");
    let a = post(n.port, "/batch", &three, &[]);
    past(&a);
    assert!(a.1.contains("(batch line 3)"), "{}", a.1);
}

#[test]
fn a_document_past_the_budget_writes_nothing_and_keeps_no_key() {
    let n = start();
    let before = count(n.port);
    let zeros = format!("[{}]", vec!["0"; 2 * MAX].join(","));
    let doc = format!("{{\"name\":\"big\",\"data\":{zeros}}}");
    past(&post(n.port, "/t", &doc, &[]));
    // Read as written, as a json field's list is: a value a number.
    let put = format!("put t {{name: \"big\", data: {zeros}}}");
    past(&query(n.port, &put, "[]"));
    // A statement's own literal list, a token and an expression each.
    let listed = format!("get t where name in {}", strings(MAX));
    past(&query(n.port, &listed, "[]"));
    // Nothing ran, so the key keeps nothing: sent again with what fits,
    // the write is made, not refused as another request's key.
    let key = [("Idempotency-Key", "big-1")];
    past(&post(n.port, "/t", &doc, &key));
    let small = r#"{"name":"small","data":[1,2]}"#;
    let a = post(n.port, "/t", small, &key);
    assert_eq!(a.0, 201, "{}", a.1);
    let after = query(n.port, "get t count where name = 'big'", "[]").1;
    assert!(after.contains("\"count\":0"), "{after} (before: {before})");
}

/// Waits for `n` requests held on `node`, an event rather than a time.
fn until_held(node: &Node, n: usize) {
    let t = Instant::now();
    while node.server.waits().held < n {
        assert!(t.elapsed() < Duration::from_secs(20), "{n} never held");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_held_writes_every_run_reads_into_a_budget_of_its_own() {
    let n = start();
    let port = n.port;
    // Six hundred values a run: two runs in one budget would be past it.
    let mut names = vec!["\"a\""; 599];
    names.push("\"woken\"");
    let params = format!("[[{}]]", names.join(","));
    let held = std::thread::spawn(move || {
        post(
            port,
            "/query",
            &body("set t {n: 1} where name in $1", &params),
            &[("Fennec-Wait", "20000")],
        )
    });
    until_held(&n, 1);
    assert_eq!(query(n.port, "put t {name: \"woken\", n: 0}", "[]").0, 200);
    let (status, answer) = held.join().unwrap();
    assert_eq!(status, 200, "{answer}");
    assert!(answer.contains("\"affected\":1"), "{answer}");
}

#[test]
fn a_named_statements_stored_text_is_charged_to_no_request() {
    let n = start();
    // Read once as the request's, about 770 values; read again as the
    // database's own -- its digest, and as written for its list -- in no
    // budget, or the definition would be past it.
    let names = vec!["'x'"; 250].join(",");
    let define = format!("create statement s() as get t select name where name in [{names}]");
    let a = query(n.port, &define, "[]");
    assert_eq!(a.0, 200, "{}", a.1);
    let a = query(n.port, "call s()", "[]");
    assert_eq!(a.0, 200, "{}", a.1);
}
