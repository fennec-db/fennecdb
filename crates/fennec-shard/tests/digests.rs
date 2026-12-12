//! A move compares its two copies before its flip: the frozen source's and
//! the installed target's digests (`GET /_admin/tenants/<t>/digest`), the
//! same rows at the same change, or the move undone as a failed install
//! is -- the source thawed, the target's copy taken back, the directory
//! as it was.

use fennec_core::prelude::*;
use fennec_http::tenants::Tenants;
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

struct Node {
    addr: String,
    dir: PathBuf,
    tenants: Arc<Tenants>,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(tag: &str, build: impl FnOnce(Tenants) -> Tenants) -> Node {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-shard-digests-{tag}-{}-{:?}",
        std::process::id(),
        Instant::now()
    ));
    let tenants = Arc::new(build(Tenants::new(&dir).unwrap()));
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { addr, dir, tenants }
}

fn call(port: u16, method: &str, target: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

fn query(port: u16, tenant: &str, q: &str) -> (u16, String) {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    call(port, "POST", &format!("/t/{tenant}/query"), &body)
}

/// A router over `n1` and `n2`, the second built by `build`.
fn cluster(tag: &str, build: impl FnOnce(Tenants) -> Tenants) -> (u16, Node, Node) {
    let n1 = node(&format!("{tag}1"), |t| t);
    let n2 = node(&format!("{tag}2"), build);
    let router = Router::new(
        Directory::in_memory(),
        Config {
            addr: "127.0.0.1:0".into(),
            ..Config::default()
        },
    );
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    for (i, n) in [&n1, &n2].iter().enumerate() {
        let body = format!(r#"{{"addr":"{}","token":"adm-{tag}{}"}}"#, n.addr, i + 1);
        let r = call(port, "PUT", &format!("/_shard/nodes/n{}", i + 1), &body);
        assert_eq!(r.0, 201, "{}", r.1);
    }
    (port, n1, n2)
}

const NOTES: &str = "create collection notes (title text)";

/// A move whose target holds another row than its source once its install
/// answered -- n2 reading the image into another document, at the same
/// change -- fails before its flip, both digests named: the tenant stays
/// on its source, which takes writes again, and no copy stays on the
/// target. Moved again with the target reading it as it is, it goes, the
/// copies compared.
#[test]
fn a_move_whose_target_holds_another_row_is_undone_before_its_flip() {
    // What n2's first open of a tenant takes in place of its image: the
    // same statements, another title.
    let other = {
        let mut db = Database::new();
        for q in [NOTES, r#"put notes {title: "y"}"#] {
            db.execute_with(&fennec_ql::parse_one(q).unwrap(), &[])
                .unwrap();
        }
        db.snapshot()
    };
    let armed = Arc::new(AtomicBool::new(true));
    let arm = Arc::clone(&armed);
    let (port, n1, n2) = cluster("differ", move |t| {
        t.with_setup(move |db| {
            if !arm.swap(false, Ordering::SeqCst) {
                return Ok(());
            }
            let mut fresh = Database::new();
            fresh.load(&other)?;
            db.adopt(fresh, &other)
        })
    });
    let r = call(port, "PUT", "/_shard/tenants/acme", r#"{"node":"n1"}"#);
    assert_eq!(r.0, 201, "{}", r.1);
    for q in [NOTES, r#"put notes {title: "x"}"#] {
        let r = query(port, "acme", q);
        assert_eq!(r.0, 200, "{q}: {}", r.1);
    }

    let r = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(r.0, 502, "{}", r.1);
    assert!(!armed.load(Ordering::SeqCst), "n2 never opened the image");
    // The rows differ, not where the copies stand: both digests of `notes`
    // named, and no change or lineage.
    assert!(r.1.contains("`notes`: 1 rows, digest "), "{}", r.1);
    assert_eq!(r.1.matches("1 rows, digest ").count(), 2, "{}", r.1);
    assert!(!r.1.contains("change "), "{}", r.1);
    assert!(!r.1.contains("lineage "), "{}", r.1);

    let r = call(port, "GET", "/_shard/tenants", "");
    assert_eq!(r.1, r#"[{"name":"acme","node":"n1","state":"active"}]"#);
    assert_eq!(n1.tenants.names(), ["acme"]);
    assert!(n2.tenants.names().is_empty());
    let r = query(port, "acme", r#"put notes {title: "after"}"#);
    assert_eq!(r.0, 200, "{}", r.1);

    let r = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(r.0, 200, "{}", r.1);
    assert!(r.1.contains(r#""compared":true"#), "{}", r.1);
    let r = query(port, "acme", "get notes order id");
    assert!(
        r.1.contains(r#""x""#) && r.1.contains(r#""after""#),
        "{}",
        r.1
    );
    assert_eq!(n2.tenants.names(), ["acme"]);
}

/// A move of a tenant holding a row past its time, the sweeper's minute
/// falling inside it: n2's open of its copy -- the comparison's digest --
/// sweeps the frozen source as the sweeper would, through its fence, and
/// the source is passed over. The copies stand at one change and the move
/// goes compared, the row swept by its new home. Swept there, the source
/// stood a change past its copy and the move was undone, a move each
/// minute's sweep fell inside.
#[test]
fn a_frozen_source_is_not_swept_under_its_move() {
    let source: Arc<OnceLock<Arc<Tenants>>> = Arc::new(OnceLock::new());
    let swept = Arc::new(AtomicUsize::new(usize::MAX));
    let (n1s, sw) = (Arc::clone(&source), Arc::clone(&swept));
    let (port, n1, n2) = cluster("swept", move |t| {
        t.with_setup(move |_| {
            let Some(n1) = n1s.get() else {
                return Ok(());
            };
            if n1.get("acme").is_ok_and(|t| t.is_frozen()) {
                sw.store(n1.sweep_expired("acme").unwrap_or(0), Ordering::SeqCst);
            }
            Ok(())
        })
    });
    assert!(source.set(Arc::clone(&n1.tenants)).is_ok());
    let r = call(port, "PUT", "/_shard/tenants/acme", r#"{"node":"n1"}"#);
    assert_eq!(r.0, 201, "{}", r.1);
    for q in [
        "create collection holds (owner text, until timestamp @ttl(1ms))",
        r#"put holds [{owner: "a", until: 1}, {owner: "b", until: "2999-01-01"}]"#,
    ] {
        let r = query(port, "acme", q);
        assert_eq!(r.0, 200, "{q}: {}", r.1);
    }

    let r = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(
        swept.load(Ordering::SeqCst),
        0,
        "the frozen source was swept"
    );
    assert_eq!(r.0, 200, "{}", r.1);
    assert!(r.1.contains(r#""compared":true"#), "{}", r.1);
    assert_eq!(n2.tenants.names(), ["acme"]);
    assert_eq!(n2.tenants.sweep_expired("acme").unwrap(), 1);
    let r = query(port, "acme", "get holds count");
    assert_eq!(r.0, 200, "{}", r.1);
    assert!(r.1.contains(r#""count":1"#), "{}", r.1);
}
