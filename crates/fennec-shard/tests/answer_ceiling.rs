//! A node's answer past the router's `--http-max-answer-bytes` is refused
//! 502 from its head, its body never read, never cut, naming the ceiling
//! (docs/design/router.md#an-answer-held-whole): the router reads an answer
//! whole to forward it, a second copy of it beside the node's. One of
//! exactly the ceiling's bytes goes through whole, and its `HEAD`, which
//! reads no body, goes through past it.

use fennec_http::tenants::Tenants;
use fennec_shard::directory::{Directory, Node, State};
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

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
    let config = Config {
        addr: "127.0.0.1:0".into(),
        max_answer_bytes: most,
        upstream_timeout: Duration::from_secs(10),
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

fn ask(addr: &str, method: &str, target: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer data\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

#[test]
fn a_forwarded_answer_past_the_routers_ceiling_is_refused_whole_at_it_forwarded() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-ceiling-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    tenants.create("acme").unwrap();
    // The node holds no ceiling: the router's alone is met.
    let server = fennec_http::Server::with_tenants(
        Arc::clone(&tenants),
        fennec_http::Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            token: Some("data".into()),
            max_answer_bytes: usize::MAX,
            ..fennec_http::Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let node = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let rows: Vec<String> = (1..=40)
        .map(|i| format!("{{n: {i}, s: '{}'}}", "y".repeat(80)))
        .collect();
    for q in [
        "create collection t (n int, s text)".to_string(),
        format!("put t [{}]", rows.join(", ")),
    ] {
        let body = format!(r#"{{"query":"{q}"}}"#);
        assert_eq!(ask(&node, "POST", "/t/acme/query", &body).0, 200, "{q}");
    }
    let (status, whole) = ask(&node, "GET", "/t/acme/t", "");
    assert_eq!(status, 200, "{whole}");

    let at = router(&node, whole.len());
    assert_eq!(ask(&at, "GET", "/t/acme/t", ""), (200, whole.clone()));
    let under = router(&node, whole.len() - 1);
    let (status, refused) = ask(&under, "GET", "/t/acme/t", "");
    assert_eq!(status, 502, "{refused}");
    let bound = (whole.len() - 1).to_string();
    for word in [&bound[..], "--http-max-answer-bytes", "limit"] {
        assert!(refused.contains(word), "{refused}");
    }
    // Its head goes through: a `HEAD` reads no body.
    assert_eq!(ask(&under, "HEAD", "/t/acme/t", "").0, 200);
    // A page under the ceiling goes through on the same router.
    let (status, page) = ask(&under, "GET", "/t/acme/t?limit=5", "");
    assert_eq!(status, 200, "{page}");
    let _ = std::fs::remove_dir_all(&dir);
}
