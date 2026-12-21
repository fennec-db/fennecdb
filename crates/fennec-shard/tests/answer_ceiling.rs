//! A node's answer past the router's `--http-max-answer-bytes` is copied
//! to its client as it comes, never held whole and never refused
//! (docs/design/router.md#an-answer-held-whole): the router reads an answer
//! under it whole to forward it, a second copy beside the node's, and the
//! ceiling bounds that copy. Refused, a write's answer told a write that
//! landed as one that did not, and a `/_changes` page its cursor asked for
//! was a 502 its consumer could not page past. Copied, a read's answer, a
//! write's and a `/_changes` page each reach the client as the node wrote
//! them; the head goes on before the node has sent the body, home and from
//! a read replica alike; and a node that breaks off cuts the client's
//! connection short of the length its head promised.

use fennec_http::tenants::{Replicated, Tenants};
use fennec_shard::directory::{Directory, Node, State};
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// A router over `dir`, near `region`, whose ceiling is `most`.
fn router_over(dir: Directory, region: Option<&str>, most: usize) -> String {
    let config = Config {
        addr: "127.0.0.1:0".into(),
        max_answer_bytes: most,
        upstream_timeout: Duration::from_secs(10),
        region: region.map(String::from),
        ..Config::default()
    };
    let router = Router::new(dir, config);
    let listener = router.bind().unwrap();
    let local = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    local
}

/// A router over the one node `node`, holding acme, whose ceiling is `most`.
fn router(node: &str, most: usize) -> String {
    let mut dir = Directory::in_memory();
    let n1 = Node {
        addr: node.into(),
        token: "adm".into(),
        ..Node::default()
    };
    dir.set_node("n1", n1).unwrap();
    dir.place("acme", "n1", State::Active).unwrap();
    router_over(dir, None, most)
}

/// The status and body of `method target` with `body` and the header
/// lines `extra`.
fn ask_with(addr: &str, (method, target, extra): (&str, &str, &str), body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer data\r\n\
         {extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let body = out
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_string();
    (out[9..12].parse().unwrap(), body)
}

fn ask(addr: &str, method: &str, target: &str, body: &str) -> (u16, String) {
    ask_with(addr, (method, target, ""), body)
}

fn query(q: &str) -> String {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    body
}

/// `n` rows of some 100 bytes, numbered from `from`.
fn rows(from: usize, n: usize) -> String {
    let rows: Vec<String> = (from..from + n)
        .map(|i| format!("{{n: {i}, s: '{}'}}", "y".repeat(80)))
        .collect();
    format!("[{}]", rows.join(", "))
}

#[test]
fn a_forwarded_answer_past_the_routers_ceiling_is_copied_whole() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-ceiling-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // Replicating, its tenants keep their writes for `/_changes`.
    let tenants = Tenants::new(&dir).unwrap().with_replication(Replicated {
        token: "repl".into(),
        buffer: 8 << 20,
        upstream: None,
        sync_on_write: true,
    });
    let tenants = Arc::new(tenants);
    tenants.create("acme").unwrap();
    // The node holds no ceiling: the router's alone is met.
    let server = fennec_http::Server::with_tenants(
        Arc::clone(&tenants),
        fennec_http::Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            token: Some("data".into()),
            // A write is on disk before it is answered: `/_changes` reads
            // only what an fsync covered.
            sync_on_write: true,
            max_answer_bytes: usize::MAX,
            ..fennec_http::Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let node = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    for q in [
        "create collection t (n int, s text)".to_string(),
        format!("put t {}", rows(1, 40)),
    ] {
        assert_eq!(
            ask(&node, "POST", "/t/acme/query", &query(&q)).0,
            200,
            "{q}"
        );
    }
    let (status, whole) = ask(&node, "GET", "/t/acme/t", "");
    assert_eq!(status, 200, "{whole}");

    // Held whole at the ceiling, copied a byte past it: the same answer.
    let at = router(&node, whole.len());
    assert_eq!(ask(&at, "GET", "/t/acme/t", ""), (200, whole.clone()));
    let under = router(&node, whole.len() - 1);
    assert_eq!(ask(&under, "GET", "/t/acme/t", ""), (200, whole.clone()));
    // Its head goes through: a `HEAD` reads no body.
    assert_eq!(ask(&under, "HEAD", "/t/acme/t", "").0, 200);

    // A write's answer past the ceiling is what it landed: answered, and
    // sent again under its key, the same answer, the write landed once.
    let small = router(&node, 1_000);
    let keyed = ("POST", "/t/acme/query", "Idempotency-Key: k-ceiling-1\r\n");
    let insert = query(&format!("insert t {} returning *", rows(41, 12)));
    let (status, first) = ask_with(&small, keyed, &insert);
    assert_eq!(status, 200, "{first}");
    assert!(first.len() > 1_000 && first.contains("\"n\":52"), "{first}");
    assert_eq!(ask_with(&small, keyed, &insert), (200, first));
    let (_, now) = ask(&node, "GET", "/t/acme/t", "");
    assert_eq!(now.matches("\"id\":").count(), 52, "the write landed once");
    let put = query(&format!("put t {} returning *", rows(53, 12)));
    let (status, wrote) = ask(&small, "POST", "/t/acme/query", &put);
    assert_eq!(status, 200, "{wrote}");
    assert!(wrote.contains("\"n\":64"), "{wrote}");

    // A `/_changes` page is what its cursor asked for, the node's own.
    let page = "/t/acme/_changes?since=0&limit=1000";
    let (status, changes) = ask(&node, "GET", page, "");
    assert_eq!(status, 200, "{changes}");
    assert!(changes.len() > 1_000, "{changes}");
    assert_eq!(ask(&small, "GET", page, ""), (200, changes));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stand-in node answering `GET /t/acme/t` with a body of `length`
/// bytes: its head and the first `first` of them, then, as `told` says
/// for each request, the rest (`true`) or its connection closed, the body
/// broken off (`false`). Anything else it is asked it answers 503.
fn stand_in(length: usize, first: usize, told: mpsc::Receiver<bool>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let told = Arc::new(Mutex::new(told));
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let told = Arc::clone(&told);
            std::thread::spawn(move || {
                let mut asked = Vec::new();
                let mut chunk = [0u8; 4096];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => asked.extend_from_slice(&chunk[..n]),
                    }
                }
                if !asked.starts_with(b"GET /t/acme/t ") {
                    let _ = c.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
                    );
                    return;
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
                let _ = c.write_all(head.as_bytes());
                let _ = c.write_all(&vec![b'x'; first]);
                let whole = told.lock().unwrap().recv().unwrap_or(false);
                if whole {
                    let _ = c.write_all(&vec![b'x'; length - first]);
                }
            });
        }
    });
    addr
}

/// The head of `GET /t/acme/t` at `router`, marked a read where `marked`,
/// and the stream it came on, read up to the head's end and `first` bytes
/// of the body: what reaches a client before the node has sent the rest.
fn head_of(router: &str, marked: bool, first: usize) -> (String, TcpStream) {
    let mut s = TcpStream::connect(router).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mark = if marked {
        "Fennec-Read: replica\r\n"
    } else {
        ""
    };
    write!(
        s,
        "GET /t/acme/t HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer data\r\n\
         {mark}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut got = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            if got.len() >= at + 4 + first {
                break at;
            }
        }
        let n = s
            .read(&mut chunk)
            .expect("the head and the body's first bytes, before the node sent the rest");
        assert!(n > 0, "ended: {}", String::from_utf8_lossy(&got));
        got.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&got[..end]).to_string();
    (head, s)
}

/// What is left of the stream past the head and the bytes already read.
fn rest_of(mut s: TcpStream) -> usize {
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest);
    rest.len()
}

/// The answer past the ceiling is copied as it comes, never held whole:
/// its head and first bytes reach the client while the node holds the rest
/// back -- held whole, the client read nothing until the node sent all of
/// it -- the answer from home and a read replica's alike, a replica's
/// otherwise read whole before a byte goes on. A node that breaks off
/// leaves its client short of the length the head promised, its connection
/// ended: never an answer believed whole.
#[test]
fn an_answer_past_the_ceiling_reaches_its_client_as_it_comes() {
    const LENGTH: usize = 600_000;
    const FIRST: usize = 2_000;
    let (to_home, home_told) = mpsc::channel();
    let (to_copy, copy_told) = mpsc::channel();
    let home = stand_in(LENGTH, FIRST, home_told);
    let copy = stand_in(LENGTH, FIRST, copy_told);
    let mut dir = Directory::in_memory();
    for (name, addr, region) in [("n1", &home, "eu"), ("n2", &copy, "us")] {
        let n = Node {
            addr: addr.clone(),
            token: "adm".into(),
            region: region.into(),
            ..Node::default()
        };
        dir.set_node(name, n).unwrap();
    }
    dir.place("acme", "n1", State::Active).unwrap();
    dir.set_reader("acme", "n2", "n1", None, false).unwrap();
    let at = router_over(dir, Some("us"), 100_000);
    for (marked, told) in [(false, &to_home), (true, &to_copy)] {
        let (head, s) = head_of(&at, marked, FIRST);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {LENGTH}")),
            "{head}"
        );
        told.send(true).unwrap();
        assert_eq!(rest_of(s), LENGTH - FIRST, "marked: {marked}");
        // Broken off: short of its length, the connection ended.
        let (head, s) = head_of(&at, marked, FIRST);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        told.send(false).unwrap();
        assert!(rest_of(s) < LENGTH - FIRST, "marked: {marked}");
    }
}
