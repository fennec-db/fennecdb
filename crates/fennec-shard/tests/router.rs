//! The router end to end: two in-process `--dir` nodes and a router in
//! front of them, driven over raw TCP.

use fennec_core::prelude::{
    Database, Document, Error, Hook, Plugin, Registry, Result, Schema, Value, WriteOp,
};
use fennec_http::tenants::Tenants;
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, RwLock};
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

/// A node taking `access`'s JSON Web Tokens beside its data token `data`,
/// answering browsers from `cors`.
fn node_cors(
    tag: &str,
    access: Option<Arc<fennec_http::access::Access>>,
    cors: Option<&str>,
) -> Node {
    node_with(tag, access, cors, Duration::from_millis(80), None)
}

/// A node writing a silent stream's keep-alive line `keepalive` apart, its
/// tenants each held to `quota` where one is given.
fn node_with(
    tag: &str,
    access: Option<Arc<fennec_http::access::Access>>,
    cors: Option<&str>,
    keepalive: Duration,
    quota: Option<fennec_http::quota::Quota>,
) -> Node {
    // The wait after a refusal is the process's, counted by address and
    // doubled to 5 s: every test here asks from 127.0.0.1, so the refusals
    // of the tests running at once held one's 401 past its read timeout.
    // tests/audit.rs and fennec-shard's tests/refusals.rs hold the wait.
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-shard-{tag}-{}-{:?}",
        std::process::id(),
        Instant::now()
    ));
    let mut tenants = Tenants::new(&dir).unwrap();
    if let Some(q) = quota {
        tenants = tenants.with_quota(q);
    }
    let tenants = Arc::new(tenants);
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        stream_keepalive: keepalive,
        token: access.is_some().then(|| "data".to_string()),
        access,
        cors: cors.map(String::from),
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

struct Cluster {
    port: u16,
    nodes: Vec<Node>,
    /// The router's directory's database, for a test to make its writes fail.
    directory: Arc<RwLock<Database>>,
}

/// A router with `n` nodes registered as `n1`, `n2`, ...
fn cluster(tag: &str, n: usize, token: Option<&str>) -> Cluster {
    cluster_with(tag, n, token, None)
}

fn cluster_with(
    tag: &str,
    n: usize,
    token: Option<&str>,
    access: Option<Arc<fennec_http::access::Access>>,
) -> Cluster {
    cluster_cors(tag, n, token, access, None)
}

fn cluster_cors(
    tag: &str,
    n: usize,
    token: Option<&str>,
    access: Option<Arc<fennec_http::access::Access>>,
    cors: Option<&str>,
) -> Cluster {
    cluster_timed(tag, n, token, access, cors, Duration::from_secs(5))
}

fn cluster_timed(
    tag: &str,
    n: usize,
    token: Option<&str>,
    access: Option<Arc<fennec_http::access::Access>>,
    cors: Option<&str>,
    upstream_timeout: Duration,
) -> Cluster {
    let nodes: Vec<Node> = (1..=n)
        .map(|i| node_cors(&format!("{tag}{i}"), access.clone(), cors))
        .collect();
    route(tag, nodes, token, upstream_timeout)
}

/// A router in front of `nodes`, registered as `n1`, `n2`, ... each by
/// its admin token `adm-<tag><i>`.
fn route(tag: &str, nodes: Vec<Node>, token: Option<&str>, upstream_timeout: Duration) -> Cluster {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: token.map(String::from),
        upstream_timeout,
        ..Config::default()
    };
    let dir = Directory::in_memory();
    let directory = Arc::clone(dir.db());
    let router = Router::new(dir, cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    let c = Cluster {
        port,
        nodes,
        directory,
    };
    for (i, nd) in c.nodes.iter().enumerate() {
        let body = format!(r#"{{"addr":"{}","token":"adm-{tag}{}"}}"#, nd.addr, i + 1);
        let r = c.call("PUT", &format!("/_shard/nodes/n{}", i + 1), &body, token);
        assert_eq!(r.0, 201, "{}", r.1);
    }
    c
}

impl Cluster {
    fn call(&self, method: &str, target: &str, body: &str, auth: Option<&str>) -> (u16, String) {
        call(self.port, method, target, body, auth)
    }

    fn create(&self, tenant: &str, node: Option<&str>) -> String {
        let body = node
            .map(|n| format!(r#"{{"node":"{n}"}}"#))
            .unwrap_or_default();
        let r = self.call("PUT", &format!("/_shard/tenants/{tenant}"), &body, None);
        assert_eq!(r.0, 201, "{}", r.1);
        r.1
    }

    fn query(&self, tenant: &str, q: &str) -> (u16, String) {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, q);
        body.push('}');
        self.call("POST", &format!("/t/{tenant}/query"), &body, None)
    }

    /// `method target` with `sent` is refused, 400, in the words `why`.
    fn refuses(&self, method: &str, target: &str, sent: &str, why: &str) {
        let r = self.call(method, target, sent, None);
        let mut said = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut said, why);
        said.push('}');
        assert_eq!((r.0, body(&r)), (400, &*said), "{method} {target} {sent}");
    }
}

fn call(port: u16, method: &str, target: &str, body: &str, auth: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(t) = auth {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, format!("{head}\r\n\r\n{body}"))
}

fn body(r: &(u16, String)) -> &str {
    r.1.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")
}

/// An open subscription through the router.
struct Stream {
    sock: TcpStream,
    buf: String,
}

impl Stream {
    fn open(port: u16, target: &str) -> Stream {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        sock.write_all(format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .unwrap();
        Stream {
            sock,
            buf: String::new(),
        }
    }

    /// Reads until `needle` shows up; the text up to and including it.
    fn until(&mut self, needle: &str, budget: Duration) -> Option<String> {
        let deadline = Instant::now() + budget;
        loop {
            if let Some(i) = self.buf.find(needle) {
                let end = i + needle.len();
                let out = self.buf[..end].to_string();
                self.buf = self.buf[end..].to_string();
                return Some(out);
            }
            if Instant::now() > deadline {
                return None;
            }
            let mut chunk = [0u8; 4096];
            match self.sock.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => self.buf.push_str(&String::from_utf8_lossy(&chunk[..n])),
                Err(_) => continue,
            }
        }
    }
}

#[test]
fn a_tenant_is_placed_created_and_served_through_the_router() {
    let c = cluster("serve", 2, None);
    c.create("acme", Some("n2"));
    assert_eq!(c.nodes[1].tenants.names(), ["acme"]);
    assert!(c.nodes[0].tenants.names().is_empty());

    assert_eq!(
        c.query("acme", "create collection notes (title text)").0,
        200
    );
    let r = c.call("POST", "/t/acme/notes", r#"{"title":"hello"}"#, None);
    assert_eq!(r.0, 201, "{}", r.1);
    let r = c.call("GET", "/t/acme/notes?select=title", "", None);
    assert_eq!(body(&r), r#"[{"title":"hello"}]"#);

    let r = c.call("GET", "/_shard/tenants", "", None);
    assert_eq!(
        body(&r),
        r#"[{"name":"acme","node":"n2","state":"active"}]"#
    );
    // The node tokens never leave the router.
    let r = c.call("GET", "/_shard/nodes", "", None);
    assert!(!r.1.contains("adm-"), "{}", r.1);
}

#[test]
fn placement_picks_the_node_with_the_least_on_disk() {
    let c = cluster("place", 2, None);
    c.create("big", Some("n1"));
    c.query("big", "create collection notes (title text)");
    for i in 0..50 {
        c.call(
            "POST",
            "/t/big/notes",
            &format!(r#"{{"title":"{i}"}}"#),
            None,
        );
    }
    // The node's writes are buffered until its syncer runs; this is what it
    // would have done by now.
    c.nodes[0].tenants.sync_dirty();
    let placed = c.create("small", None);
    assert!(placed.contains(r#""node":"n2""#), "{placed}");
}

#[test]
fn the_tenants_are_listed_with_their_bytes_on_disk() {
    let c = cluster("sizes", 2, None);
    c.create("acme", Some("n1"));
    c.create("globex", Some("n2"));
    c.query("acme", "create collection notes (title text)");
    c.call("POST", "/t/acme/notes", r#"{"title":"hello"}"#, None);
    c.nodes[0].tenants.sync_dirty();
    let r = c.call("GET", "/_shard/tenants?bytes", "", None);
    assert_eq!(r.0, 200, "{}", r.1);
    // Each tenant's file on its node, as the node measures it: the studio's
    // list of tenants shows these.
    let on = |i: usize, t: &str| c.nodes[i].tenants.disk(t);
    assert!(on(0, "acme") > 0);
    assert_eq!(
        body(&r),
        format!(
            r#"[{{"name":"acme","node":"n1","state":"active","bytes":{}}},{{"name":"globex","node":"n2","state":"active","bytes":{}}}]"#,
            on(0, "acme"),
            on(1, "globex")
        )
    );
    // Without `?bytes` no node is asked.
    let r = c.call("GET", "/_shard/tenants", "", None);
    assert!(!r.1.contains("bytes"), "{}", r.1);
}

#[test]
fn a_client_connection_is_kept_alive_across_forwarded_requests() {
    let c = cluster("alive", 1, None);
    c.create("acme", None);
    c.query("acme", "create collection notes (title text)");

    let mut s = TcpStream::connect(("127.0.0.1", c.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let one = "GET /t/acme/notes HTTP/1.1\r\nHost: localhost\r\n\r\n";
    s.write_all(one.as_bytes()).unwrap();
    s.write_all(one.as_bytes()).unwrap();
    let mut seen = String::new();
    let mut chunk = [0u8; 4096];
    while seen.matches("HTTP/1.1 200").count() < 2 {
        let n = s.read(&mut chunk).unwrap();
        assert!(n > 0, "closed after: {seen}");
        seen.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
    assert!(seen.contains("Connection: keep-alive"));
}

#[test]
fn a_head_answer_keeps_the_length_it_leaves_out() {
    let c = cluster("head", 1, None);
    c.create("acme", None);
    c.query("acme", "create collection notes (title text)");
    c.call("POST", "/t/acme/notes", r#"{"title":"hello"}"#, None);
    let get = c.call("GET", "/t/acme/notes", "", None);
    let head = c.call("HEAD", "/t/acme/notes", "", None);
    assert_eq!(head.0, 200);
    assert_eq!(body(&head), "");
    let length = format!("Content-Length: {}", body(&get).len());
    assert!(head.1.contains(&length), "{}", head.1);
}

#[test]
fn a_subscription_streams_through_the_router() {
    let c = cluster("sse", 1, None);
    c.create("acme", None);
    c.query("acme", "create collection notes (title text)");

    let mut s = Stream::open(c.port, "/t/acme/notes/changes");
    let seed = s
        .until("event: seed", Duration::from_secs(3))
        .expect("seed");
    assert!(seed.contains("text/event-stream"), "{seed}");

    c.call("POST", "/t/acme/notes", r#"{"title":"live"}"#, None);
    let change = s.until("\"live\"", Duration::from_secs(3));
    assert!(change.is_some(), "the change did not arrive: {}", s.buf);
}

/// A stream its client closes through the router gives its tenant's
/// place in its quota of streams back as it closes: the router, watching
/// its client as it waits on the node, lets the node's connection go,
/// and the node, watching its own, lets the stream go. Relayed with no
/// watch, the router found its client gone at the node's next keep-alive
/// line and the node at its own after that: 61 s at 20 s apart
/// (examples/collab, gap 21). Keep-alive lines ten minutes apart here, so
/// nothing is written; held to the event, the next stream admitted,
/// within a bound far below them, tried every 10 ms.
#[test]
fn a_stream_closed_through_the_router_gives_its_quota_place_back_as_it_closes() {
    use fennec_http::quota::{Kind, Quota};
    let quota = Quota::default().with(Kind::Streams, 1);
    let node = node_with("closed1", None, None, Duration::from_secs(600), Some(quota));
    let c = route("closed", vec![node], None, Duration::from_secs(5));
    c.create("acme", None);
    c.query("acme", "create collection notes (title text)");
    // The stream with its seed read, or the head it was answered.
    let open = || {
        let mut s = Stream::open(c.port, "/t/acme/notes/changes");
        let head = s.until("\r\n\r\n", Duration::from_secs(10));
        let head = head.unwrap_or_else(|| s.buf.clone());
        if !head.starts_with("HTTP/1.1 200") {
            return Err(head);
        }
        s.until("event: seed", Duration::from_secs(10))
            .expect("the seed");
        Ok(s)
    };
    let held = open().unwrap();
    let Err(refused) = open() else {
        panic!("a second stream past the quota was admitted");
    };
    assert!(refused.starts_with("HTTP/1.1 429"), "{refused}");
    let bound = Duration::from_secs(10);
    let next = |since: Instant| loop {
        match open() {
            Ok(s) => break s,
            Err(refused) => {
                assert!(refused.starts_with("HTTP/1.1 429"), "{refused}");
                assert!(
                    since.elapsed() < bound,
                    "a stream ended {bound:?} ago still holds its place"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    let closed = Instant::now();
    drop(held);
    let mut back = next(closed);
    eprintln!(
        "given back and taken again {:?} after the close",
        closed.elapsed()
    );
    // A client that sends bytes on its stream is there, and a node leaves
    // its stream be; the router ends it all the same, the node's
    // connection cut, to be opened again (an SSE client sends none), and
    // its place is given back as at a close.
    back.sock.write_all(b"\r\n").unwrap();
    let sent = Instant::now();
    let again = next(sent);
    drop((back, again));
}

#[test]
fn a_move_copies_the_tenant_flips_the_route_and_removes_the_source() {
    let c = cluster("move", 2, None);
    c.create("acme", Some("n1"));
    c.query(
        "acme",
        "create collection docs (title text, v vector<2> @hnsw(cosine))",
    );
    c.query(
        "acme",
        r#"put docs [{title: "x", v: [1, 0]}, {title: "y", v: [0, 1]}]"#,
    );
    let mut s = Stream::open(c.port, "/t/acme/docs/changes");
    s.until("event: seed", Duration::from_secs(3))
        .expect("seed");
    let seq = s.until(",", Duration::from_secs(3)).expect("seed data");
    let seq: u64 = seq
        .rsplit("\"seq\":")
        .next()
        .and_then(|v| v.trim_end_matches(',').parse().ok())
        .expect("seq in the seed");

    let r = c.call("POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#, None);
    assert_eq!(r.0, 200, "{}", r.1);
    assert!(r.1.contains(r#""source_removed":true"#), "{}", r.1);
    // Its two copies compared before the flip, and alike.
    assert!(r.1.contains(r#""compared":true"#), "{}", r.1);

    assert_eq!(c.nodes[1].tenants.names(), ["acme"]);
    assert!(c.nodes[0].tenants.names().is_empty());
    let r = c.call("GET", "/_shard/tenants", "", None);
    assert_eq!(
        body(&r),
        r#"[{"name":"acme","node":"n2","state":"active"}]"#
    );

    // The open stream ended on the source; a new one lands on the target.
    assert!(s.until("event: error", Duration::from_secs(3)).is_some());

    // A subscriber that had seen everything resumes on the target from its
    // cursor: the sequence travels in the image and the source was frozen,
    // so nothing happened in between -- no reseed.
    let mut resumed = Stream::open(c.port, &format!("/t/acme/docs/changes?since={seq}"));
    resumed
        .until("\r\n\r\n", Duration::from_secs(3))
        .expect("stream head");
    c.call("POST", "/t/acme/docs", r#"{"title":"streamed"}"#, None);
    let got = resumed
        .until("\"streamed\"", Duration::from_secs(3))
        .expect("the write after the move streamed");
    assert!(!got.contains("event: seed"), "{got}");
    let r = c.call(
        "POST",
        "/t/acme/docs/near",
        r#"{"vector":[0,1],"limit":1,"select":["title"]}"#,
        None,
    );
    assert!(body(&r).contains("\"y\""), "{}", r.1);
    let r = c.call("POST", "/t/acme/docs", r#"{"title":"after"}"#, None);
    assert_eq!(r.0, 201, "{}", r.1);
    // Ids continue where the source left off: the counter moved with it.
    let r = c.call("GET", "/t/acme/docs?title=eq.after&select=id", "", None);
    assert_eq!(body(&r), r#"[{"id":4}]"#);
}

/// A file of the tenant on a move's target that this router did not note --
/// a move that died after the copy and before the flip leaves one, and so
/// does a router promoted behind its primary moving the tenant onto the
/// node the primary had moved it to, there live -- is no longer deleted
/// unjudged: the move is refused, the tenant stays on its source, and the
/// file is noted for an operator. Once it is gone, the move goes.
#[test]
fn a_move_keeps_a_file_it_did_not_leave_on_the_target() {
    let c = cluster("stale", 2, None);
    c.create("acme", Some("n1"));
    c.query("acme", "create collection notes (title text)");
    c.call("POST", "/t/acme/notes", r#"{"title":"real"}"#, None);
    c.nodes[1].tenants.create("acme").unwrap();

    let r = c.call("POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#, None);
    assert_eq!(r.0, 409, "{}", r.1);
    assert!(c.nodes[1].tenants.names().contains(&"acme".to_string()));
    let r = c.call("GET", "/t/acme/notes?select=title", "", None);
    assert_eq!(body(&r), r#"[{"title":"real"}]"#);
    let metrics = c.call("GET", "/_metrics", "", None);
    assert!(
        metrics.1.contains("fennec_router_files_left 1"),
        "{}",
        metrics.1
    );

    c.nodes[1].tenants.delete("acme").unwrap();
    let r = c.call("POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#, None);
    assert_eq!(r.0, 200, "{}", r.1);
    let r = c.call("GET", "/t/acme/notes?select=title", "", None);
    assert_eq!(body(&r), r#"[{"title":"real"}]"#);
}

/// A move whose target holds what a power cut left beside the tenant's
/// name -- its file gone there, a swap's image or what an open refuses
/// beside it -- leaves the tenant where its rows are, answered: the
/// target's install meets the half state as the tenant's open would. Two
/// images that read whole, or a part of one, refuse the install in the
/// open's words, which the move's failure carries, each side file byte for
/// byte, no file made; a whole image is the tenant there, the swap
/// finished, and the install's 409 is a file the router did not leave,
/// kept for an operator. Installed over by the name alone, the target's
/// next open of the tenant removed what its refusal had kept.
#[test]
fn a_move_meets_a_target_a_cut_left_half_swapped() {
    let c = cluster("halfmove", 2, None);
    c.create("acme", Some("n1"));
    c.query("acme", "create collection notes (title text)");
    c.call("POST", "/t/acme/notes", r#"{"title":"real"}"#, None);
    let image = c.nodes[0].tenants.export("acme").unwrap();
    let target = c.nodes[1].dir.join("acme.fennec");
    // What is beside the name, each side file's name and bytes, and what
    // the move's answer says.
    type Case<'a> = (&'a str, Vec<(&'a str, Vec<u8>)>, &'a str);
    let cases: [Case; 3] = [
        (
            "a part",
            vec![("beside", image[..image.len() / 2].to_vec())],
            "does not read whole",
        ),
        (
            "two images",
            vec![("beside", image.clone()), ("compacting", image.clone())],
            "never two",
        ),
        ("an image", vec![("compacting", image.clone())], "noted"),
    ];
    for (what, left, why) in &cases {
        for (side, bytes) in left {
            std::fs::write(fennec_core::fs::beside(&target, side), bytes).unwrap();
        }
        let r = c.call("POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#, None);
        assert!(r.0 != 200 && r.1.contains(why), "{what}: {}", r.1);
        let rows = c.call("GET", "/t/acme/notes?select=title", "", None);
        assert_eq!(body(&rows), r#"[{"title":"real"}]"#, "{what}");
        if *what == "an image" {
            assert_eq!(r.0, 409, "{what}: {}", r.1);
            assert!(target.exists(), "{what}: the swap left half done");
            continue;
        }
        for (side, bytes) in left {
            let at = fennec_core::fs::beside(&target, side);
            assert_eq!(&std::fs::read(&at).unwrap(), bytes, "{what}: .{side}");
            std::fs::remove_file(at).unwrap();
        }
        assert!(!target.exists(), "{what}: a file made");
    }
}

/// Refuses, as a failing disk would, the directory's write placing a
/// tenant active on its node: the flip at a move's end, and that alone --
/// the source marked moving before it and put back active after it land.
struct FailFlip(&'static str);

impl Hook for FailFlip {
    fn name(&self) -> &str {
        "fail-flip"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(&self, schema: &Schema, _: WriteOp, doc: &mut Document) -> Result<()> {
        let is = |f: &str, v: &str| matches!(doc.get(f), Some(Value::Text(t)) if t == v);
        if schema.name == "tenants" && is("node", self.0) && is("state", "active") {
            return Err(Error::Io("the directory's disk is gone".into()));
        }
        Ok(())
    }
}

impl Plugin for FailFlip {
    fn name(&self) -> &str {
        "fail-flip"
    }
    fn init(&self, reg: &mut Registry) -> Result<()> {
        reg.register_hook(Arc::new(FailFlip(self.0)));
        Ok(())
    }
}

/// A move whose flip the directory cannot write is answered and put back:
/// the write guard taken for the flip was held through the block that
/// thaws the source, whose own directory write then waited on it -- the
/// router's every request behind it, for good.
#[test]
fn a_move_whose_flip_the_directory_refuses_is_put_back_not_hung() {
    let c = cluster("flip", 2, None);
    c.create("acme", Some("n1"));
    c.query("acme", "create collection notes (title text)");
    c.directory
        .write()
        .unwrap()
        .install_plugin(&FailFlip("n2"))
        .unwrap();

    let (tx, rx) = mpsc::channel();
    let port = c.port;
    std::thread::spawn(move || {
        let _ = tx.send(call(
            port,
            "POST",
            "/_shard/tenants/acme/move",
            r#"{"to":"n2"}"#,
            None,
        ));
    });
    let r = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the move answered");
    assert_eq!(r.0, 500, "the move answered nothing: {}", r.1);
    assert!(body(&r).contains("the directory's disk is gone"), "{}", r.1);

    // Put back: on its source, active and thawed, and no copy on the target.
    let r = c.call("GET", "/_shard/tenants", "", None);
    assert_eq!(
        body(&r),
        r#"[{"name":"acme","node":"n1","state":"active"}]"#
    );
    assert!(c.nodes[1].tenants.names().is_empty());
    let r = c.call("POST", "/t/acme/notes", r#"{"title":"after"}"#, None);
    assert_eq!(r.0, 201, "{}", r.1);
}

#[test]
fn writes_to_a_frozen_tenant_come_back_as_503_with_retry_after() {
    let c = cluster("frozen", 1, None);
    c.create("acme", None);
    c.query("acme", "create collection notes (title text)");
    c.nodes[0].tenants.freeze("acme").unwrap();

    let r = c.call("POST", "/t/acme/notes", r#"{"title":"x"}"#, None);
    assert_eq!(r.0, 503, "{}", r.1);
    assert!(r.1.contains("Retry-After: 1"), "{}", r.1);
    // The node's body, passed on: the wait a replica's sync reads.
    assert!(r.1.ends_with(r#""retry_after":1}"#), "{}", r.1);
    assert_eq!(c.call("GET", "/t/acme/notes", "", None).0, 200);
}

#[test]
fn deleting_a_tenant_removes_it_from_node_and_directory() {
    let c = cluster("delete", 1, None);
    c.create("acme", None);
    assert_eq!(c.call("DELETE", "/_shard/tenants/acme", "", None).0, 204);
    assert!(c.nodes[0].tenants.names().is_empty());
    assert_eq!(c.call("GET", "/t/acme/", "", None).0, 404);
    // Both the tenant's and the node's name are free again.
    assert_eq!(c.call("DELETE", "/_shard/nodes/n1", "", None).0, 204);
}

/// A write under `/_shard/` answers no tag, so a precondition is refused
/// there as on a node's every route but a row's: `DELETE
/// /_shard/tenants/acme` under an `If-Match` naming nothing took the
/// tenant and its file.
#[test]
fn a_precondition_holds_no_write_of_the_router_s() {
    let c = cluster("precondition", 1, None);
    c.create("acme", None);
    let quota = "/_shard/tenants/acme/quota";
    for (method, target, headers, body) in [
        ("DELETE", "/_shard/tenants/acme", "If-Match: \"x\"\r\n", ""),
        ("PUT", "/_shard/tenants/b", "If-None-Match: *\r\n", ""),
        ("PUT", quota, "If-Match: *\r\n", r#"{"rows":5}"#),
        ("DELETE", "/_shard/nodes/n1", "if-match: *\r\n", ""),
    ] {
        let out = ask(c.port, method, target, headers, body, None);
        assert!(out.starts_with("HTTP/1.1 400"), "{method} {target}: {out}");
        assert!(
            out.ends_with("PATCH, PUT or DELETE /<name>/<id>, never /_shard\"}"),
            "{out}"
        );
    }
    // A read is answered whatever it is sent, and the tenant is there.
    let any = "If-None-Match: \"x\"\r\n";
    let out = ask(c.port, "GET", "/_shard/tenants/acme", any, "", None);
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert_eq!(c.call("DELETE", "/_shard/tenants/acme", "", None).0, 204);
}

#[test]
fn refusals() {
    let c = cluster("refuse", 1, Some("root"));
    // /_shard/ needs the router token; the data path does not.
    assert_eq!(c.call("GET", "/_shard/tenants", "", None).0, 401);
    assert_eq!(c.call("GET", "/_shard/tenants", "", Some("root")).0, 200);
    assert_eq!(c.call("GET", "/t/nope/x", "", None).0, 404);
    assert_eq!(c.call("GET", "/elsewhere", "", None).0, 404);

    let r = c.call("PUT", "/_shard/tenants/acme", "", Some("root"));
    assert_eq!(r.0, 201, "{}", r.1);
    assert_eq!(
        c.call("PUT", "/_shard/tenants/acme", "", Some("root")).0,
        409
    );
    // A node that holds a tenant cannot be dropped from the directory.
    assert_eq!(
        c.call("DELETE", "/_shard/nodes/n1", "", Some("root")).0,
        409
    );
    // A node whose token is wrong is not added.
    let bad = format!(r#"{{"addr":"{}","token":"wrong"}}"#, c.nodes[0].addr);
    assert_eq!(c.call("PUT", "/_shard/nodes/n9", &bad, Some("root")).0, 502);
    // A move to where it already is, or to a node nobody knows.
    let r = c.call(
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"n1"}"#,
        Some("root"),
    );
    assert_eq!(r.0, 409);
    let r = c.call(
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"n7"}"#,
        Some("root"),
    );
    assert_eq!(r.0, 404);
}

/// A create says no more than it means: a member the route does not read, or
/// one of another kind, is refused with the members it does, and nothing is
/// placed. Passed over, `regoin` placed the tenant in another region, `qouta`
/// left it with no quota, a node or a schema that is no text was none given.
#[test]
fn a_create_takes_its_members_alone() {
    let c = cluster("create", 2, None);
    let not =
        |name: &str| format!("a tenant takes `node`, `region`, `schema` and `quota`, not `{name}`");
    for (sent, why) in [
        (r#"{"regoin":"eu"}"#, not("regoin")),
        (r#"{"node":"n1","qouta":{"rows":1}}"#, not("qouta")),
        (r#"{"node":5}"#, "`node` is a name, a text".into()),
        (
            r#"{"schema":["create collection t (n int)"]}"#,
            "`schema` is FennecQL, a text".into(),
        ),
        (r#"{"region":5}"#, "`region` is a name, a text".into()),
        (
            r#"{"quota":5}"#,
            r#"`quota` is an object: {"bytes": .., "rows": .., ...}"#.into(),
        ),
    ] {
        c.refuses("PUT", "/_shard/tenants/acme", sent, &why);
    }
    c.refuses(
        "PUT",
        "/_shard/tenants/acme?region=eu",
        "",
        "a tenant takes `region` in its body, not in its query string",
    );
    assert!(c.nodes.iter().all(|n| n.tenants.names().is_empty()));
    let r = c.call("GET", "/_shard/tenants", "", None);
    assert_eq!(body(&r), "[]");
    // The members it takes, a `null` none given; `{}` is an empty body.
    let sent =
        r#"{"node":"n2","region":null,"schema":"create collection t (n int)","quota":{"rows":1}}"#;
    let r = c.call("PUT", "/_shard/tenants/acme", sent, None);
    assert_eq!(r.0, 201, "{}", r.1);
    assert_eq!(c.nodes[1].tenants.names(), ["acme"]);
    assert_eq!(c.query("acme", "put t {n: 1}").0, 200);
    // A quota is cleared by `{}` alone, an empty body refused.
    let clears = "the body is a JSON object of quotas; {} clears them";
    c.refuses("PUT", "/_shard/tenants/acme/quota", "", clears);
    assert_eq!(c.query("acme", "put t {n: 2}").0, 507);
    let r = c.call("PUT", "/_shard/tenants/globex", "{}", None);
    assert_eq!(r.0, 201, "{}", r.1);
}

/// A node's record too: with `stanby` passed over the node had no copy to
/// fail over to, and a `null` left the pair it looked to end recorded. A
/// region keeping its own directory is recorded by its routers alone.
#[test]
fn a_node_and_a_region_are_recorded_by_the_members_they_take() {
    let c = cluster("record", 2, None);
    let node = |more: &str| {
        let addr = &c.nodes[0].addr;
        format!(r#"{{"addr":"{addr}","token":"adm-record1"{more}}}"#)
    };
    let nodes = || body(&c.call("GET", "/_shard/nodes", "", None)).to_string();
    let r = c.call("PUT", "/_shard/nodes/n1", &node(r#","standby":"n2""#), None);
    assert_eq!(r.0, 201, "{}", r.1);
    let paired = nodes();
    assert!(paired.contains(r#""standby":"n2""#), "{paired}");
    let not = |name: &str| {
        format!("a node takes `addr`, `token`, `region`, `zone` and `standby`, not `{name}`")
    };
    let standby = "`standby` is a node's name, a text: DELETE /_shard/nodes/<standby> ends a pair";
    for (more, why) in [
        (r#","regoin":"eu""#, not("regoin").as_str()),
        (r#","stanby":"n2""#, &not("stanby")),
        (r#","standby":["n2"]"#, standby),
        (r#","standby":false"#, standby),
        (r#","standby":null"#, standby),
        (r#","zone":5"#, "`zone` is a name, a text"),
        (r#","name":"n2""#, &not("name")),
        (r#","name":null"#, &not("name")),
    ] {
        c.refuses("PUT", "/_shard/nodes/n1", &node(more), why);
    }
    c.refuses(
        "PUT",
        "/_shard/regions/us",
        r#"{"routers":["http://127.0.0.1:1"],"dry_run":true}"#,
        "a region takes `routers` alone, not `dry_run`",
    );
    let r = c.call("GET", "/_shard/regions", "", None);
    assert_eq!(body(&r), "[]");
    // Recorded again without the member, the pair stays, its own name said
    // as the list says it; its standby taken out by its name alone ends it.
    for again in ["", r#","name":"n1""#] {
        let r = c.call("PUT", "/_shard/nodes/n1", &node(again), None);
        assert_eq!(r.0, 201, "{}", r.1);
        assert_eq!(nodes(), paired);
    }
    c.refuses(
        "DELETE",
        "/_shard/nodes/n2?force=true",
        "",
        "a node is taken out by its name: the request takes no query string and no body",
    );
    assert_eq!(nodes(), paired);
    let r = c.call("DELETE", "/_shard/nodes/n2", "{}", None);
    assert_eq!(r.0, 204, "{}", r.1);
    assert!(!nodes().contains("standby"), "{}", nodes());
}

/// A failover, a move and a repair are carried out as they are written or
/// not at all: `{"dry_run": true}` failed over a node that was up, and a
/// tenant named to a repair, which takes none, was one of them all.
#[test]
fn a_failover_a_move_and_a_repair_take_what_they_read_alone() {
    let c = cluster("steps", 2, None);
    // An empty object is no body, as some HTTP libraries send one.
    let r = c.call("POST", "/_shard/replicas", "{}", None);
    assert_eq!(r.0, 200, "{}", r.1);
    c.create("acme", Some("n1"));
    let failover = "/_shard/nodes/n1/failover";
    let force = "a failover takes `force` alone, not `dry_run`";
    let repair = "a repair looks at every tenant: the request takes no query string and no body";
    let move_ = "/_shard/tenants/acme/move";
    for (target, sent, why) in [
        (failover, r#"{"dry_run":true}"#, force),
        (&*format!("{failover}?dry_run=1"), "", force),
        (
            &*format!("{failover}?force=true"),
            "",
            "a failover takes `force` in its body, not in its query string",
        ),
        (failover, r#"{"force":"true"}"#, "`force` is true or false"),
        (move_, r#"{"to":5,"region":""}"#, "`to` is a name, a text"),
        (
            move_,
            r#"{"to":"n2","dry_run":true}"#,
            "a move takes `to` and `region`, not `dry_run`",
        ),
        ("/_shard/replicas", r#"{"tenant":"acme"}"#, repair),
        ("/_shard/replicas?tenant=acme", "", repair),
        (
            "/_shard/query?timeout_ms=5",
            r#"{"query":"get notes"}"#,
            "a query across tenants is what its body says: it takes no query string, not \
             `timeout_ms`",
        ),
    ] {
        c.refuses("POST", target, sent, why);
    }
    assert_eq!(c.nodes[0].tenants.names(), ["acme"]);
    assert!(c.nodes[1].tenants.names().is_empty());
    let r = c.call("POST", move_, r#"{"to":"n2","region":null}"#, None);
    assert_eq!(r.0, 200, "{}", r.1);
}

/// A tenant is deleted by its name and nothing else: a `?forget` one path
/// segment short of the read replica it was meant for, or a condition put
/// in the body, was passed over and the tenant deleted with its file.
#[test]
fn a_tenant_s_delete_takes_no_query_string_and_no_body() {
    let c = cluster("bare", 1, None);
    c.create("acme", None);
    let target = "/_shard/tenants/acme";
    let bare = "a tenant is deleted by its name: the request takes no query string and no body";
    let forget = "this request deletes tenant `acme` and its file, and takes no query string and \
                  no body: `forget` lets go of a read replica's record and leaves its file, with \
                  DELETE /_shard/tenants/acme/read-replicas/<region>?forget";
    for (query, sent, why) in [
        ("?forget", "", forget),
        ("", r#"{"forget":true}"#, forget),
        ("?dry_run=1", "", bare),
        ("", r#"{"if_empty":true}"#, bare),
        ("", r#"{"instance":"0000000000000001"}"#, bare),
    ] {
        c.refuses("DELETE", &format!("{target}{query}"), sent, why);
    }
    assert_eq!(c.nodes[0].tenants.names(), ["acme"]);
    let r = c.call("GET", target, "", None);
    assert_eq!(r.0, 200, "{}", r.1);
    // What some HTTP libraries send with every request is no body.
    let r = c.call("DELETE", target, "{}", None);
    assert_eq!(r.0, 204, "{}", r.1);
    assert!(c.nodes[0].tenants.names().is_empty());
}

/// The list of tenants is what a script moves or deletes them by: a filter
/// it does not have is refused, where it answered every node's tenants. The
/// reads a probe asks pass over a parameter of its own.
#[test]
fn the_list_of_tenants_takes_its_parameters_alone() {
    let c = cluster("list", 2, None);
    c.create("acme", Some("n1"));
    c.create("globex", Some("n2"));
    let not =
        |name: &str| format!("`/_shard/tenants` takes `region`, `bytes` and `quota`, not `{name}`");
    for (query, why) in [
        ("node=n2", not("node").as_str()),
        ("regoin=eu", &not("regoin")),
        ("bytes&limit=1", &not("limit")),
        ("region=&region=eu", "`region` is given twice"),
    ] {
        c.refuses("GET", &format!("/_shard/tenants?{query}"), "", why);
    }
    for query in ["region=", "bytes&quota", "region=&bytes=1"] {
        let r = c.call("GET", &format!("/_shard/tenants?{query}"), "", None);
        assert_eq!(r.0, 200, "{query}: {}", r.1);
        assert!(r.1.contains("acme") && r.1.contains("globex"), "{}", r.1);
    }
    for target in ["/_shard/nodes?cb=1", "/_shard/tenants/acme?cb=1"] {
        let r = c.call("GET", target, "", None);
        assert_eq!(r.0, 200, "{target}: {}", r.1);
    }
}

/// A node nothing listens on is the router's 503 at once -- the request
/// never sent, `tests/unsent.rs` -- not after the upstream timeout: a
/// minute here, past the 10 s the test's client reads for. Held to the
/// whole of a 2 s timeout, the router's answer had no time to spare on a
/// machine under load.
#[test]
fn an_unreachable_node_is_a_503_not_a_hang() {
    const TIMEOUT: Duration = Duration::from_secs(60);
    // A directory that points at a node nothing listens on: what a crashed
    // node looks like from the router. Not a port picked and let go of,
    // which a test beside this one could take (`unsent::refusing`).
    let addr = crate::unsent::refusing();
    let mut dir = Directory::in_memory();
    dir.set_node(
        "n1",
        fennec_shard::directory::Node {
            addr,
            token: "x".into(),
            ..Default::default()
        },
    )
    .unwrap();
    dir.place("acme", "n1", fennec_shard::directory::State::Active)
        .unwrap();
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: TIMEOUT,
        ..Config::default()
    };
    let router = Router::new(dir, cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });

    let started = Instant::now();
    let r = call(port, "GET", "/t/acme/", "", None);
    assert_eq!(r.0, 503, "{}", r.1);
    assert!(started.elapsed() < TIMEOUT / 2, "{:?}", started.elapsed());
    // And a new tenant has nowhere to go.
    assert_eq!(call(port, "PUT", "/_shard/tenants/beta", "", None).0, 503);
}

/// A token minted for one tenant reaches no other through the router, on
/// its own node or another: the router forwards `Authorization` as it came
/// and the node holds the token to the tenant its claim names -- query,
/// REST, `/batch` and a subscription alike.
#[test]
fn a_token_for_one_tenant_reaches_no_other_through_the_router() {
    let access = Arc::new(
        fennec_http::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "notes  read,write  where owner = $jwt.sub\n",
        )
        .unwrap(),
    );
    let c = cluster_with("bound", 2, None, Some(Arc::clone(&access)));
    c.create("acme", Some("n1"));
    c.create("globex", Some("n1"));
    c.create("initech", Some("n2"));
    for t in ["acme", "globex", "initech"] {
        let q = r#"{"query":"create collection notes (owner text @hash, title text)"}"#;
        let r = c.call("POST", &format!("/t/{t}/query"), q, Some("data"));
        assert_eq!(r.0, 200, "{}", r.1);
        let doc = format!(r#"{{"owner":"alice","title":"{t} secret"}}"#);
        let r = c.call("POST", &format!("/t/{t}/notes"), &doc, Some("data"));
        assert_eq!(r.0, 201, "{}", r.1);
    }
    let acme = access.mint(r#"{"sub":"alice","tenant":"acme"}"#).unwrap();
    let r = c.call("GET", "/t/acme/notes?select=title", "", Some(&acme));
    assert_eq!(body(&r), r#"[{"title":"acme secret"}]"#);

    // globex is on acme's node, initech on the other.
    for t in ["globex", "initech"] {
        for (method, path, b) in [
            ("GET", "notes", ""),
            ("POST", "query", r#"{"query":"get notes"}"#),
            ("POST", "batch", r#"{"query":"get notes"}"#),
            ("POST", "notes", r#"{"title":"planted"}"#),
            ("GET", "_changes", ""),
        ] {
            let r = c.call(method, &format!("/t/{t}/{path}"), b, Some(&acme));
            assert_eq!(r.0, 403, "{method} /t/{t}/{path}: {}", r.1);
            assert!(!r.1.contains("secret"), "{}", r.1);
        }
        // A subscription is refused before it streams anything.
        let mut sock = TcpStream::connect(("127.0.0.1", c.port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(
            sock,
            "GET /t/{t}/notes/changes HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {acme}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut out = String::new();
        let _ = sock.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        assert!(
            !out.contains("secret") && !out.contains("event: seed"),
            "{out}"
        );
    }
}

/// A page on another origin talks to its tenant through the router: the
/// preflight the browser sends first carries no token, and was refused
/// with 401 by the node, so the page could send nothing.
#[test]
fn a_preflight_reaches_its_tenant_through_the_router_with_no_token() {
    let access = Arc::new(
        fennec_http::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "notes  read,write  where owner = $jwt.sub\n",
        )
        .unwrap(),
    );
    let c = cluster_cors("cors", 1, None, Some(access), Some("https://app.example"));
    c.create("acme", None);
    let mut sock = TcpStream::connect(("127.0.0.1", c.port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        sock,
        "OPTIONS /t/acme/query HTTP/1.1\r\nHost: localhost\r\nOrigin: https://app.example\r\n\
         Access-Control-Request-Method: POST\r\n\
         Access-Control-Request-Headers: authorization, content-type\r\n\
         Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    let _ = sock.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 204"), "{out}");
    assert!(
        out.contains("Access-Control-Allow-Origin: https://app.example"),
        "{out}"
    );
    // The query itself still needs its token.
    assert_eq!(c.query("acme", "get notes").0, 401);
}

/// A new tenant's schema took the nodes' data token, which reaches every
/// tenant on every node, so the app that created tenants held it. The
/// router applies it as it creates the tenant, with each node's admin token
/// it holds already: the app needs the router's token alone.
#[test]
fn a_tenant_is_created_with_its_schema_by_the_routers_token_alone() {
    let access = Arc::new(
        fennec_http::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "notes  read,write  where owner = $jwt.sub\n",
        )
        .unwrap(),
    );
    let c = cluster_with("schema", 1, Some("rt"), Some(Arc::clone(&access)));
    let schema = r#"{"schema":"create collection notes (owner text @hash, title text)"}"#;
    let r = c.call("PUT", "/_shard/tenants/acme", schema, Some("rt"));
    assert_eq!(r.0, 201, "{}", r.1);
    assert!(body(&r).contains(r#""schema":{"#), "{}", r.1);
    // A person's token writes and reads it at once.
    let alice = access.mint(r#"{"sub":"alice","tenant":"acme"}"#).unwrap();
    let w = c.call(
        "POST",
        "/t/acme/notes",
        r#"{"title":"first"}"#,
        Some(&alice),
    );
    assert_eq!(w.0, 201, "{}", w.1);
    let got = c.call("GET", "/t/acme/notes?select=title", "", Some(&alice));
    assert_eq!(body(&got), r#"[{"title":"first"}]"#);

    // A schema that does not read leaves no tenant, on the node or in the
    // directory; nor does the router's token missing.
    let bad = r#"{"schema":"create collection notes (title textt)"}"#;
    let r = c.call("PUT", "/_shard/tenants/globex", bad, Some("rt"));
    assert_eq!(r.0, 400, "{}", r.1);
    assert_eq!(
        c.call("PUT", "/_shard/tenants/initech", schema, None).0,
        401
    );
    assert_eq!(c.nodes[0].tenants.names(), ["acme"]);
    let list = c.call("GET", "/_shard/tenants", "", Some("rt"));
    assert!(!body(&list).contains("globex"), "{}", list.1);

    // One that reads but the node refuses is answered with the node's
    // words as the node gave them, `{"error":"..."}` once: passed on
    // quoted whole, the node's JSON was a string inside the router's
    // `error`, its quotes escaped twice over.
    let walks = r#"{"schema":"create collection notes (owner text @hash, title text); create statement retitle() public as set notes {title: 'x'} where title = 'y'"}"#;
    let r = c.call("PUT", "/_shard/tenants/hooli", walks, Some("rt"));
    assert_eq!(r.0, 400, "{}", r.1);
    let said = fennec_core::json::parse_object(body(&r)).unwrap();
    let error = said.iter().find(|(k, _)| k == "error").map(|(_, v)| v);
    match error {
        Some(Value::Text(e)) => {
            assert!(e.contains("say `scans`"), "{}", r.1);
            assert!(!e.contains('"') && !e.starts_with('{'), "{}", r.1);
        }
        _ => panic!("no error text: {}", r.1),
    }
    assert_eq!(c.nodes[0].tenants.names(), ["acme"]);
}

/// A claim its node holds (`Fennec-Wait`) longer than the router's upstream
/// timeout is waited for, and answered by a job put through the router: cut
/// at the timeout, it was a 502 while the node went on to lease the job to
/// no one. A tenant deleted under a held claim answers it 503 at once, and
/// the delete does not wait for it.
///
/// The timeout bounds every request the test sends through the router, and
/// at 600 ms it bounded the node's answers rather than the claim's wait:
/// under `taskpolicy -c background` a tenant's create or delete took
/// longer, a 502 in 2 runs of 30.
///
/// The first claim's wait bounds everything before the job reaches it: the
/// sleep past the timeout and the put through the router. Held 10 s, it was
/// answered as its first run had been -- `200 []` at `Fennec-Seq: 1`, the
/// change before the put -- once in about 50 runs under 14 loops of tests
/// at background QoS, and once in 200 under 8 beside 4 busy loops, in a
/// stall that held all 8 at once: its wait ran out, its head woken 1.7 s
/// past it, before the put had landed (one look, the one it was held with,
/// and no run), and the put was answered 11.7 s in. The process stopped
/// (`SIGSTOP`) for 9 s from 1.2 s in answers exactly that every time; held
/// the 30 s a node holds one at most, the claim takes its job through the
/// same stop, the steps having three times the room. An answer that is not
/// the job says how long it was held and what the node's held claims did:
/// a look more and no run would be a job a look missed.
#[test]
fn a_held_claim_is_waited_for_through_the_router() {
    const TIMEOUT: Duration = Duration::from_secs(2);
    let c = cluster_timed("held", 1, None, None, None, TIMEOUT);
    c.create("acme", None);
    let made = c.query(
        "acme",
        "create collection jobs (run_at timestamp @sorted, owner text)",
    );
    assert_eq!(made.0, 200, "{}", made.1);
    let port = c.port;
    let claim = |wait_ms: u64| {
        std::thread::spawn(move || {
            let body = r#"{"query":"set jobs {owner: \"w\", run_at: now() + 60000} where run_at <= now() order run_at limit 1 returning id"}"#;
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
            write!(
                s,
                "POST /t/acme/query HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                 Fennec-Wait: {wait_ms}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let sent = Instant::now();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            (out, sent.elapsed())
        })
    };
    let waits = |c: &Cluster| {
        let t = c.nodes[0].tenants.get("acme").ok()?;
        Some(t.hub.waits().stats())
    };
    let held = |c: &Cluster| {
        let t = Instant::now();
        loop {
            let n = c.nodes[0]
                .tenants
                .get("acme")
                .unwrap()
                .hub
                .waits()
                .stats()
                .held;
            if n > 0 {
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "never held");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let first = claim(30_000);
    held(&c);
    // Past the router's timeout: what is tested is the time itself.
    std::thread::sleep(TIMEOUT + Duration::from_millis(300));
    let put = c.query("acme", "put jobs {run_at: 1}");
    assert_eq!(put.0, 200, "{}", put.1);
    let (answer, took) = first.join().unwrap();
    let said = || {
        format!(
            "{answer}\nanswered {took:?} after it was sent, of a 30 s wait; \
             the node's held claims: {:?}",
            waits(&c)
        )
    };
    assert!(answer.starts_with("HTTP/1.1 200"), "{}", said());
    assert!(answer.ends_with("[{\"id\":1}]"), "{}", said());

    // Held for 30 s: answered by the delete, long before its wait would
    // have ended it, and the delete waits for nothing the claim holds.
    let second = claim(30_000);
    held(&c);
    let t = Instant::now();
    assert_eq!(c.call("DELETE", "/_shard/tenants/acme", "", None).0, 204);
    let (answer, took) = second.join().unwrap();
    assert!(
        answer.starts_with("HTTP/1.1 503"),
        "{answer}\nanswered after {took:?}"
    );
    // To come back through the router, and when: the sync reads the body.
    assert!(answer.ends_with(r#""retry_after":1}"#), "{answer}");
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
}

/// A request its node refuses for its token is refused at once through
/// the router, whatever it asks to wait for: a write to come
/// (`Fennec-After`), a claim held (`Fennec-Wait`), `/_changes`'s `wait`, a
/// subscription. Each asks 30 s for a write made only once every refusal is
/// in: a refusal that waited would be answered by the wait, as the wait
/// answers (504, the tenant's change), never 401 or 403. The router waits
/// for a held request as long as it asks, and a token for the tenant still
/// waits through it, answered by its wait.
#[test]
fn a_refused_token_waits_for_nothing_through_the_router() {
    let access = Arc::new(
        fennec_http::access::Access::new(
            b"thirty-two bytes and a few more, for HS256",
            "notes  read,write  where owner = $jwt.sub\njobs  read,write\n",
        )
        .unwrap(),
    );
    let c = cluster_with("first", 1, None, Some(Arc::clone(&access)));
    c.create("acme", Some("n1"));
    c.create("globex", Some("n1"));
    for q in [
        r#"{"query":"create collection notes (owner text, title text)"}"#,
        r#"{"query":"create collection jobs (run_at timestamp @sorted, owner text)"}"#,
    ] {
        let r = c.call("POST", "/t/acme/query", q, Some("data"));
        assert_eq!(r.0, 200, "{}", r.1);
    }
    let seq = || {
        let t = c.nodes[0].tenants.get("acme").unwrap();
        let n = t.db.read().unwrap().change_seq();
        n
    };
    let before = seq();
    let after = format!("Fennec-After: {}\r\nFennec-Wait: 30000\r\n", before + 1);
    let wait = "Fennec-Wait: 30000\r\n";
    let claim = r#"{"query":"set jobs {owner: \"w\", run_at: now() + 60000} where run_at <= now() order run_at limit 1 returning id"}"#;
    let changes = format!("/t/acme/_changes?since={before}&wait=30000");
    let get = r#"{"query":"get notes"}"#;
    let globex = access.mint(r#"{"sub":"alice","tenant":"globex"}"#).unwrap();
    for (token, status) in [
        (None, 401),
        (Some("guessed"), 401),
        (Some("a.b.c"), 401),
        (Some(globex.as_str()), 403),
    ] {
        for (method, target, headers, body) in [
            ("POST", "/t/acme/query", after.as_str(), get),
            ("GET", "/t/acme/notes", after.as_str(), ""),
            ("POST", "/t/acme/query", wait, claim),
            ("POST", "/t/acme/batch", wait, claim),
            ("GET", changes.as_str(), "", ""),
            ("GET", "/t/acme/notes/changes", "", ""),
        ] {
            let out = ask(c.port, method, target, headers, body, token);
            assert!(
                out.starts_with(&format!("HTTP/1.1 {status}")),
                "{method} {target} with {token:?}: {out}"
            );
            assert!(
                !out.contains("\"seq\"") && !out.contains("Fennec-Seq"),
                "{out}"
            );
        }
    }
    let held = c.nodes[0].tenants.get("acme").unwrap().hub.waits().stats();
    assert_eq!((held.held, held.looks, held.runs), (0, 0, 0), "{held:?}");

    // Only now is the write made that would have ended their waits.
    assert_eq!(seq(), before);
    let put = r#"{"query":"put notes {owner: \"alice\", title: \"first\"}"}"#;
    assert_eq!(c.call("POST", "/t/acme/query", put, Some("data")).0, 200);
    let alice = access.mint(r#"{"sub":"alice","tenant":"acme"}"#).unwrap();
    let out = ask(c.port, "POST", "/t/acme/query", &after, get, Some(&alice));
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(out.contains("first"), "{out}");
    let soon = format!("Fennec-After: {}\r\nFennec-Wait: 100\r\n", before + 1000);
    let out = ask(c.port, "POST", "/t/acme/query", &soon, get, Some(&alice));
    assert!(out.starts_with("HTTP/1.1 504"), "{out}");
    assert!(out.contains(&format!("\"seq\":{}", before + 1)), "{out}");
}

/// A request with `headers` (each line ended) through the router, its
/// whole answer. The read timeout is past the longest wait, so a request
/// that waited is answered by its wait, not cut.
fn ask(
    port: u16,
    method: &str,
    target: &str,
    headers: &str,
    body: &str,
    auth: Option<&str>,
) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let auth = auth.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{auth}{headers}Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}
