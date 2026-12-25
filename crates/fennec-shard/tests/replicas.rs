//! Tenant replicas: a node whose tenants are followed by another, and a
//! failover that moves them there.
//!
//! Every tenant file has a feed of its own under
//! `/t/<tenant>/_replication`, so a replica node follows the tenant of the
//! same name on the node it is the standby of. The router creates and
//! deletes on both, and `POST /_shard/nodes/<n>/failover` promotes the
//! standby's copies and routes to them -- so a node lost is a promotion,
//! not an outage.

use fennec_http::tenants::{Replicated, Tenants};
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const REPL: &str = "tenant-replication";

struct Node {
    addr: String,
    port: u16,
    dir: PathBuf,
    tenants: Arc<Tenants>,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A node; `follows` makes it the standby of the node at that address.
fn node(tag: &str, follows: Option<&str>) -> Node {
    node_over(tag, follows, |_| {})
}

/// [`node`], with `prepare` putting files in its directory before it starts.
fn node_over(tag: &str, follows: Option<&str>, prepare: impl FnOnce(&std::path::Path)) -> Node {
    let dir = std::env::temp_dir().join(format!("fennec-replicas-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    prepare(&dir);
    let tenants = Arc::new(Tenants::new(&dir).unwrap().with_replication(Replicated {
        token: REPL.into(),
        buffer: 8 << 20,
        upstream: follows.map(|a| format!("http://{a}")),
        sync_on_write: true,
    }));
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        // A replica is sent what an fsync covered, so a node that feeds one
        // syncs as it answers -- `fennec-server --sync always` does this.
        sync_on_write: true,
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node {
        addr: addr.to_string(),
        port: addr.port(),
        dir,
        tenants,
    }
}

fn call(port: u16, method: &str, target: &str, body: &str, auth: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let auth = auth.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out[9..12].parse().unwrap();
    let body = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, body.to_string())
}

/// The router's count of copies promoted, by `copy`: whether the copy was
/// connected to its primary as its promotion began.
fn promotions(port: u16, copy: &str) -> u64 {
    let (status, text) = call(port, "GET", "/_metrics", "", None);
    assert_eq!(status, 200, "{text}");
    let line = format!("fennec_router_promotions_total{{copy=\"{copy}\"}} ");
    text.lines()
        .find_map(|l| l.strip_prefix(&line))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {line}in the router's scrape"))
}

fn query(port: u16, path: &str, sql: &str) -> (u16, String) {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, sql);
    body.push('}');
    call(port, "POST", path, &body, None)
}

/// Waits until `sql` on `port` answers with `want` in it.
fn until(port: u16, path: &str, sql: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (_, body) = query(port, path, sql);
        if body.contains(want) {
            return;
        }
        assert!(Instant::now() < deadline, "{path} {sql}: {body}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_nodes_tenants_are_followed_by_its_standby_and_promoted_on_failover() {
    let n1 = node("n1", None);
    let n2 = node("n2", Some(&n1.addr));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(5),
        ..Config::default()
    };
    let router = Router::new(Directory::in_memory(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });

    // n2 is the standby of n1: every tenant placed on n1 gets a file on n2,
    // which follows it.
    for (name, nd) in [("n1", &n1), ("n2", &n2)] {
        let body = format!(r#"{{"addr":"{}","token":"adm-{name}"}}"#, nd.addr);
        assert_eq!(
            call(port, "PUT", &format!("/_shard/nodes/{name}"), &body, None).0,
            201
        );
    }
    let body = format!(
        r#"{{"addr":"{}","token":"adm-n1","standby":"n2"}}"#,
        n1.addr
    );
    assert_eq!(call(port, "PUT", "/_shard/nodes/n1", &body, None).0, 201);
    let (_, nodes) = call(port, "GET", "/_shard/nodes", "", None);
    assert!(nodes.contains("\"standby\":\"n2\""), "{nodes}");

    assert_eq!(call(port, "PUT", "/_shard/tenants/acme", "", None).0, 201);
    assert_eq!(
        query(
            port,
            "/t/acme/query",
            "create collection notes (title text)"
        )
        .0,
        200
    );
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "one"}"#).0,
        200
    );

    // The row is on the replica, which took it from n1's feed.
    until(n2.port, "/t/acme/query", "get notes select title", "one");
    // And the replica refuses a write of its own while it follows.
    let (status, body) = query(n2.port, "/t/acme/query", r#"put notes {title: "no"}"#);
    assert_eq!(status, 403, "{body}");

    // n1 is lost. Its tenants are promoted on n2 and routed there. Its
    // copy says what it knew of its primary, connected here, and the router
    // counts it so (a count of the process's, which other tests' failovers
    // add to).
    let connected = promotions(port, "connected");
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"promoted\":[\"acme\"]"), "{body}");
    assert!(promotions(port, "connected") > connected);
    let (_, tenants) = call(port, "GET", "/_shard/tenants", "", None);
    assert!(tenants.contains("\"node\":\"n2\""), "{tenants}");

    // Writes go on, through the router, on the node that has them now.
    let (status, body) = query(port, "/t/acme/query", r#"put notes {title: "after"}"#);
    assert_eq!(status, 200, "{body}");
    let (_, body) = query(port, "/t/acme/query", "get notes count");
    assert!(body.contains('2'), "{body}");
    // And the failover is over, the pair with it: n1 has no standby to
    // fail over to until it rejoins as n2's.
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("no standby"), "{body}");

    drop(n1);
    drop(n2);
}

/// A tenant's standby reads the writes after its primary's compact as the
/// primary does, and promoted on a failover takes writes that its file
/// holds as it answers them. A compact keeps every place: while it took a
/// dropped field's places out, telling no copy, the standby read every
/// later write of the collection a field early, and after a failover the
/// values it misread were the tenant's.
#[test]
fn a_standby_reads_the_writes_after_a_compact_and_after_its_failover_as_written() {
    let n1 = node("c1", None);
    let n2 = node("c2", Some(&n1.addr));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(5),
        ..Config::default()
    };
    let router = Router::new(Directory::in_memory(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    for (name, nd) in [("n1", &n1), ("n2", &n2)] {
        let body = format!(r#"{{"addr":"{}","token":"adm-c{}"}}"#, nd.addr, &name[1..]);
        assert_eq!(
            call(port, "PUT", &format!("/_shard/nodes/{name}"), &body, None).0,
            201
        );
    }
    let body = format!(
        r#"{{"addr":"{}","token":"adm-c1","standby":"n2"}}"#,
        n1.addr
    );
    assert_eq!(call(port, "PUT", "/_shard/nodes/n1", &body, None).0, 201);
    assert_eq!(call(port, "PUT", "/_shard/tenants/acme", "", None).0, 201);
    let ok = |at: u16, sql: &str| {
        let (status, body) = query(at, "/t/acme/query", sql);
        assert_eq!(status, 200, "{sql}: {body}");
        body
    };
    for sql in [
        "create collection x (a int, b int, c int, d int)",
        "put x {a: 1, b: 2, c: 3, d: 4}",
        "alter collection x drop field b",
        "compact",
        "put x {a: 10, c: 30, d: 40}",
    ] {
        ok(port, sql);
    }
    let xs = "get x select a, c, d order id";
    let want = ok(port, xs);
    assert!(want.contains(r#""a":10,"c":30,"d":40"#), "{want}");
    until(n2.port, "/t/acme/query", xs, r#""a":10,"c":30,"d":40"#);
    let copy = ok(n2.port, xs);
    assert!(copy.contains(r#""a":1,"c":3,"d":4"#), "{copy}");

    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"promoted\":[\"acme\"]"), "{body}");
    // Promoted, it takes writes, through the router, and holds them where
    // its documents' places say.
    ok(port, "put x {a: 100, c: 300, d: 400}");
    ok(port, "compact");
    ok(port, "put x {a: 1000, c: 3000, d: 4000}");
    let now = ok(port, xs);
    let (one, two) = (
        r#""a":100,"c":300,"d":400"#,
        r#""a":1000,"c":3000,"d":4000"#,
    );
    assert!(now.contains(one) && now.contains(two), "{now}");
    // Its file read on its own holds the same.
    let file = std::fs::read(n2.dir.join("acme.fennec")).unwrap();
    let mut db = fennec_core::prelude::Database::new();
    db.load(&file).unwrap();
    let r = db.query(&fennec_ql::parse_one(xs).unwrap(), &[]).unwrap();
    let held: Vec<Vec<fennec_core::prelude::Value>> = r
        .rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| r.values.clone())
        .collect();
    assert_eq!(held.len(), 4);
    assert_eq!(
        held[3],
        [1000, 3000, 4000].map(fennec_core::prelude::Value::Int)
    );
    assert_eq!(held[1], [10, 30, 40].map(fennec_core::prelude::Value::Int));
    drop(n1);
    drop(n2);
}

#[test]
fn a_tenant_deleted_through_the_router_goes_from_the_standby_as_well() {
    let n1 = node("d1", None);
    let n2 = node("d2", Some(&n1.addr));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(5),
        ..Config::default()
    };
    let router = Router::new(Directory::in_memory(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    for (name, nd) in [("n1", &n1), ("n2", &n2)] {
        let body = format!(
            r#"{{"addr":"{}","token":"adm-{}"}}"#,
            nd.addr,
            if name == "n1" { "d1" } else { "d2" }
        );
        assert_eq!(
            call(port, "PUT", &format!("/_shard/nodes/{name}"), &body, None).0,
            201
        );
    }
    let body = format!(
        r#"{{"addr":"{}","token":"adm-d1","standby":"n2"}}"#,
        n1.addr
    );
    assert_eq!(call(port, "PUT", "/_shard/nodes/n1", &body, None).0, 201);

    assert_eq!(call(port, "PUT", "/_shard/tenants/acme", "", None).0, 201);
    assert!(n2.tenants.names().contains(&"acme".to_string()));
    assert_eq!(
        call(port, "DELETE", "/_shard/tenants/acme", "", None).0,
        204
    );
    assert!(!n1.tenants.names().contains(&"acme".to_string()));
    assert!(!n2.tenants.names().contains(&"acme".to_string()));
}

/// A router with nodes `n1` and `n2`, `n2` the standby of `n1`, and the
/// tenant `acme` placed on `n1` with a row on both.
fn paired(tag: &str) -> (Node, Node, u16) {
    let n1 = node(&format!("{tag}1"), None);
    let n2 = node(&format!("{tag}2"), Some(&n1.addr));
    let port = router();
    register(port, "n1", &n1, &format!("adm-{tag}1"), None);
    register(port, "n2", &n2, &format!("adm-{tag}2"), None);
    register(port, "n1", &n1, &format!("adm-{tag}1"), Some("n2"));
    assert_eq!(
        call(
            port,
            "PUT",
            "/_shard/tenants/acme",
            r#"{"node":"n1"}"#,
            None
        )
        .0,
        201
    );
    assert_eq!(
        query(
            port,
            "/t/acme/query",
            "create collection notes (title text)"
        )
        .0,
        200
    );
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "one"}"#).0,
        200
    );
    until(n2.port, "/t/acme/query", "get notes select title", "one");
    (n1, n2, port)
}

fn router() -> u16 {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(10),
        ..Config::default()
    };
    let router = Router::new(Directory::in_memory(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    port
}

fn register(port: u16, name: &str, nd: &Node, token: &str, standby: Option<&str>) -> String {
    record(port, name, &nd.addr, token, standby)
}

/// [`register`] by the address the router is to reach the node at.
fn record(port: u16, name: &str, addr: &str, token: &str, standby: Option<&str>) -> String {
    let standby = standby.map_or(String::new(), |s| format!(r#","standby":"{s}""#));
    let body = format!(r#"{{"addr":"{addr}","token":"{token}"{standby}}}"#);
    let (status, body) = call(port, "PUT", &format!("/_shard/nodes/{name}"), &body, None);
    assert_eq!(status, 201, "{body}");
    body
}

fn is_open(nd: &Node, tenant: &str) -> bool {
    nd.tenants.stats().open.iter().any(|(n, _, _)| n == tenant)
}

/// A replica node's tenant is not closed as idle while it follows: its
/// follower holds the database, so closed, the tenant left it writing the
/// file and the next open put a second database over it. Once promoted it
/// closes like any other -- and opens again as the primary it became,
/// not as a replica of the node it failed over from.
#[test]
fn a_replica_tenant_stays_open_while_it_follows_and_a_primary_once_promoted() {
    let (_n1, n2, port) = paired("idle");
    assert_eq!(n2.tenants.close_idle(Duration::ZERO), 0);
    assert!(is_open(&n2, "acme"));
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "two"}"#).0,
        200
    );
    until(n2.port, "/t/acme/query", "get notes select title", "two");

    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    // Every tenant moved: the pair is over, and n2 takes tenants again.
    let (_, nodes) = call(port, "GET", "/_shard/nodes", "", None);
    assert!(!nodes.contains("\"standby\":\"n2\""), "{nodes}");

    // Promoted, the tenant is closed as any idle one is, and opens again
    // as the primary it is now: writes go on, on n2.
    assert_eq!(n2.tenants.close_idle(Duration::ZERO), 1);
    assert!(!is_open(&n2, "acme"));
    let (status, body) = query(port, "/t/acme/query", r#"put notes {title: "three"}"#);
    assert_eq!(status, 200, "{body}");
    let (_, body) = query(port, "/t/acme/query", "get notes count");
    assert!(body.contains('3'), "{body}");
}

/// The old primary rejoins as the standby of the node its tenants failed
/// over to: recording the pair has the router give the rejoining node a
/// following copy of each tenant -- its own file, a primary's, told to
/// follow -- and the writes taken since the failover reach it.
#[test]
fn a_node_rejoining_as_the_standby_follows_the_new_primary() {
    let (n1, n2, port) = paired("rejoin");
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "after"}"#).0,
        200
    );

    // n1 comes back following n2, with the file it had: a primary's.
    let n1_file = n1.dir.join("acme.fennec");
    let n3 = node_over("rejoin3", Some(&n2.addr), |dir| {
        std::fs::copy(&n1_file, dir.join("acme.fennec")).unwrap();
    });
    let (status, body) = query(n3.port, "/t/acme/query", "get notes count");
    assert_eq!(status, 200, "{body}");
    register(port, "n3", &n3, "adm-rejoin3", None);
    let body = register(port, "n2", &n2, "adm-rejoin2", Some("n3"));
    assert!(body.contains("\"unreplicated\":[]"), "{body}");

    until(n3.port, "/t/acme/query", "get notes select title", "after");
    let (status, body) = query(n3.port, "/t/acme/query", r#"put notes {title: "no"}"#);
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "later"}"#).0,
        200
    );
    until(n3.port, "/t/acme/query", "get notes select title", "later");
}

/// A standby holds its primary's tenants as replicas, so no tenant is
/// placed on one or moved to one. It won the placement on a tie of empty
/// disks, the name sorting first, and a move onto a source's own standby
/// deleted the tenant from every node while answering "source_removed".
#[test]
fn a_tenant_is_never_placed_on_or_moved_to_a_standby() {
    let main = node("pmain", None);
    let backup = node("pbackup", Some(&main.addr));
    let other = node("pother", None);
    let port = router();
    register(port, "main", &main, "adm-pmain", None);
    register(port, "backup", &backup, "adm-pbackup", None);
    register(port, "main", &main, "adm-pmain", Some("backup"));
    for t in ["t1", "t2", "t3"] {
        let (status, body) = call(port, "PUT", &format!("/_shard/tenants/{t}"), "", None);
        assert_eq!(status, 201, "{body}");
        assert!(body.contains("\"node\":\"main\""), "{body}");
    }
    let onto_backup = |tenant: &str| {
        let target = format!("/_shard/tenants/{tenant}/move");
        call(port, "POST", &target, r#"{"to":"backup"}"#, None)
    };
    let (status, body) = onto_backup("t1");
    assert_eq!(status, 409, "{body}");
    assert!(
        body.contains(
            "`backup` is a standby: its tenants follow another node's. It takes none until the \
             pair ends: taken out (DELETE /_shard/nodes/backup), the copies it holds deleted on \
             it (DELETE /_admin/tenants/<t>), recorded again"
        ),
        "{body}"
    );
    let (_, body) = call(port, "GET", "/_shard/tenants", "", None);
    assert!(!body.contains("\"node\":\"backup\""), "{body}");
    // A node that is nobody's standby takes a move as it always did.
    register(port, "other", &other, "adm-pother", None);
    let (status, body) = call(
        port,
        "POST",
        "/_shard/tenants/t1/move",
        r#"{"to":"other"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    // The way the refusal names. The one it named before, `main` recorded
    // again without its standby, left the pair as it was.
    register(port, "main", &main, "adm-pmain", None);
    let (status, body) = onto_backup("t2");
    assert_eq!(status, 409, "{body}");
    let (status, body) = call(port, "DELETE", "/_shard/nodes/backup", "", None);
    assert_eq!(status, 204, "{body}");
    let admin = Some("adm-pbackup");
    for t in ["t2", "t3"] {
        let target = format!("/_admin/tenants/{t}");
        let (status, body) = call(backup.port, "DELETE", &target, "", admin);
        assert_eq!(status, 204, "{body}");
    }
    register(port, "backup", &backup, "adm-pbackup", None);
    let (status, body) = onto_backup("t2");
    assert_eq!(status, 200, "{body}");
}

/// A delete that gives up with 409 leaves the tenant as it was: its
/// replicas go on being fed. It once closed the feed first and left it
/// closed, so the tenant took writes its standby was never sent.
#[test]
fn a_delete_that_gives_up_leaves_the_tenant_replicated() {
    let (n1, n2, port) = paired("keep");
    let held = n1.tenants.get("acme").unwrap();
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "", None);
    assert_eq!(status, 409, "{body}");
    drop(held);
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "kept"}"#).0,
        200
    );
    until(n2.port, "/t/acme/query", "get notes select title", "kept");
}

/// A replica's file on a node that follows nobody -- started without
/// --replica-of after a failover left the tenant unpromoted -- refuses
/// writes, and is promoted where it stands. Nothing on the running node
/// could make it take writes before.
#[test]
fn a_replica_file_on_a_node_following_nobody_is_promoted_where_it_stands() {
    let n = node_over("orphan", None, |dir| {
        let mut db = fennec_core::fs::open(dir.join("acme.fennec")).unwrap();
        db.execute(&fennec_ql::parse_one("create collection notes (title text)").unwrap())
            .unwrap();
        db.fork(7).unwrap();
        let lineage = db.history().lineage.clone();
        db.follow(lineage).unwrap();
        db.sync().unwrap();
    });
    let (status, body) = query(n.port, "/t/acme/query", r#"put notes {title: "no"}"#);
    assert_eq!(status, 403, "{body}");
    // A copy a failover may promote that nothing follows for: counted not
    // connected, and kept open, idle or not -- closed, the scrape counted
    // it no more while it followed nothing. Skipped for having no
    // follower, it was never counted.
    let disconnected = |n: &Node| {
        let (status, text) = call(n.port, "GET", "/_metrics", "", Some("adm-orphan"));
        assert_eq!(status, 200, "{text}");
        text.lines()
            .find_map(|l| l.strip_prefix("fennec_copies_disconnected "))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or_else(|| panic!("no fennec_copies_disconnected: {text}"))
    };
    assert_eq!(disconnected(&n), 1, "the orphan copy was not counted");
    assert_eq!(n.tenants.close_idle(Duration::ZERO), 0);
    assert!(is_open(&n, "acme"));
    assert_eq!(disconnected(&n), 1);
    let (status, body) = call(
        n.port,
        "POST",
        "/_admin/tenants/acme/promote",
        "",
        Some("adm-orphan"),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(disconnected(&n), 0, "a primary now");
    // With no follower, it knew nothing of a primary: not connected, never
    // heard from -- promoted where it stood.
    assert!(
        body.contains(r#""connected":false,"behind":0,"last_contact_ms":-1"#),
        "{body}"
    );
    let (status, body) = query(n.port, "/t/acme/query", r#"put notes {title: "yes"}"#);
    assert_eq!(status, 200, "{body}");
    let (status, body) = call(
        n.port,
        "POST",
        "/_admin/tenants/acme/promote",
        "",
        Some("adm-orphan"),
    );
    assert_eq!(status, 409, "{body}");
    // A primary closes as any idle tenant does.
    assert_eq!(n.tenants.close_idle(Duration::ZERO), 1);
}

// ---------------------------------------------------------- replicas of their own
//
// With `--replicas`, a tenant on a node in no pair follows on another node,
// the one holding the fewest: a node's tenants are replicated across the
// others, and a failover spreads them there rather than onto an idle standby.

/// A router that gives each tenant a replica of its own (`--replicas`).
fn replicating_router() -> u16 {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(10),
        replicas: true,
        ..Config::default()
    };
    let router = Router::new(Directory::in_memory(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    port
}

/// Three nodes in no pair, `n1` to `n3`, behind a replicating router.
fn three(tag: &str) -> ([Node; 3], u16) {
    let nodes = [1, 2, 3].map(|i| node(&format!("{tag}{i}"), None));
    let port = replicating_router();
    for (i, nd) in nodes.iter().enumerate() {
        register(
            port,
            &format!("n{}", i + 1),
            nd,
            &format!("adm-{tag}{}", i + 1),
            None,
        );
    }
    (nodes, port)
}

fn by_name<'a>(nodes: &'a [Node; 3], name: &str) -> &'a Node {
    &nodes[name[1..].parse::<usize>().unwrap() - 1]
}

/// Where the directory keeps `tenant`: its node, and its replica's.
fn placed(port: u16, tenant: &str) -> (String, Option<String>) {
    let (_, list) = call(port, "GET", "/_shard/tenants", "", None);
    let entry = list
        .split("},{")
        .find(|e| e.contains(&format!("\"name\":\"{tenant}\"")))
        .unwrap_or_else(|| panic!("no {tenant} in {list}"));
    let value = |key: &str| {
        let rest = entry.split(&format!("\"{key}\":\"")).nth(1)?;
        Some(rest.split('"').next()?.to_string())
    };
    (value("node").unwrap(), value("replica"))
}

fn create(port: u16, tenant: &str, on: &str) -> String {
    let (status, body) = call(
        port,
        "PUT",
        &format!("/_shard/tenants/{tenant}"),
        &format!(r#"{{"node":"{on}"}}"#),
        None,
    );
    assert_eq!(status, 201, "{body}");
    let path = format!("/t/{tenant}/query");
    assert_eq!(
        query(port, &path, "create collection notes (title text)").0,
        200
    );
    assert_eq!(query(port, &path, r#"put notes {title: "one"}"#).0, 200);
    body
}

#[test]
fn every_tenant_follows_on_another_node_and_a_failover_spreads_a_nodes_tenants() {
    let (nodes, port) = three("sp");
    let all = ["t1", "t2", "t3", "t4", "t5", "t6"];
    for (t, n) in all.iter().zip(["n1", "n1", "n2", "n2", "n3", "n3"]) {
        create(port, t, n);
    }
    // Two replicas a node, none on its tenant's own, each holding the row.
    let mut held = [0; 3];
    let mut replica_of = std::collections::HashMap::new();
    for t in all {
        let (node, replica) = placed(port, t);
        let replica = replica.unwrap_or_else(|| panic!("{t} has no replica"));
        assert_ne!(node, replica, "{t}");
        held[replica[1..].parse::<usize>().unwrap() - 1] += 1;
        until(
            by_name(&nodes, &replica).port,
            &format!("/t/{t}/query"),
            "get notes select title",
            "one",
        );
        replica_of.insert(t, replica);
    }
    assert_eq!(held, [2, 2, 2]);
    assert_ne!(
        replica_of["t1"], replica_of["t2"],
        "n1's tenants follow on one node"
    );

    // n1 is lost: each of its tenants goes to the node holding its replica.
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    for t in ["t1", "t2"] {
        let to = &replica_of[t];
        assert!(
            body.contains(&format!(r#"{{"tenant":"{t}","to":"{to}"}}"#)),
            "{body}"
        );
        assert_eq!(placed(port, t), (to.clone(), None));
        let path = format!("/t/{t}/query");
        let (status, body) = query(port, &path, r#"put notes {title: "after"}"#);
        assert_eq!(status, 200, "{body}");
        let (_, body) = query(port, &path, "get notes count");
        assert!(body.contains('2'), "{body}");
    }
    // The tenants whose replicas n1 held have none now.
    for t in ["t3", "t4", "t5", "t6"] {
        let lost = replica_of[t] == "n1";
        assert_eq!(body.contains(&format!("\"{t}\"")), lost, "{t}: {body}");
        assert_eq!(placed(port, t).1.is_none(), lost, "{t}");
    }

    // A repair gives each a replica again, on the node holding a copy
    // first: n1's old primaries follow the nodes that took them over.
    let (status, body) = call(port, "POST", "/_shard/replicas", "", None);
    assert_eq!(status, 200, "{body}");
    for t in all {
        assert!(placed(port, t).1.is_some(), "{t}: {body}");
    }
    assert_eq!(placed(port, "t1").1.as_deref(), Some("n1"));
    let (status, body) = query(port, "/t/t1/query", r#"put notes {title: "back"}"#);
    assert_eq!(status, 200, "{body}");
    until(
        nodes[0].port,
        "/t/t1/query",
        "get notes select title",
        "back",
    );
}

#[test]
fn a_moved_tenants_replica_follows_it_and_one_on_its_target_goes_elsewhere() {
    let (nodes, port) = three("mv");
    let body = create(port, "acme", "n1");
    assert!(body.contains(r#""replica_on":"n2""#), "{body}");
    until(
        nodes[1].port,
        "/t/acme/query",
        "get notes select title",
        "one",
    );

    // To a third node: the replica on n2 goes on, following it there.
    let (status, body) = call(
        port,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"n3"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""replica_on":"n2""#), "{body}");
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "two"}"#).0,
        200
    );
    until(
        nodes[1].port,
        "/t/acme/query",
        "get notes select title",
        "two",
    );

    // Onto the node holding its replica: that copy goes, and another is
    // placed on the node holding the fewest.
    let (status, body) = call(
        port,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"n2"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""replica_on":"n1""#), "{body}");
    assert_eq!(placed(port, "acme"), ("n2".into(), Some("n1".into())));
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "three"}"#).0,
        200
    );
    until(
        nodes[0].port,
        "/t/acme/query",
        "get notes select title",
        "three",
    );
    assert!(!nodes[2].tenants.names().contains(&"acme".to_string()));
}

#[test]
fn a_tenant_deleted_goes_from_its_replicas_node_too() {
    let (nodes, port) = three("dl");
    create(port, "acme", "n1");
    assert!(nodes[1].tenants.names().contains(&"acme".to_string()));
    assert_eq!(
        call(port, "DELETE", "/_shard/tenants/acme", "", None).0,
        204
    );
    for nd in &nodes {
        assert!(!nd.tenants.names().contains(&"acme".to_string()));
    }
    assert!(!nodes[1].dir.join("acme.follows").exists());
}

/// A tenant following a node of its own does so again once its node starts
/// over: which node, the file beside its own says.
#[test]
fn a_replica_follows_its_own_primary_again_after_its_node_starts_over() {
    let (nodes, port) = three("rs");
    create(port, "acme", "n1");
    until(
        nodes[1].port,
        "/t/acme/query",
        "get notes select title",
        "one",
    );
    let copy = node_over("rs2b", None, |dir| {
        for f in ["acme.fennec", "acme.follows"] {
            std::fs::copy(nodes[1].dir.join(f), dir.join(f)).unwrap();
        }
    });
    assert!(copy.tenants.resume_following().is_empty());
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "two"}"#).0,
        200
    );
    until(copy.port, "/t/acme/query", "get notes select title", "two");
    let (status, body) = query(copy.port, "/t/acme/query", r#"put notes {title: "no"}"#);
    assert_eq!(status, 403, "{body}");
}

/// A tenant's quota is the router's to keep: set as the tenant is created,
/// it reaches its node and its replica's node; a move takes it to the
/// target before the directory points there, and a failover finds it on
/// the replica it promotes. Held to it everywhere it goes: the row past it
/// is refused through the router, 507 and the quota named.
#[test]
fn a_quota_goes_with_its_tenant_through_a_move_and_a_failover() {
    let (nodes, port) = three("qt");
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/acme",
        r#"{"node":"n1","schema":"create collection notes (title text)","quota":{"rows":3}}"#,
        None,
    );
    assert_eq!(status, 201, "{body}");
    let (_, replica) = placed(port, "acme");
    let replica = replica.expect("a replica of its own");
    for nd in [&nodes[0], by_name(&nodes, &replica)] {
        assert!(nd.dir.join("acme.quota").exists(), "{}", nd.addr);
    }
    let put = |title: &str| {
        query(
            port,
            "/t/acme/query",
            &format!("put notes {{title: \"{title}\"}}"),
        )
    };
    for t in ["a", "b", "c"] {
        assert_eq!(put(t).0, 200);
    }
    let (status, body) = put("d");
    assert_eq!(status, 507, "{body}");
    assert!(body.contains(r#""quota":"rows""#), "{body}");

    // Moved: held to it on the target from its first write there.
    let to = ["n2", "n3"].into_iter().find(|n| *n != replica).unwrap();
    let (status, body) = call(
        port,
        "POST",
        "/_shard/tenants/acme/move",
        &format!(r#"{{"to":"{to}"}}"#),
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(by_name(&nodes, to).dir.join("acme.quota").exists());
    assert!(
        !nodes[0].dir.join("acme.quota").exists(),
        "gone with the source copy"
    );
    assert_eq!(put("d").0, 507);

    // Raised through the router: the node takes it at once, and its
    // replica is sent it too.
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/acme/quota",
        r#"{"rows":4}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""set":{"rows":4}"#), "{body}");
    assert_eq!(put("d").0, 200);
    assert_eq!(put("e").0, 507);
    let (_, replica) = placed(port, "acme");
    let replica = replica.expect("a replica after the move");
    until(
        by_name(&nodes, &replica).port,
        "/t/acme/query",
        "get notes count",
        "4",
    );
    let kept = std::fs::read_to_string(by_name(&nodes, &replica).dir.join("acme.quota")).unwrap();
    assert_eq!(kept, r#"{"rows":4}"#);

    // Its node lost: promoted on its replica, and held to its quota there.
    let (status, body) = call(
        port,
        "POST",
        &format!("/_shard/nodes/{to}/failover"),
        "",
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").0, replica);
    assert_eq!(put("e").0, 507);
    assert_eq!(
        query(port, "/t/acme/query", "del notes where title = \"a\"").0,
        200
    );
    assert_eq!(put("e").0, 200);
    let (status, body) = call(port, "GET", "/_shard/tenants/acme/quota", "", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""usage":{"bytes":"#), "{body}");
    assert!(body.contains(r#""rows":4"#), "{body}");
    // The list of tenants carries it for the studio.
    let (_, list) = call(port, "GET", "/_shard/tenants?bytes&quota", "", None);
    assert!(
        list.contains(r#""rows":4,"streams":0,"write_bytes":0"#),
        "{list}"
    );
    assert!(list.contains(r#""usage":{"bytes":"#), "{list}");
}

/// A pair's standby is sent the quota of each tenant it follows, and the
/// failover onto it keeps the tenant held to it.
#[test]
fn a_standby_is_sent_its_tenants_quota_and_holds_it_after_a_failover() {
    let (n1, n2, port) = paired("qs");
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/acme/quota",
        r#"{"rows":2}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(n2.dir.join("acme.quota").exists());
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "two"}"#).0,
        200
    );
    assert_eq!(
        query(port, "/t/acme/query", r#"put notes {title: "three"}"#).0,
        507
    );
    until(n2.port, "/t/acme/query", "get notes select title", "two");
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    assert_eq!(status, 200, "{body}");
    let (status, body) = query(port, "/t/acme/query", r#"put notes {title: "three"}"#);
    assert_eq!(status, 507, "{body}");
    assert!(body.contains(r#""quota":"rows""#), "{body}");
    // A quota that does not read is refused before anything is recorded.
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/acme/quota",
        r#"{"rowz":2}"#,
        None,
    );
    assert_eq!(status, 400, "{body}");
    let (status, _) = call(
        port,
        "PUT",
        "/_shard/tenants/nobody/quota",
        r#"{"rows":2}"#,
        None,
    );
    assert_eq!(status, 404);
    drop(n1);
}

/// What a [`Gate`] holds, how it lets it go, and what its node answered.
#[derive(Default)]
struct Gated {
    /// The start of the request line of the next request to hold.
    hold: Option<String>,
    /// Whether that request came, and is held.
    arrived: bool,
    /// How the held request goes on once let go: relayed to the node
    /// (`None` inside), or answered with these bytes in its place.
    let_go: Option<Option<String>>,
    /// The request line of each request the node answered, with the
    /// status it answered, in the order it answered them.
    answered: Vec<String>,
}

/// An address standing in for a node's: each request the router sends it
/// goes on to the node, one connection for each of the router's, but the
/// one [`Gate::hold`] names, held on its way until the test lets it go --
/// what the router has out to a node as something else happens.
struct Gate {
    addr: String,
    state: Arc<(Mutex<Gated>, Condvar)>,
}

impl Gate {
    fn new(node: &str) -> Gate {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let state = Arc::new((Mutex::new(Gated::default()), Condvar::new()));
        let (node, shared) = (node.to_string(), Arc::clone(&state));
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(conn) = conn else { return };
                let (node, shared) = (node.clone(), Arc::clone(&shared));
                std::thread::spawn(move || Gate::relay(conn, &node, &shared));
            }
        });
        Gate { addr, state }
    }

    fn relay(mut client: TcpStream, node: &str, state: &(Mutex<Gated>, Condvar)) {
        let Ok(mut to) = TcpStream::connect(node) else {
            return;
        };
        let (lock, wake) = state;
        while let Some((head, request)) = message(&mut client) {
            let line = head.lines().next().unwrap_or("").to_string();
            let instead = {
                let mut g = lock.lock().unwrap();
                if g.hold.as_deref().is_some_and(|h| line.starts_with(h)) {
                    g.hold = None;
                    g.arrived = true;
                    wake.notify_all();
                    loop {
                        if let Some(how) = g.let_go.take() {
                            break how;
                        }
                        g = wake.wait(g).unwrap();
                    }
                } else {
                    None
                }
            };
            let answer = match instead {
                Some(answer) => answer.into_bytes(),
                None => {
                    if to.write_all(&request).is_err() {
                        return;
                    }
                    let Some((head, answer)) = message(&mut to) else {
                        return;
                    };
                    let status = head.get(9..12).unwrap_or("").to_string();
                    lock.lock()
                        .unwrap()
                        .answered
                        .push(format!("{line} {status}"));
                    wake.notify_all();
                    answer
                }
            };
            if client.write_all(&answer).is_err() {
                return;
            }
        }
    }

    /// Holds the next request whose line starts with `line`.
    fn hold(&self, line: &str) {
        let mut g = self.state.0.lock().unwrap();
        g.hold = Some(line.into());
        (g.arrived, g.let_go) = (false, None);
    }

    /// Waits for the request [`Gate::hold`] named to come.
    fn arrived(&self) {
        let (lock, wake) = &*self.state;
        let g = lock.lock().unwrap();
        let (g, _) = wake
            .wait_timeout_while(g, Duration::from_secs(20), |g| !g.arrived)
            .unwrap();
        assert!(g.arrived, "the held request never came");
    }

    /// Lets the held request go on to the node, or answers it with
    /// `answer` in the node's place.
    fn let_go(&self, answer: Option<&str>) {
        let (lock, wake) = &*self.state;
        lock.lock().unwrap().let_go = Some(answer.map(str::to_string));
        wake.notify_all();
    }

    fn answered(&self) -> Vec<String> {
        self.state.0.lock().unwrap().answered.clone()
    }

    /// How many requests whose line starts with `line` the node answered.
    fn count(&self, line: &str) -> usize {
        self.answered()
            .iter()
            .filter(|l| l.starts_with(line))
            .count()
    }

    /// Waits for the node to have answered `n` requests whose line starts
    /// with `line`.
    fn awaits(&self, line: &str, n: usize) {
        let (lock, wake) = &*self.state;
        let had = |g: &Gated| g.answered.iter().filter(|l| l.starts_with(line)).count();
        let g = lock.lock().unwrap();
        let (g, _) = wake
            .wait_timeout_while(g, Duration::from_secs(20), |g| had(g) < n)
            .unwrap();
        assert_eq!(had(&g), n, "{:?}", g.answered);
    }
}

/// One HTTP message read off `from`: its head, and all its bytes, the body
/// by its length. `None` at the stream's end.
fn message(from: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let (mut bytes, mut byte) = (Vec::new(), [0u8; 1]);
    while !bytes.ends_with(b"\r\n\r\n") {
        match from.read(&mut byte) {
            Ok(1) => bytes.push(byte[0]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&bytes).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    let at = bytes.len();
    bytes.resize(at + length, 0);
    from.read_exact(&mut bytes[at..]).ok()?;
    Some((head, bytes))
}

/// `n1`, `n2` its standby reached through a [`Gate`], and a router: `tags`
/// names the nodes' directories, `tenants` are placed on `n1`, each with a
/// row its copy on `n2` holds.
fn paired_gated(tags: [&str; 2], tenants: &[&str]) -> (Node, Node, Gate, u16) {
    let n1 = node(tags[0], None);
    let n2 = node(tags[1], Some(&n1.addr));
    let gate = Gate::new(&n2.addr);
    let port = router();
    record(port, "n1", &n1.addr, &format!("adm-{}", tags[0]), None);
    record(port, "n2", &gate.addr, &format!("adm-{}", tags[1]), None);
    record(
        port,
        "n1",
        &n1.addr,
        &format!("adm-{}", tags[0]),
        Some("n2"),
    );
    for t in tenants {
        let target = format!("/_shard/tenants/{t}");
        let (status, body) = call(port, "PUT", &target, r#"{"node":"n1"}"#, None);
        assert_eq!(status, 201, "{body}");
        let path = format!("/t/{t}/query");
        assert_eq!(
            query(port, &path, "create collection notes (title text)").0,
            200
        );
        assert_eq!(query(port, &path, r#"put notes {title: "one"}"#).0, 200);
        until(n2.port, &path, "get notes select title", "one");
    }
    (n1, n2, gate, port)
}

/// A pair recorded again -- a token changed, a node added again -- sends
/// the standby a follow of each tenant on the node, and a failover of the
/// node beside it promotes the same copies: a follow landing after the
/// promotion has the promoted copy follow its old primary again, and the
/// tenant, placed there, refuses every write (403) until an operator
/// promotes it by hand. Forced in that order -- `acme`'s follow held on its
/// way to the standby, the failover run, then the follow let go -- it did.
/// Each follow goes under its tenant's claim, as the failover's promotion
/// does, so the two come one after the other: the failover leaves `acme`,
/// held, to its next try (a lease's goes back to it once it is let go), and
/// `beta`, which it moved meanwhile, is no tenant of `n1`'s to follow when
/// the loop comes to it, the pair still recorded for `acme`.
#[test]
fn a_standbys_follow_never_lands_after_a_failovers_promotion() {
    let (n1, n2, gate, port) = paired_gated(["fo1", "fo2"], &["acme", "beta"]);
    gate.hold("POST /_admin/tenants/acme/follow ");
    let again = {
        let body = format!(
            r#"{{"addr":"{}","token":"adm-fo1","standby":"n2"}}"#,
            n1.addr
        );
        std::thread::spawn(move || call(port, "PUT", "/_shard/nodes/n1", &body, None))
    };
    gate.arrived();
    let (_, first) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    gate.let_go(None);
    let (status, recorded) = again.join().unwrap();
    assert_eq!(status, 201, "{recorded}");
    // Whatever follows `n1` has heard from it before the next failover
    // judges it: a copy told to follow, promoted before it heard, is
    // refused (409).
    assert_eq!(
        query(n1.port, "/t/acme/query", r#"put notes {title: "between"}"#).0,
        200
    );
    until(
        n2.port,
        "/t/acme/query",
        "get notes select title",
        "between",
    );
    let (_, second) = call(port, "POST", "/_shard/nodes/n1/failover", "", None);
    let said = format!("failover {first}; the pair recorded {recorded}; failover {second}");
    let answered = gate.answered();
    for t in ["acme", "beta"] {
        let path = format!("/t/{t}/query");
        let (status, body) = query(port, &path, r#"put notes {title: "after"}"#);
        assert_eq!(status, 200, "{t}: {body}; {said}; n2 answered {answered:?}");
        let (status, body) = query(n2.port, &path, r#"put notes {title: "on n2"}"#);
        assert_eq!(status, 200, "{t}: {body}; {said}");
        let promoted = answered
            .iter()
            .rposition(|l| l.starts_with(&format!("POST /_admin/tenants/{t}/promote ")))
            .unwrap_or_else(|| panic!("{t} was never promoted on n2: {answered:?}"));
        let follow = format!("POST /_admin/tenants/{t}/follow ");
        let late = answered[promoted..]
            .iter()
            .filter(|l| l.starts_with(&follow))
            .count();
        assert_eq!(late, 0, "{t}: {answered:?}; {said}");
    }
    assert_eq!(
        gate.count("POST /_admin/tenants/acme/promote "),
        1,
        "{said}"
    );
    assert_eq!(
        gate.count("POST /_admin/tenants/beta/promote "),
        1,
        "{said}"
    );
    assert!(recorded.contains(r#""unreplicated":[]"#), "{said}");
}

/// A tenant another operation holds as its pair is recorded -- here a
/// failover, its promotion on its way to the standby -- is sent no follow
/// and named unreplicated, and is followed once that operation lets it go,
/// the tenant still the node's (the promotion refused, as a copy not of the
/// tenant's lineage is, 409), with no pair recorded again: left to one, a
/// tenant a quota set held stayed a primary's file no failover could
/// promote, which the router counted as the standby's copy.
#[test]
fn a_tenant_held_as_its_pair_is_recorded_is_followed_once_let_go() {
    let (n1, _n2, gate, port) = paired_gated(["fh1", "fh2"], &["acme"]);
    let follow = "POST /_admin/tenants/acme/follow ";
    let followed = gate.count(follow);
    gate.hold("POST /_admin/tenants/acme/promote ");
    let failover =
        std::thread::spawn(move || call(port, "POST", "/_shard/nodes/n1/failover", "", None));
    gate.arrived();
    let body = record(port, "n1", &n1.addr, "adm-fh1", Some("n2"));
    assert!(body.contains(r#""unreplicated":["acme"]"#), "{body}");
    assert_eq!(gate.count(follow), followed, "{:?}", gate.answered());
    let refused = r#"{"error":"tenant `acme` is not the tenant its primary has"}"#;
    gate.let_go(Some(&format!(
        "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{refused}",
        refused.len()
    )));
    let (status, body) = failover.join().unwrap();
    assert_eq!(status, 502, "{body}");
    assert!(body.contains(r#""promoted":[]"#), "{body}");
    gate.awaits(follow, followed + 1);
}

/// A follow the standby does not answer within the router's
/// `upstream_timeout` is named unreplicated, the claim let go, and may
/// still land after the router answered: the order a claim gives holds
/// only for a follow answered in time. A failover promoting the copy in
/// between has the follow land after the promotion -- forced so in #942's
/// review, the tenant's writes then answered 403 -- which only the node
/// can refuse, by a follow older than its promotion.
#[test]
fn a_follow_not_answered_in_time_is_named_unreplicated_and_may_land_later() {
    let (n1, _n2, gate, port) = paired_gated(["ft1", "ft2"], &["acme"]);
    let follow = "POST /_admin/tenants/acme/follow ";
    let followed = gate.count(follow);
    gate.hold(follow);
    let again = {
        let body = format!(
            r#"{{"addr":"{}","token":"adm-ft1","standby":"n2"}}"#,
            n1.addr
        );
        std::thread::spawn(move || call(port, "PUT", "/_shard/nodes/n1", &body, None))
    };
    gate.arrived();
    let (status, body) = again.join().unwrap();
    assert_eq!(status, 201, "{body}");
    assert!(body.contains(r#""unreplicated":["acme"]"#), "{body}");
    assert_eq!(gate.count(follow), followed, "{:?}", gate.answered());
    gate.let_go(None);
    gate.awaits(follow, followed + 1);
}
