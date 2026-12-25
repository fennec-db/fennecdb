//! A replica whose attach fails is tried again, and a file the router may
//! have left on a node is taken back by its node where it still carries the
//! identity the router noted, and reported otherwise.
//!
//! With `--replicas` a create, a move and a repair each give a tenant a
//! replica on another node: the file made there (`PUT`) and made to follow
//! the primary (`POST .../follow`). An attach that failed -- the node
//! refused, or took the follow past the router's timeout -- was logged and
//! named in the answer's `unreplicated`, and nothing tried it again: the
//! tenant had no copy to fail over to until a node failed over answered
//! again or an operator asked, and a follow that landed after the router
//! gave it up left a copy following the primary that no directory named.
//! And the `DELETE`s that take a create back ignored their failure, so the
//! file stayed on its node, unsaid, and every create of the name there met
//! it, 409. Such a file is noted now -- every repair's `left`,
//! `fennec_router_files_left` -- with the identities its node gave it, and
//! a repair has the node take it back where the file still carries one:
//! taken back by what it held, the router lost a tenant moved back onto the
//! node and one made again there (roadmap row 47).
//!
//! Each node the router reaches here through a proxy the test arms: it
//! refuses a request whose line names what it is armed with (503), holds
//! it, or sends it on and swallows the answer, the connection ended with
//! nothing said -- the node ran it, the router heard nothing. A test waits
//! for what must happen, a repair's tries 2, 4 and 8 s apart, bounded by
//! [`WITHIN`].

use fennec_http::tenants::{Kept, Replicated, Tenants};
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const REPL: &str = "tenant-replication";

/// The longest a test waits for what must happen: a repair's first tries
/// come 2, 4, 8 and 16 s after the failure, each a few calls, under a
/// machine's load from other suites besides.
const WITHIN: Duration = Duration::from_secs(120);

struct Node {
    port: u16,
    dir: PathBuf,
    tenants: Arc<Tenants>,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    fn holds(&self, tenant: &str) -> bool {
        self.tenants.names().iter().any(|t| t == tenant)
    }
}

fn node(tag: &str) -> Node {
    node_of(tag, None)
}

/// The tags this process made nodes under. A node's directory is its tag's,
/// emptied as it is made and removed as it drops, so two tests naming one
/// tag ran over each other's files: one test's end removed the directory,
/// `<tenant>.instance` and all, under the other's open tenants, whose files
/// then carried no identity -- a failure macOS's runner met, whose tests
/// overlap otherwise than Ubuntu's. Taken twice, a tag fails at once.
static TAGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A node; `follows` makes it the standby of the node at that address.
fn node_of(tag: &str, follows: Option<u16>) -> Node {
    {
        let mut tags = TAGS.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            !tags.iter().any(|t| t == tag),
            "node tag `{tag}` is another test's: their directories would be one"
        );
        tags.push(tag.into());
    }
    let dir = std::env::temp_dir().join(format!("fennec-retries-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    serving(tag, dir, follows)
}

/// `n` killed and started again under `tag`, at another port: a node over
/// its files as they are at that moment -- the same ones, by a second name
/// each, since a copy is another file to a tenant's identity -- while the
/// one killed, which this process cannot kill, writes nothing more, its
/// followers halted and its router pointed at the new one by the caller.
/// Nothing of a close's runs, as nothing does at a `kill -9`.
fn killed(n: &Node, tag: &str) -> Node {
    killed_to_follow(n, tag, None)
}

/// [`killed`], started again as the standby of the node at `follows`.
fn killed_to_follow(n: &Node, tag: &str, follows: Option<u16>) -> Node {
    for (_, follower) in n.tenants.followers() {
        follower.halt();
    }
    let dir = PathBuf::from(format!("{}-killed", n.dir.display()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(&n.dir).unwrap().flatten() {
        // The lock goes with the process that held it.
        if !e.path().to_string_lossy().ends_with(".lock") {
            std::fs::hard_link(e.path(), dir.join(e.file_name())).unwrap();
        }
    }
    serving(tag, dir, follows)
}

/// A node over `dir`, its admin token `tag`'s.
fn serving(tag: &str, dir: PathBuf, follows: Option<u16>) -> Node {
    let tenants = Arc::new(Tenants::new(&dir).unwrap().with_replication(Replicated {
        token: REPL.into(),
        buffer: 8 << 20,
        upstream: follows.map(|p| format!("http://127.0.0.1:{p}")),
        sync_on_write: true,
    }));
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        sync_on_write: true,
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, dir, tenants }
}

/// What the proxy does with a request whose line holds a rule's text.
#[derive(Clone, Copy)]
enum Act {
    /// Answers 503 itself: the node never sees the request.
    Refuse,
    /// Sends it on and takes the node's answer, then -- once the test lets
    /// it ([`Proxy::release`]) -- ends the connection with nothing said.
    Swallow,
    /// Holds it, not sent on, until the test lets it go, then sends it on
    /// and the answer back.
    Hold,
    /// Sends on its head and half its body, ends the client's connection
    /// at once with nothing said, and holds the node's until the test lets
    /// it go, then sends the rest: an install the node takes its time over,
    /// whose answer the router never hears.
    Stall,
    /// Ends the connection with nothing said, the node never told: a cut.
    Cut,
    /// [`Act::Cut`], the request sent on once the test lets it go and its
    /// answer kept ([`Proxy::late`]): what a connection sends again to a
    /// node it reaches at last, its router's end long closed.
    Late,
}

struct Rule {
    what: &'static str,
    act: Act,
    /// How many more requests it takes; `usize::MAX`, every one.
    times: usize,
}

#[derive(Default)]
struct Rules {
    list: Vec<Rule>,
    /// Every request line it read.
    seen: Vec<String>,
    /// The status lines a node answered what came to it late with.
    late: Vec<String>,
    /// The answers swallowed and held until released.
    holding: usize,
    released: bool,
    /// Whether what no rule takes is answered as a node from before
    /// identities answers it ([`Proxy::before_identities`]).
    old: bool,
    /// Whether a freeze and a thaw reach the node naming no move
    /// ([`Proxy::before_moves_names`]).
    unnamed: bool,
}

type Shared = Arc<(Mutex<Rules>, Condvar)>;

/// A proxy in front of a node, a request a connection: each is sent on with
/// `Connection: close`, and the node's answer, which says so, passed back,
/// so the router keeps none of its connections to it.
struct Proxy {
    addr: String,
    rules: Shared,
}

impl Proxy {
    fn to(port: u16) -> Proxy {
        let target = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let rules: Shared = Arc::default();
        let shared = Arc::clone(&rules);
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                let (target, rules) = (target.clone(), Arc::clone(&shared));
                std::thread::spawn(move || serve(client, &target, &rules));
            }
        });
        Proxy { addr, rules }
    }

    fn arm(&self, what: &'static str, act: Act, times: usize) {
        self.rules
            .0
            .lock()
            .unwrap()
            .list
            .push(Rule { what, act, times });
    }

    fn disarm(&self, what: &str) {
        self.rules.0.lock().unwrap().list.retain(|r| r.what != what);
    }

    /// How many requests whose line holds `what` it read.
    fn seen(&self, what: &str) -> usize {
        let r = self.rules.0.lock().unwrap();
        r.seen.iter().filter(|l| l.contains(what)).count()
    }

    /// The status line the node answered the request held for it with
    /// ([`Act::Late`]), let go here.
    fn late(&self) -> String {
        self.release();
        let answered = || self.rules.0.lock().unwrap().late.first().cloned();
        until("the request held never reached the node", || {
            answered().is_some()
        });
        answered().unwrap()
    }

    /// Waits until an answer is swallowed and held.
    fn wait_holding(&self) {
        let (m, cv) = &*self.rules;
        let deadline = Instant::now() + WITHIN;
        let mut r = m.lock().unwrap();
        while r.holding == 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no answer was swallowed");
            r = cv.wait_timeout(r, left).unwrap().0;
        }
    }

    /// Lets the answers it holds go, unsaid.
    fn release(&self) {
        self.rules.0.lock().unwrap().released = true;
        self.rules.1.notify_all();
    }

    /// Has the node answer as one from before identities does: a proposed
    /// `Fennec-Instance` not passed on, no `instance` in an answer, and a
    /// reclaim an endpoint it lacks (404).
    fn before_identities(&self) {
        self.rules.0.lock().unwrap().old = true;
    }

    /// Has the node take a freeze and a thaw as 0.2.0 takes them, whoever
    /// asks: the move they name not passed on, so a freeze is its process's
    /// memory's, gone as the node starts again; and a `lineage` naming no
    /// `instance`, which 0.2.0 names as it freezes.
    fn before_moves_names(&self) {
        self.rules.0.lock().unwrap().unnamed = true;
    }
}

fn serve(mut client: TcpStream, target: &str, rules: &Shared) {
    let Some(bytes) = request_of(&client) else {
        return;
    };
    let line = String::from_utf8_lossy(&bytes)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let (act, old, unnamed) = {
        let mut r = rules.0.lock().unwrap();
        r.seen.push(line.clone());
        let rule = r
            .list
            .iter_mut()
            .find(|rule| rule.times > 0 && line.contains(rule.what));
        let act = rule.map(|rule| {
            rule.times = rule.times.saturating_sub(1);
            rule.act
        });
        (act, r.old, r.unnamed)
    };
    let bytes = match unnamed && (line.contains("/freeze ") || line.contains("/thaw ")) {
        true => unproposed(&bytes),
        false => bytes,
    };
    if act.is_none() && unnamed && line.contains("/lineage ") {
        if let Some(answer) = asked_of(target, &bytes) {
            let _ = client.write_all(&without_instances(&answer));
        }
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    if act.is_none() && old && line.contains("/_admin/") {
        if line.contains("/reclaim ") {
            let body = r#"{"error":"no such admin endpoint"}"#;
            let _ = write!(
                client,
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        } else if let Some(answer) = asked_of(target, &unproposed(&bytes)) {
            let _ = client.write_all(&without_instances(&answer));
        }
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    match act {
        Some(Act::Refuse) => {
            let body = r#"{"error":"refused by the test's proxy"}"#;
            let _ = write!(
                client,
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        Some(Act::Swallow) => {
            let _ = asked_of(target, &bytes);
            held_until_released(rules);
        }
        Some(Act::Hold) => {
            held_until_released(rules);
            if let Some(answer) = asked_of(target, &bytes) {
                let _ = client.write_all(&answer);
            }
        }
        Some(Act::Stall) => {
            let sent = closing(&bytes);
            let head = sent
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map_or(sent.len(), |n| n + 4);
            let half = head + (sent.len() - head) / 2;
            let Ok(mut server) = TcpStream::connect(target) else {
                let _ = client.shutdown(Shutdown::Both);
                return;
            };
            let begun = server.write_all(&sent[..half]);
            let _ = client.shutdown(Shutdown::Both);
            if begun.is_ok() {
                held_until_released(rules);
                let _ = server.write_all(&sent[half..]);
                let _ = server.read_to_end(&mut Vec::new());
            }
        }
        Some(Act::Cut) => {}
        Some(Act::Late) => {
            let _ = client.shutdown(Shutdown::Both);
            held_until_released(rules);
            let answer = asked_of(target, &bytes).unwrap_or_default();
            let line = String::from_utf8_lossy(&answer)
                .lines()
                .next()
                .map(str::to_string);
            rules.0.lock().unwrap().late.push(line.unwrap_or_default());
        }
        // Carried on as it comes, so a stream -- a replica following the
        // node through it -- flows; the node asked to close after, so no
        // second request rides the connection past the rules.
        None => {
            let Ok(mut server) = TcpStream::connect(target) else {
                let _ = client.shutdown(Shutdown::Both);
                return;
            };
            if server.write_all(&closing(&bytes)).is_err() {
                let _ = client.shutdown(Shutdown::Both);
                return;
            }
            let _ = std::io::copy(&mut server, &mut client);
        }
    }
    let _ = client.shutdown(Shutdown::Both);
}

/// The request `bytes` with `Connection: close` asked for first.
fn closing(bytes: &[u8]) -> Vec<u8> {
    let line = bytes
        .windows(2)
        .position(|w| w == b"\r\n")
        .map_or(bytes.len(), |n| n + 2);
    let mut sent = bytes[..line].to_vec();
    sent.extend_from_slice(b"Connection: close\r\n");
    sent.extend_from_slice(&bytes[line..]);
    sent
}

/// The request `bytes` without the identity a router proposes, which a node
/// from before identities never reads.
fn unproposed(bytes: &[u8]) -> Vec<u8> {
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let head = String::from_utf8_lossy(&bytes[..end]);
    let kept: Vec<&str> = head
        .split("\r\n")
        .filter(|l| !l.to_ascii_lowercase().starts_with("fennec-instance:"))
        .collect();
    let mut out = kept.join("\r\n").into_bytes();
    out.extend_from_slice(&bytes[end..]);
    out
}

/// A node's answer without the `instance` fields a node from before
/// identities never wrote, its length told again.
fn without_instances(answer: &[u8]) -> Vec<u8> {
    let Some(end) = answer.windows(4).position(|w| w == b"\r\n\r\n") else {
        return answer.to_vec();
    };
    let head = String::from_utf8_lossy(&answer[..end]);
    let mut body = String::from_utf8_lossy(&answer[end + 4..]).into_owned();
    let field = ",\"instance\":";
    while let Some(at) = body.find(field) {
        let rest = &body[at + field.len()..];
        let len = match rest.strip_prefix('"') {
            Some(text) => text.find('"').map_or(rest.len(), |n| n + 2),
            None => "null".len(),
        };
        body.replace_range(at..at + field.len() + len, "");
    }
    let head: Vec<String> = head
        .split("\r\n")
        .map(
            |l| match l.to_ascii_lowercase().starts_with("content-length:") {
                true => format!("Content-Length: {}", body.len()),
                false => l.to_string(),
            },
        )
        .collect();
    format!("{}\r\n\r\n{body}", head.join("\r\n")).into_bytes()
}

/// Counted as held, until the test lets every held one go.
fn held_until_released(rules: &Shared) {
    let (m, cv) = &**rules;
    let mut r = m.lock().unwrap();
    r.holding += 1;
    cv.notify_all();
    while !r.released {
        r = cv.wait(r).unwrap();
    }
}

/// The first request a client sends on a connection, whole: its head and
/// the body its `Content-Length` names.
fn request_of(client: &TcpStream) -> Option<Vec<u8>> {
    let mut client = client.try_clone().ok()?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = client.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..n]);
        let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
        let length: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        if bytes.len() >= end + 4 + length {
            return Some(bytes);
        }
    }
}

/// The node's whole answer to the request `bytes`, asked to close after it.
fn asked_of(target: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    let mut server = TcpStream::connect(target).ok()?;
    server.write_all(&closing(bytes)).ok()?;
    let mut answer = Vec::new();
    server.read_to_end(&mut answer).ok()?;
    Some(answer)
}

fn call(port: u16, method: &str, target: &str, body: &str) -> (u16, String) {
    call_as(port, method, target, body, None)
}

/// [`call`] with a bearer token: a node's admin calls, made by hand.
fn call_as(
    port: u16,
    method: &str,
    target: &str,
    body: &str,
    token: Option<&str>,
) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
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

fn query(port: u16, path: &str, sql: &str) -> (u16, String) {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, sql);
    body.push('}');
    call(port, "POST", path, &body)
}

/// A router giving each tenant a replica of its own (`--replicas`), with
/// fennec-shard's own upstream timeout: nothing here waits one out.
fn router() -> u16 {
    router_over(Directory::in_memory(), true).0
}

/// A router over `dir`, giving tenants replicas of their own where
/// `replicas`: its port, and the router.
fn router_over(dir: Directory, replicas: bool) -> (u16, Arc<Router>) {
    router_with(
        dir,
        Config {
            replicas,
            ..Config::default()
        },
    )
}

/// A router over `dir`, `cfg`'s but for its address: its port, and the
/// router.
fn router_with(dir: Directory, cfg: Config) -> (u16, Arc<Router>) {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        ..cfg
    };
    let router = Router::new(dir, cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = Arc::clone(&router);
    std::thread::spawn(move || {
        let _ = served.serve_on(listener);
    });
    (port, router)
}

/// `name` recorded at `addr`, in region `eu` and `zone`.
fn put_node(port: u16, name: &str, addr: &str, tag: &str, zone: &str) {
    let body = format!(r#"{{"addr":"{addr}","token":"adm-{tag}","region":"eu","zone":"{zone}"}}"#);
    let (status, body) = call(port, "PUT", &format!("/_shard/nodes/{name}"), &body);
    assert!(status == 200 || status == 201, "{body}");
}

/// Where the directory keeps `tenant`: its node, and its replica's.
fn placed(port: u16, tenant: &str) -> (String, Option<String>) {
    let (status, body) = call(port, "GET", &format!("/_shard/tenants/{tenant}"), "");
    assert_eq!(status, 200, "{body}");
    let value = |key: &str| {
        let rest = body.split(&format!("\"{key}\":\"")).nth(1)?;
        Some(rest.split('"').next()?.to_string())
    };
    (value("node").unwrap(), value("replica"))
}

/// Waits until `check` holds, [`WITHIN`] at most.
fn until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + WITHIN;
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits until the node at `port` reads `want` in `sql` on `tenant`.
fn reads(port: u16, tenant: &str, sql: &str, want: &str) {
    let path = format!("/t/{tenant}/query");
    until(&format!("{tenant} on :{port} never read {want}"), || {
        query(port, &path, sql).1.contains(want)
    });
}

/// `acme` made on n1 with a row in it, through the router: the create's
/// answer.
fn create_acme(port: u16) -> String {
    let (status, body) = call(port, "PUT", "/_shard/tenants/acme", r#"{"node":"n1"}"#);
    assert_eq!(status, 201, "{body}");
    let path = "/t/acme/query";
    assert_eq!(
        query(port, path, "create collection notes (title text)").0,
        200
    );
    assert_eq!(query(port, path, r#"put notes {title: "one"}"#).0, 200);
    body
}

/// A gauge of the router's scrape, the sample `line` begins.
fn gauge(port: u16, line: &str) -> Option<u64> {
    let (status, text) = call(port, "GET", "/_metrics", "");
    assert_eq!(status, 200, "{text}");
    text.lines()
        .find_map(|l| l.strip_prefix(line))
        .map(|v| v.trim().parse().unwrap())
}

/// The gauge of tenants without a copy, as the router's scrape has it for
/// region `eu`.
fn unreplicated(port: u16) -> Option<u64> {
    gauge(port, "fennec_router_tenants_unreplicated{region=\"eu\"} ")
}

/// The gauge of files the router may have left on nodes.
fn files_left(port: u16) -> u64 {
    gauge(port, "fennec_router_files_left ").unwrap()
}

/// A repair asked of the router at `port`: its status and answer.
fn repair(port: u16) -> (u16, String) {
    call(port, "POST", "/_shard/replicas", "")
}

/// Whether a repair's answer reports `tenant`'s file on `node` as left
/// there, and why holding `why`.
fn reports(body: &str, tenant: &str, node: &str, why: &str) -> bool {
    let entry = format!(r#"{{"tenant":"{tenant}","node":"{node}","why":""#);
    let Some(rest) = body.split(&entry).nth(1) else {
        return false;
    };
    // The JSON string, to its closing quote: an escaped one goes on.
    let mut text = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            '"' => break,
            c => text.push(c),
        }
    }
    text.contains(why)
}

/// A create whose replica's node refused the follow once gets its replica
/// all the same, with no operator asking: a repair tries again a couple of
/// seconds later, on the node holding the copy the first try made, and the
/// note of that copy as left goes as it is recorded. Left as it was, the
/// tenant had none until a node failed over answered again or `POST
/// /_shard/replicas`.
#[test]
fn a_create_whose_follow_was_refused_gets_its_replica_from_a_repair() {
    let (n1, n2) = (node("cr1"), node("cr2"));
    let p2 = Proxy::to(n2.port);
    p2.arm("/acme/follow", Act::Refuse, 1);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "cr1", "");
    put_node(port, "n2", &p2.addr, "cr2", "");
    let body = create_acme(port);
    assert!(body.contains("\"unreplicated\":"), "{body}");
    assert!(body.contains("a repair tries again"), "{body}");
    until("acme never got its replica", || {
        placed(port, "acme").1.as_deref() == Some("n2")
    });
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // The refused follow, and the repair's, once.
    assert_eq!(p2.seen("/acme/follow"), 2);
    assert_eq!(files_left(port), 0);
}

/// The identity in a node's answer.
fn instance_in(body: &str) -> String {
    let rest = body.split("\"instance\":\"").nth(1).expect(body);
    rest.split('"').next().unwrap().to_string()
}

/// A file's identity changes as what it is does: a follow gives the copy
/// a new one -- one minted, the router sending none here -- and a
/// promotion takes it away with `.follows` and mints another, so a reclaim
/// naming one from before takes nothing the file has become since. Kept, a copy a router
/// left that a repair made the tenant's replica, or a failover its
/// primary, was a live file a router behind its primary took back.
#[test]
fn a_follow_and_a_promotion_change_a_files_identity() {
    let (n1, n2) = (node("id1"), node("id2"));
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "id1", "");
    create_acme(port);
    let token = "adm-id2";
    let (status, body) = call_as(n2.port, "PUT", "/_admin/tenants/acme", "", Some(token));
    assert_eq!(status, 201, "{body}");
    let made = instance_in(&body);
    let from = format!(r#"{{"from":"http://127.0.0.1:{}"}}"#, n1.port);
    let (status, body) = call_as(
        n2.port,
        "POST",
        "/_admin/tenants/acme/follow",
        &from,
        Some(token),
    );
    assert_eq!(status, 200, "{body}");
    let followed = instance_in(&body);
    assert_ne!(made, followed);
    assert_eq!(instance_in(&says_of_acme(&n2, "id2")), followed);
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    let reclaim = |ids: &str| {
        let body = format!(r#"{{"instances":[{ids}]}}"#);
        call_as(
            n2.port,
            "POST",
            "/_admin/tenants/acme/reclaim",
            &body,
            Some(token),
        )
    };
    let (status, body) = reclaim(&format!("\"{made}\""));
    assert_eq!(status, 409, "{body}");
    assert_eq!(instance_in(&body), followed);
    let (status, body) = call_as(
        n2.port,
        "POST",
        "/_admin/tenants/acme/promote",
        "",
        Some(token),
    );
    assert_eq!(status, 200, "{body}");
    // The follow's went with `.follows`, nothing of the create's came back,
    // and the promotion gave the primary it is now one of its own, which
    // it answered with.
    let promoted = instance_in(&body);
    assert_ne!(promoted, made);
    assert_ne!(promoted, followed);
    assert_eq!(instance_in(&says_of_acme(&n2, "id2")), promoted);
    let promoted = fennec_http::instance::parse(&promoted).unwrap();
    assert_eq!(n2.tenants.instance("acme"), Some(promoted));
    let (status, body) = reclaim(&format!("\"{made}\",\"{followed}\""));
    assert_eq!(status, 409, "{body}");
    assert_eq!(instance_in(&body), fennec_http::instance::text(promoted));
    assert!(n2.holds("acme"));
    // Closed and opened again, the same: the identity is the file's.
    assert_eq!(n2.tenants.close_idle(std::time::Duration::ZERO), 1);
    assert_eq!(n2.tenants.instance("acme"), Some(promoted));
    // A freeze, a move's, answers the one it carries.
    let frozen = n2.tenants.freeze_as("acme", None).unwrap();
    n2.tenants.thaw("acme").unwrap();
    assert_eq!(frozen, Some(promoted));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A follow the router gave up on may land late, after the router took
/// back the file its `PUT` made and made the tenant's replica there again.
/// The follow keeps the identity it proposes only on the file carrying it
/// as it begins: given it as proposed, the live replica took the identity
/// a stale row still names -- a router promoted behind the one that took
/// the file back -- and a reclaim of that row took the replica.
#[test]
fn a_follow_landing_late_gives_a_later_file_no_identity() {
    let (n1, n2) = (node("lf1"), node("lf2"));
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "lf1", "");
    create_acme(port);
    let from = format!("http://127.0.0.1:{}", n1.port);
    let follow = |id: u64| {
        n2.tenants
            .follow_as("acme", Some(&from), None, Some(id), None, false)
    };
    let (first, later) = (0xa1, 0xb2);
    // An attach: its `PUT` and its follow under one identity.
    n2.tenants.create_as("acme", Some(first)).unwrap();
    assert_eq!(follow(first).unwrap(), Some(first));
    // Taken back, and the replica made there again by the try after.
    assert!(n2.tenants.reclaim("acme", &[first]).unwrap());
    n2.tenants.create_as("acme", Some(later)).unwrap();
    assert_eq!(follow(later).unwrap(), Some(later));
    // The first follow lands now: the replica follows on, carrying none.
    assert_eq!(follow(first).unwrap(), None);
    assert_eq!(n2.tenants.instance("acme"), None);
    assert!(matches!(
        n2.tenants.reclaim("acme", &[first, later]),
        Err(Kept::Other(None))
    ));
    assert!(n2.holds("acme"));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// An old primary back from a failover is its tenant's copy again, as
/// before identities: the repair's attach finds its file (409) and has its
/// node follow the new primary with it only where the file still carries
/// the identity the router recorded as it placed it, judged under the
/// node's slot -- here the create's. Reported and kept, as the review's
/// first answer had it, two nodes left the tenant without a copy for good.
/// A follow naming another identity than the file carries is refused 409,
/// naming the one it carries, and changes nothing.
#[test]
fn an_old_primary_back_from_a_failover_is_its_tenants_copy_again() {
    let (n1, n2) = (node("ob1"), node("ob2"));
    let p1 = Proxy::to(n1.port);
    let port = router();
    put_node(port, "n1", &p1.addr, "ob1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "ob2", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    let created = n1.tenants.instance("acme").expect("the create's identity");
    // Another identity named: refused, the file as it was.
    let from = format!("http://127.0.0.1:{}", n2.port);
    let other = n1.tenants.follow_as(
        "acme",
        Some(&from),
        None,
        Some(7),
        Some(&[created ^ 1]),
        false,
    );
    assert!(matches!(other, Err(Kept::Other(Some(id))) if id == created));
    assert_eq!(n1.tenants.instance("acme"), Some(created));
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme"), ("n2".into(), None));
    let (status, body) = query(port, "/t/acme/query", r#"put notes {title: "two"}"#);
    assert_eq!(status, 200, "{body}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        placed(port, "acme"),
        ("n2".into(), Some("n1".into())),
        "{body}"
    );
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert_eq!(p1.seen("/acme/follow"), 1);
    reads(n1.port, "acme", "get notes select title", "\"two\"");
    assert_ne!(n1.tenants.instance("acme"), Some(created));
}

/// A tenant failed over twice has the node back from the second failover
/// its copy again: the first failover's promotion minted the primary it
/// made an identity, answered and recorded, which that file still carries
/// when the second takes the tenant off it. With none minted, a promoted
/// primary was reported and never followed, and two nodes stayed without
/// a copy after a second failover.
#[test]
fn a_tenant_failed_over_twice_has_its_copy_back_each_time() {
    let (n1, n2) = (node("ft1"), node("ft2"));
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "ft1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "ft2", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    for (off, to, title, node) in [("n1", "n2", "two", &n1), ("n2", "n1", "three", &n2)] {
        let (status, body) = call(port, "POST", &format!("/_shard/nodes/{off}/failover"), "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(placed(port, "acme"), (to.into(), None));
        let write = format!(r#"put notes {{title: "{title}"}}"#);
        let (status, body) = query(port, "/t/acme/query", &write);
        assert_eq!(status, 200, "{body}");
        let (status, body) = repair(port);
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            placed(port, "acme"),
            (to.into(), Some(off.into())),
            "{body}"
        );
        assert!(body.contains(r#""left":[]"#), "{body}");
        reads(
            node.port,
            "acme",
            "get notes select title",
            &format!("\"{title}\""),
        );
    }
}

/// A replica whose node was killed is its tenant's copy again once the node
/// is back, its file the one the router had follow whatever images it took:
/// the router's repair has it follow over that file, and leaves nothing for
/// an operator. Every copy takes its primary's image as it is made, a file
/// renamed over the one its identity named, which a kill left it naming:
/// the attach met the replica as a file the router had not left (502, "noted
/// for an operator, never written over"), and two such deaths in a region of
/// three left a tenant with no copy (`make chaos`, seeds 8004 and 8046).
#[test]
fn a_replica_whose_node_was_killed_is_its_tenants_copy_again() {
    let (n1, n2) = (node("kr1"), node("kr2"));
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "kr1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "kr2", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    let mut on = n2;
    // Twice: the copy taken back takes an image of its own, and is killed.
    for title in ["two", "three"] {
        on = killed(&on, "kr2");
        let (status, body) = call(port, "POST", "/_shard/nodes/n2/failover", "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(placed(port, "acme"), ("n1".into(), None));
        put_node(port, "n2", &format!("127.0.0.1:{}", on.port), "kr2", "");
        let write = format!(r#"put notes {{title: "{title}"}}"#);
        let (status, body) = query(port, "/t/acme/query", &write);
        assert_eq!(status, 200, "{body}");
        let (status, body) = repair(port);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(r#""left":[]"#), "{body}");
        let copy = placed(port, "acme");
        assert_eq!(copy, ("n1".into(), Some("n2".into())), "{body}");
        let title = format!("\"{title}\"");
        reads(on.port, "acme", "get notes select title", &title);
        assert_eq!(files_left(port), 0);
    }
}

/// In a region of three, two nodes down in turn leave a tenant its copy: the
/// first one's, killed and its tenant's replica placed on the third while it
/// was down, is no file for an operator once it is back, and is the
/// tenant's copy again as the third goes. It carried no identity after the
/// kill, so its node was no place for the tenant's replica ("no node free to
/// keep it") until somebody removed the file.
#[test]
fn a_copy_replaced_while_its_node_was_down_is_there_for_the_next_failover() {
    let (n1, n2, n3) = (node("rd1"), node("rd2"), node("rd3"));
    let (p2, p3) = (Proxy::to(n2.port), Proxy::to(n3.port));
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "rd1", "");
    put_node(port, "n2", &p2.addr, "rd2", "");
    put_node(port, "n3", &p3.addr, "rd3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // `node` down: silent at a repair's look, its replica off its record.
    let down = |node: &str, proxy: &Proxy| {
        proxy.arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
        let (status, body) = call(port, "POST", &format!("/_shard/nodes/{node}/failover"), "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(placed(port, "acme"), ("n1".into(), None));
    };
    let n2 = killed(&n2, "rd2");
    down("n2", &p2);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n3"), "{body}");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "rd2", "");
    down("n3", &p3);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n2"), "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert_eq!(files_left(port), 0);
    let (status, body) = query(port, "/t/acme/query", r#"put notes {title: "two"}"#);
    assert_eq!(status, 200, "{body}");
    reads(n2.port, "acme", "get notes select title", "\"two\"");
}

/// A repair's attach that failed is tried again, as a create's is: it
/// answered 502 and let the tenant be. The `PUT` is what n2 refuses, so the
/// try leaves no file there.
#[test]
fn a_repair_whose_attach_failed_tries_again() {
    let (n1, n2) = (node("rp1"), node("rp2"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "rp1", "");
    // Made while n1 is the only node: no other node to keep a replica,
    // which nothing tries again.
    let body = create_acme(port);
    assert!(body.contains("no other node"), "{body}");
    put_node(port, "n2", &p2.addr, "rp2", "");
    assert_eq!(placed(port, "acme").1, None);
    p2.arm("PUT /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = repair(port);
    assert_eq!(status, 502, "{body}");
    assert!(body.contains("answered 503"), "{body}");
    until("the repair's failed attach was never tried again", || {
        placed(port, "acme").1.as_deref() == Some("n2")
    });
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A follow that landed on its node after the router gave it up -- a
/// rename slower than the router's timeout, or an answer lost on the way --
/// left a copy following the primary that no directory named. The repair
/// that tries again adopts it: the node holding the copy is picked first
/// among those of the zone it would pick, so no second copy is placed --
/// here n0, of the same zone as n2 by then and first by name, which a try
/// blind to the copy picks.
#[test]
fn a_follow_landing_after_the_router_gave_it_up_is_adopted_not_doubled() {
    let (n0, n1, n2) = (node("ad0"), node("ad1"), node("ad2"));
    let p2 = Proxy::to(n2.port);
    p2.arm("/acme/follow", Act::Swallow, 1);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "ad1", "a");
    put_node(port, "n2", &p2.addr, "ad2", "b");
    // In n1's zone: the create's try picks n2, of another.
    put_node(port, "n0", &format!("127.0.0.1:{}", n0.port), "ad0", "a");
    let made = std::thread::spawn(move || create_acme(port));
    // n2 has followed n1; the router has not heard it yet.
    p2.wait_holding();
    // n0 is in n2's zone from now: ranked by load and name alone, n0 comes
    // first.
    put_node(port, "n0", &format!("127.0.0.1:{}", n0.port), "ad0", "b");
    p2.release();
    let body = made.join().unwrap();
    assert!(body.contains("\"unreplicated\":"), "{body}");
    until("acme's copy on n2 was never adopted", || {
        placed(port, "acme").1.is_some()
    });
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    assert!(!n0.holds("acme"), "a second copy was placed on n0");
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    assert_eq!(files_left(port), 0);
}

/// Two repairs at once -- an operator's beside the router's own try -- give
/// a tenant one replica: the one that comes to it second asks again under
/// its claim and finds it given. Asked by the list it read before, it gave
/// `bbb` another on n3, the node with fewer of n1's replicas by then, the
/// copy on n2 left following unrecorded.
#[test]
fn two_repairs_at_once_place_a_tenants_replica_once() {
    let (n1, n2, n3) = (node("tw1"), node("tw2"), node("tw3"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "tw1", "");
    // Made while n1 is the only node: neither has a replica, and nothing
    // tries again.
    for t in ["aaa", "bbb"] {
        let (status, body) = call(
            port,
            "PUT",
            &format!("/_shard/tenants/{t}"),
            r#"{"node":"n1"}"#,
        );
        assert_eq!(status, 201, "{body}");
    }
    put_node(port, "n2", &p2.addr, "tw2", "");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "tw3", "");
    // The first repair, `aaa` before `bbb`, held at aaa's follow on n2.
    p2.arm("/aaa/follow", Act::Hold, 1);
    let first = std::thread::spawn(move || repair(port));
    p2.wait_holding();
    // The second passes over `aaa`, held, and gives `bbb` its replica.
    let (status, body) = repair(port);
    assert_eq!(status, 502, "{body}");
    assert!(
        body.contains(r#"{"tenant":"bbb","replica":"n2"}"#),
        "{body}"
    );
    p2.release();
    let (status, body) = first.join().unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("\"bbb\""), "{body}");
    assert_eq!(placed(port, "aaa").1.as_deref(), Some("n2"));
    assert_eq!(placed(port, "bbb").1.as_deref(), Some("n2"));
    assert!(!n3.holds("bbb"), "bbb was given a second copy, on n3");
}

/// A node that did not answer the repair's look is given no replica: one
/// that answers is, though the silent one comes first by name. Tried, its
/// copy would follow nothing from a node that stays silent, and each
/// repair's try at it waited out the upstream timeout.
#[test]
fn a_node_silent_at_the_repairs_look_is_given_no_replica() {
    let (n1, n2, n3) = (node("sl1"), node("sl2"), node("sl3"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "sl1", "");
    create_acme(port);
    put_node(port, "n2", &p2.addr, "sl2", "");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "sl3", "");
    p2.arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n3"), "{body}");
    assert!(!n2.holds("acme"));
}

/// `fennec_router_tenants_unreplicated{region}` counts the tenants with no
/// copy a failover could promote, and falls as a repair's try gives one a
/// replica.
#[test]
fn the_unreplicated_gauge_counts_tenants_without_a_copy_and_clears() {
    let (n1, n2) = (node("gg1"), node("gg2"));
    let p2 = Proxy::to(n2.port);
    p2.arm("/acme/follow", Act::Refuse, usize::MAX);
    let port = router();
    assert_eq!(unreplicated(port), None, "no node names a region yet");
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "gg1", "");
    put_node(port, "n2", &p2.addr, "gg2", "");
    assert_eq!(unreplicated(port), Some(0));
    create_acme(port);
    assert_eq!(unreplicated(port), Some(1));
    p2.disarm("/acme/follow");
    until("the gauge never cleared", || unreplicated(port) == Some(0));
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n2"));
}

/// `tenant` created on n1 through `port` with its schema refused at the
/// proxy `p` and its take-back's `DELETE` refused too, `schema` and
/// `delete` naming those requests: the file stays on n1, an orphan the
/// router notes as left.
fn create_taken_back(
    port: u16,
    p: &Proxy,
    tenant: &str,
    schema: &'static str,
    delete: &'static str,
) {
    p.arm(schema, Act::Refuse, 1);
    p.arm(delete, Act::Refuse, 1);
    let (status, body) = call(
        port,
        "PUT",
        &format!("/_shard/tenants/{tenant}"),
        r#"{"node":"n1","schema":"create collection notes (title text)"}"#,
    );
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        call(port, "GET", &format!("/_shard/tenants/{tenant}"), "").0,
        404
    );
}

/// `tenant` made through `port` on `node`, a row written in it.
fn create_on(port: u16, tenant: &str, node: &str) {
    let (status, body) = call(
        port,
        "PUT",
        &format!("/_shard/tenants/{tenant}"),
        &format!(r#"{{"node":"{node}"}}"#),
    );
    assert_eq!(status, 201, "{body}");
    let path = format!("/t/{tenant}/query");
    assert_eq!(
        query(port, &path, "create collection notes (title text)").0,
        200
    );
    assert_eq!(query(port, &path, r#"put notes {title: "one"}"#).0, 200);
}

/// The node at `port`, admin token `adm-{tag}`, asked to delete `tenant`
/// by hand, as an operator does.
fn delete_by_hand(port: u16, tag: &str, tenant: &str) {
    let token = format!("adm-{tag}");
    let target = format!("/_admin/tenants/{tenant}");
    let (status, body) = call_as(port, "DELETE", &target, "", Some(&token));
    assert!(status == 204 || status == 404, "{body}");
}

/// A tenant made by hand on the node at `port`, admin token `adm-{tag}`, a
/// row written in it: a file put under the name with writes no router left.
fn made_by_hand(port: u16, tag: &str, tenant: &str) {
    delete_by_hand(port, tag, tenant);
    let target = format!("/_admin/tenants/{tenant}");
    let token = format!("adm-{tag}");
    let (status, body) = call_as(port, "PUT", &target, "", Some(&token));
    assert_eq!(status, 201, "{body}");
    let path = format!("/t/{tenant}/query");
    assert_eq!(
        query(port, &path, "create collection notes (title text)").0,
        200
    );
    assert_eq!(query(port, &path, r#"put notes {title: "by hand"}"#).0, 200);
}

/// A create taken back -- its schema refused -- whose `DELETE` its node did
/// not take leaves the file there, an orphan: noted under the identity the
/// node gave it, counted, and a create of the name there met as 409, as on
/// main -- until the repair after has the node take it back, the file
/// still carrying that identity, and the count drops. The name is made
/// there then. Unnoted, the orphan was there for good with nothing to say
/// so; noted alone, it was there until an operator removed it.
#[test]
fn a_create_taken_back_is_taken_back_by_its_node_and_the_count_drops() {
    let n1 = node("tb1");
    let p1 = Proxy::to(n1.port);
    let (port, router) = router_over(Directory::in_memory(), true);
    put_node(port, "n1", &p1.addr, "tb1", "");
    create_taken_back(
        port,
        &p1,
        "acme",
        "/acme/schema",
        "DELETE /_admin/tenants/acme ",
    );
    assert!(
        n1.holds("acme"),
        "the refused DELETE took the file off after all"
    );
    assert!(!router.repair_due(), "a file left scheduled a repair");
    assert_eq!(files_left(port), 1);
    let (status, body) = call(port, "PUT", "/_shard/tenants/acme", r#"{"node":"n1"}"#);
    assert_eq!(status, 409, "{body}");
    assert!(n1.holds("acme"), "the create took the file off");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n1.holds("acme"), "the repair left the file");
    assert_eq!(files_left(port), 0);
    // Taken back by the node's judgment, never a `DELETE`: the one the
    // create's take-back sent, none since.
    assert_eq!(p1.seen("/acme/reclaim"), 1);
    assert_eq!(p1.seen("DELETE /_admin/tenants/acme "), 1);
    create_acme(port);
}

/// A create whose `PUT` went unanswered -- the node made the file all the
/// same -- leaves it noted under the identity the router proposed, which
/// the node gave the file: the repair after has it taken back.
#[test]
fn a_create_whose_put_went_unanswered_is_taken_back() {
    let n1 = node("pu1");
    let p1 = Proxy::to(n1.port);
    p1.release();
    p1.arm("PUT /_admin/tenants/acme ", Act::Swallow, 1);
    let port = router();
    put_node(port, "n1", &p1.addr, "pu1", "");
    let (status, body) = call(port, "PUT", "/_shard/tenants/acme", r#"{"node":"n1"}"#);
    assert_eq!(status, 502, "{body}");
    assert!(n1.holds("acme"));
    assert_eq!(files_left(port), 1);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n1.holds("acme"), "the repair left the file");
    assert_eq!(files_left(port), 0);
}

/// A deleted tenant's replica its node would not take off is noted under
/// the identity its attach recorded, and taken back by the repair after.
/// Unnoted, it stayed for good, unsaid, and a create of the name placed
/// there met it, 409; noted with none, it was an operator's to remove.
#[test]
fn a_deleted_tenants_replica_that_stayed_is_taken_back() {
    let (n1, n2) = (node("dr1"), node("dr2"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "dr1", "");
    put_node(port, "n2", &p2.addr, "dr2", "");
    create_acme(port);
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n2"));
    p2.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert!(n2.holds("acme"));
    assert_eq!(files_left(port), 1);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n2.holds("acme"), "the repair left the copy");
    assert_eq!(files_left(port), 0);
    assert_eq!(p2.seen("DELETE /_admin/tenants/acme "), 1);
}

/// `acme` on n1, `nodes` n1 to n3 behind proxies, its replica on n3 and its
/// copy from before on n2 still: n2 was silent, and failed over, as a
/// repair gave the tenant another. n2 answers again, no repair since.
fn an_extra_copy(tags: [&str; 3], nodes: &[Node; 3]) -> (u16, [Proxy; 3]) {
    let port = router();
    let proxies = [0, 1, 2].map(|i| Proxy::to(nodes[i].port));
    extra_copy_over(port, tags, nodes, &proxies, || {});
    (port, proxies)
}

/// [`an_extra_copy`] by the router at `port`, `replaced` run as n2 is
/// silent and the repair has not given the tenant n3 yet.
fn extra_copy_over(
    port: u16,
    tags: [&str; 3],
    nodes: &[Node; 3],
    proxies: &[Proxy; 3],
    replaced: impl FnOnce(),
) {
    for (i, name) in ["n1", "n2", "n3"].iter().enumerate() {
        put_node(port, name, &proxies[i].addr, tags[i], "");
    }
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(nodes[1].port, "acme", "get notes select title", "\"one\"");
    proxies[1].arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    let (status, body) = call(port, "POST", "/_shard/nodes/n2/failover", "");
    assert_eq!(status, 200, "{body}");
    replaced();
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n3".into())));
    proxies[1].disarm("GET /_admin/tenants HTTP");
    assert!(nodes[1].holds("acme"));
}

/// What `nd`, of `tag`, says of its file of `acme` (`GET
/// /_admin/tenants/<t>/lineage`).
fn says_of_acme(nd: &Node, tag: &str) -> String {
    let token = format!("adm-{tag}");
    let target = "/_admin/tenants/acme/lineage";
    let (status, body) = call_as(nd.port, "GET", target, "", Some(&token));
    assert_eq!(status, 200, "{body}");
    body
}

/// Waits until `nd`'s copy of `acme` holds its primary's history.
fn ready(nd: &Node, tag: &str) {
    until("the copy never took its primary's image", || {
        says_of_acme(nd, tag).contains(r#""ready":true"#)
    });
}

/// A tenant deleted goes from every node this router put a file of it on: a
/// copy on a node its replica was moved off while that was down goes with
/// the primary and the replica, and the name is made there again. Asked of
/// those two alone, the delete forgot what named the third: the deleted
/// tenant's rows stayed on n2, no repair listed them, and a create of the
/// name there was answered 409.
#[test]
fn a_deleted_tenants_extra_copy_goes_with_it() {
    let tags = ["xc1", "xc2", "xc3"];
    let nodes = tags.map(node);
    let (port, _proxies) = an_extra_copy(tags, &nodes);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    for (nd, tag) in nodes.iter().zip(tags) {
        assert!(!nd.holds("acme"), "{tag} kept the deleted tenant's rows");
    }
    assert_eq!(files_left(port), 0);
    create_on(port, "acme", "n2");
}

/// A deleted tenant's copy on a node that does not answer is noted as left
/// there, under the identity recorded for it, and taken back by the repair
/// after the node answers.
#[test]
fn a_deleted_tenants_extra_copy_on_a_node_down_is_taken_back_once_it_answers() {
    let tags = ["xd1", "xd2", "xd3"];
    let nodes = tags.map(node);
    let (port, [_p1, p2, _p3]) = an_extra_copy(tags, &nodes);
    p2.arm(" /_", Act::Cut, usize::MAX);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert_eq!(files_left(port), 1);
    let (_, body) = repair(port);
    assert!(
        reports(&body, "acme", "n2", "a deleted tenant's file that stayed"),
        "{body}"
    );
    assert!(nodes[1].holds("acme"));
    p2.disarm(" /_");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!nodes[1].holds("acme"), "the repair left the copy");
    assert_eq!(files_left(port), 0);
    create_on(port, "acme", "n2");
}

/// A deleted tenant's copy its node gave no identity -- one from before
/// them -- is reported for an operator: nothing names it for the node to
/// judge, and passed over, the delete forgot the one row that said n2 holds
/// it.
#[test]
fn a_deleted_tenants_copy_of_no_identity_is_an_operators() {
    let tags = ["xo1", "xo2", "xo3"];
    let nodes = tags.map(node);
    let port = router();
    let proxies = [0, 1, 2].map(|i| Proxy::to(nodes[i].port));
    proxies[1].before_identities();
    extra_copy_over(port, tags, &nodes, &proxies, || {});
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    let why = "`n2` gave it no identity to take it back by";
    assert!(reports(&body, "acme", "n2", why), "{body}");
    assert!(nodes[1].holds("acme"));
    assert_eq!(files_left(port), 1);
    delete_by_hand(nodes[1].port, "xo2", "acme");
    let (_, body) = repair(port);
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert_eq!(files_left(port), 0);
}

/// A file its node said is gone is named no more: a move's source deleted as
/// the move ended, or by the repair after, and a replica detached. Named
/// still, the tenant's delete waited for that node, shut down since, and
/// noted a file nobody holds, which an alert tells an operator of.
#[test]
fn a_file_its_node_deleted_is_not_noted_as_left() {
    let at = |n: &Node| format!("127.0.0.1:{}", n.port);
    for (tag, refused) in [("wd", false), ("wr", true)] {
        let tags = [1, 2, 3].map(|n| format!("{tag}{n}"));
        let [n1, n2, n3] = [0, 1, 2].map(|n| node(&tags[n]));
        let p1 = Proxy::to(n1.port);
        let port = router();
        put_node(port, "n1", &p1.addr, &tags[0], "");
        put_node(port, "n2", &at(&n2), &tags[1], "");
        put_node(port, "n3", &at(&n3), &tags[2], "");
        create_acme(port);
        assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
        if refused {
            p1.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
        }
        let (status, body) = move_acme(port, "n3");
        assert_eq!(status, 200, "{body}");
        let removed = format!(r#""source_removed":{}"#, !refused);
        assert!(body.contains(&removed), "{body}");
        if refused {
            let (status, body) = repair(port);
            assert_eq!(status, 200, "{body}");
        }
        assert!(!n1.holds("acme"), "{tag}");
        p1.arm(" /", Act::Cut, usize::MAX);
        let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
        assert_eq!(status, 204, "{body}");
        assert_eq!(files_left(port), 0, "{tag}");
    }

    let nodes = ["we1", "we2", "we3"].map(node);
    let p2 = Proxy::to(nodes[1].port);
    let port = router();
    put_node(port, "n1", &at(&nodes[0]), "we1", "a");
    put_node(port, "n2", &p2.addr, "we2", "b");
    put_node(port, "n3", &at(&nodes[2]), "we3", "b");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    let (status, body) = move_acme(port, "n3");
    assert_eq!(status, 200, "{body}");
    until("acme never got its replica on n1", || {
        placed(port, "acme") == ("n3".into(), Some("n1".into()))
    });
    assert!(!nodes[1].holds("acme"));
    p2.arm(" /", Act::Cut, usize::MAX);
    until("the tenant is deleted", || {
        // Its claim held by the repair that gave it n1, for a moment.
        let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
        assert!(status == 204 || status == 409, "{body}");
        status == 204
    });
    assert_eq!(files_left(port), 0, "detached");
}

/// Nor is a pair's standby copy the move off its primary deleted, on a node
/// that was the tenant's primary before it rejoined and is named so still.
#[test]
fn a_standbys_copy_its_node_deleted_is_not_noted_as_left() {
    let n1 = node("wp1");
    let (n2, n3) = (node_of("wp2", Some(n1.port)), node("wp3"));
    let p2 = Proxy::to(n2.port);
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (port, _) = router_over(dir, false);
    let at = |n: &Node| format!("127.0.0.1:{}", n.port);
    put_node(port, "n1", &at(&n1), "wp1", "");
    put_node(port, "n2", &p2.addr, "wp2", "");
    put_node(port, "n3", &at(&n3), "wp3", "");
    let paired = format!(
        r#"{{"addr":"{}","token":"adm-wp1","region":"eu","standby":"n2"}}"#,
        at(&n1)
    );
    let (status, body) = call(port, "PUT", "/_shard/nodes/n1", &paired);
    assert!(status == 200 || status == 201, "{body}");
    create_acme(port);
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    let mut d = Directory::load(db).unwrap();
    d.note_placed("acme", "n2", Some(0xb2), None).unwrap();
    let (status, body) = move_acme(port, "n3");
    assert_eq!(status, 200, "{body}");
    assert!(!n2.holds("acme"));
    p2.arm(" /", Act::Cut, usize::MAX);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert_eq!(files_left(port), 0);
}

/// Nor is a deleted tenant's, its follow recorded by a pair: gone with the
/// `DELETE`, its node is asked nothing more of it.
#[test]
fn a_deleted_tenants_standby_is_asked_for_its_copy_once() {
    let n1 = node("wq1");
    let n2 = node_of("wq2", Some(n1.port));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "wq1", "");
    put_node(port, "n2", &p2.addr, "wq2", "");
    create_acme(port);
    let said = pair(port, "n1", &p1.addr, "wq1", "n2");
    assert!(said.contains(r#""unreplicated":[]"#), "{said}");
    p2.arm("GET /_health", Act::Cut, usize::MAX);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert!(!n2.holds("acme"));
    assert_eq!(p2.seen("GET /_health"), 0);
    assert_eq!(files_left(port), 0);
}

/// The delete takes back the file the router recorded, no other: one put on
/// n2 by hand since, under the name, carries another identity, and is kept
/// and reported for an operator, its rows in place.
#[test]
fn a_file_put_where_a_deleted_tenants_copy_was_is_an_operators() {
    let tags = ["xh1", "xh2", "xh3"];
    let nodes = tags.map(node);
    let (port, _proxies) = an_extra_copy(tags, &nodes);
    made_by_hand(nodes[1].port, "xh2", "acme");
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    let why = "its node holds another file there now";
    assert!(reports(&body, "acme", "n2", why), "{body}");
    let found = "get notes select title";
    reads(nodes[1].port, "acme", found, "\"by hand\"");
}

/// A router killed in the middle of a delete -- the primary's file gone, the
/// replica's `DELETE` on its way -- forgets nothing the nodes still hold:
/// the router started after it over its directory has the tenant placed, and
/// the delete asked again takes the rest. The directory forgot the tenant
/// first, and a router killed there left the replica's file on its node,
/// and the extra copy on n2, with no row naming either.
#[test]
fn a_router_killed_in_a_delete_forgets_no_file_a_node_holds() {
    let tags = ["xk1", "xk2", "xk3"];
    let nodes = tags.map(node);
    let (before, _router, path) = router_on_disk(&nodes[0], true);
    let p3 = Proxy::to(nodes[2].port);
    put_node(
        before,
        "n1",
        &format!("127.0.0.1:{}", nodes[0].port),
        tags[0],
        "",
    );
    create_acme(before);
    put_node(before, "n3", &p3.addr, tags[2], "");
    let (status, body) = repair(before);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(before, "acme").1.as_deref(), Some("n3"));
    p3.arm("DELETE /_admin/tenants/acme ", Act::Hold, 1);
    let deleted = std::thread::spawn(move || call(before, "DELETE", "/_shard/tenants/acme", ""));
    p3.wait_holding();
    let taken = path.with_file_name("taken.fennec");
    std::fs::copy(&path, &taken).unwrap();
    assert!(!nodes[0].holds("acme"));
    assert!(nodes[2].holds("acme"));

    let (after, _) = router_over(opened(&taken, false), true);
    let (status, body) = call(after, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert!(
        !nodes[2].holds("acme"),
        "the replica's file is in no record"
    );
    assert_eq!(files_left(after), 0);
    p3.release();
    assert_eq!(deleted.join().unwrap().0, 204);
}

/// A copy its tenant's replica was moved off is taken back by the repair
/// once its node is back, the tenant living: it holds no write its primary
/// does not, and went on following it with no row naming it. The replica the
/// directory names stays.
#[test]
fn a_copy_its_tenants_replica_was_moved_off_is_taken_back() {
    let tags = ["xl1", "xl2", "xl3"];
    let nodes = tags.map(node);
    let (port, proxies) = an_extra_copy(tags, &nodes);
    assert_eq!(write_acme(port, "two").0, 200);
    ready(&nodes[2], tags[2]);
    // Not while the look does not find the replica on its node.
    proxies[2].arm("GET /_admin/tenants HTTP", Act::Refuse, 1);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(nodes[1].holds("acme"), "{body}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!nodes[1].holds("acme"), "the repair left the extra copy");
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n3".into())));
    reads(nodes[2].port, "acme", "get notes select title", "\"two\"");
    assert_eq!(files_left(port), 0);
}

/// Not while the replica the directory names holds nothing of the tenant: an
/// attach is recorded as its follow is answered, and one whose stream does
/// not come up, or whose image is minutes on its way, lists the tenant over
/// an empty file. Taken back then, the copy on n2 was the one whole one
/// beside the primary, whose loss after took every acknowledged write.
#[test]
fn an_extra_copy_stays_until_the_replica_took_the_tenants_image() {
    let tags = ["xi1", "xi2", "xi3"];
    let nodes = tags.map(node);
    let port = router();
    let proxies = [0, 1, 2].map(|i| Proxy::to(nodes[i].port));
    extra_copy_over(port, tags, &nodes, &proxies, || {
        proxies[0].arm("/_replication", Act::Refuse, usize::MAX);
    });
    assert!(nodes[2].holds("acme"));
    for _ in 0..2 {
        let (status, body) = repair(port);
        assert_eq!(status, 200, "{body}");
        assert!(nodes[1].holds("acme"), "the one whole copy is gone: {body}");
    }
    // Its primary lost with its disk now, n2's would be the one copy.
    let (_, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert!(body.contains("not taken its primary's image"), "{body}");
    proxies[0].disarm("/_replication");
    ready(&nodes[2], tags[2]);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(!nodes[1].holds("acme"), "the repair left the extra copy");
    reads(nodes[2].port, "acme", "get notes select title", "\"one\"");
}

/// Nor while the replica, made over an older copy its node held, has not
/// heard from the primary since: of the tenant's lineage, and without the
/// writes taken since that copy fell behind, which the extra one has.
#[test]
fn an_extra_copy_stays_while_the_replica_is_an_older_one_not_caught_up() {
    let tags = ["xw1", "xw2", "xw3"];
    let nodes = tags.map(node);
    let (port, proxies) = an_extra_copy(tags, &nodes);
    ready(&nodes[2], tags[2]);
    // n3 silent in its turn, the tenant's copy is n2's again, whose stream
    // does not come up; n3's goes on.
    proxies[2].arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    let (status, body) = call(port, "POST", "/_shard/nodes/n3/failover", "");
    assert_eq!(status, 200, "{body}");
    proxies[0].arm("/_replication", Act::Refuse, usize::MAX);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    proxies[2].disarm("GET /_admin/tenants HTTP");
    assert_eq!(write_acme(port, "two").0, 200);
    reads(nodes[2].port, "acme", "get notes select title", "\"two\"");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(nodes[2].holds("acme"), "the last copy of `two`: {body}");
    proxies[0].disarm("/_replication");
    ready(&nodes[1], tags[1]);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(!nodes[2].holds("acme"), "the repair left the extra copy");
    reads(nodes[1].port, "acme", "get notes select title", "\"two\"");
}

/// Nor while the replica's node holds another file under the name, one put
/// there by hand: taking writes, it says it is ready, and is of another
/// lineage, which no failover promotes.
#[test]
fn an_extra_copy_stays_while_the_replicas_node_holds_another_file() {
    let tags = ["xs1", "xs2", "xs3"];
    let nodes = tags.map(node);
    let (port, _proxies) = an_extra_copy(tags, &nodes);
    made_by_hand(nodes[2].port, "xs3", "acme");
    let said = says_of_acme(&nodes[2], "xs3");
    assert!(said.contains(r#""ready":true"#), "{said}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(nodes[1].holds("acme"), "the one copy is gone: {body}");
}

/// Nor by a router promoted behind the one that failed the tenant over: its
/// directory has the tenant on n1 still, by the identity n1's file had as
/// n2's copy followed it, where n1 follows n3 now. n2's copy may hold writes
/// n3 was never sent, and n1 took n3's image over its own: only n1 can say
/// the file is another, and asked of the directory alone the last of those
/// writes went.
#[test]
fn a_copy_from_before_a_failover_the_router_knows_nothing_of_stays() {
    let tags = ["xb1", "xb2", "xb3"];
    let nodes = tags.map(node);
    let (before, _router, path) = router_on_disk(&nodes[0], true);
    let proxies = [0, 1, 2].map(|i| Proxy::to(nodes[i].port));
    extra_copy_over(before, tags, &nodes, &proxies, || {});
    ready(&nodes[2], tags[2]);
    let taken = path.with_file_name("taken.fennec");
    std::fs::copy(&path, &taken).unwrap();
    proxies[1].arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    let (status, body) = call(before, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    let (status, body) = repair(before);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(before, "acme"), ("n3".into(), Some("n1".into())));
    proxies[1].disarm("GET /_admin/tenants HTTP");

    let (after, _) = router_over(opened(&taken, true), true);
    assert_eq!(placed(after, "acme"), ("n1".into(), Some("n3".into())));
    let (_, body) = repair(after);
    assert!(nodes[1].holds("acme"), "{body}");
}

/// What a repair leaves where it is, the tenant living, as before: a copy of
/// the file its tenant was served from before a failover, which may hold
/// writes the copy promoted was never sent, and an old primary on a node
/// that answers, its tenant's replica on one of another zone. Neither is
/// told from the other's writes by the router, and the tenant's delete takes
/// both.
#[test]
fn a_copy_from_before_a_failover_and_an_old_primary_stay() {
    let tags = ["xf1", "xf2", "xf3"];
    let nodes = tags.map(node);
    let (port, proxies) = an_extra_copy(tags, &nodes);
    let n4 = node("xf4");
    put_node(port, "n4", &format!("127.0.0.1:{}", n4.port), "xf4", "b");
    for (i, name) in ["n1", "n2", "n3"].iter().enumerate() {
        put_node(port, name, &proxies[i].addr, tags[i], "a");
    }
    reads(nodes[2].port, "acme", "get notes select title", "\"one\"");
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    for _ in 0..2 {
        let (status, body) = repair(port);
        assert_eq!(status, 200, "{body}");
        assert_eq!(placed(port, "acme"), ("n3".into(), Some("n4".into())));
        assert!(nodes[1].holds("acme"), "{body}");
        assert!(nodes[0].holds("acme"), "{body}");
        // The second repair finds the tenant's copy whole.
        ready(&n4, "xf4");
    }
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    for nd in nodes.iter().chain([&n4]) {
        assert!(!nd.holds("acme"), "a node kept the deleted tenant's rows");
    }
}

/// A move undone -- its target refused the tenant's quota -- whose `DELETE`
/// the target did not take leaves the image there, beside the tenant still
/// on its source: noted under the identity its install answered, and taken
/// back by the repair after.
#[test]
fn a_move_undone_leaves_its_targets_copy_to_be_taken_back() {
    let (n1, n2, n3) = (node("mv1"), node("mv2"), node("mv3"));
    let p3 = Proxy::to(n3.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "mv1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "mv2", "");
    put_node(port, "n3", &p3.addr, "mv3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/acme/quota",
        r#"{"rows":1000}"#,
    );
    assert_eq!(status, 200, "{body}");
    p3.arm("PUT /_admin/tenants/acme/quota ", Act::Refuse, 1);
    p3.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n3"}"#);
    assert_eq!(status, 502, "{body}");
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    assert!(n3.holds("acme"));
    assert_eq!(files_left(port), 1);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n3.holds("acme"), "the repair left the copy");
    reads(n1.port, "acme", "get notes select title", "\"one\"");
}

/// A move whose install went unanswered -- its target still taking the
/// image, slower than the router waited -- notes the file it may leave
/// there under the identity it proposed. While that install is under way
/// the node refuses its name to everything else with a 503 naming its wait:
/// a repair's take-back judges nothing and keeps the note, and a move tried
/// again waits and asks again rather than read a file there. The install
/// lands, that move takes the noted file back and installs its own, and
/// nothing is left. Refused 409, as a file there, the repair forgot the
/// note of a file not yet in place, the move tried again had the reclaim
/// judge the place empty, forgot the note and failed, and the install
/// then put a file there that no router knew of.
#[test]
fn a_move_meeting_an_install_of_its_name_under_way_waits_for_it() {
    let (n1, n2, n3) = (node("iw1"), node("iw2"), node("iw3"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "iw1", "a");
    put_node(port, "n2", &p2.addr, "iw2", "a");
    // Of another zone, so the tenant's replica goes there, and the repair
    // below places none on n2, whose `PUT` the install refuses too.
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "iw3", "b");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n3".into())));
    let install = "PUT /_admin/tenants/acme/file ";
    p2.arm(install, Act::Stall, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 502, "{body}");
    assert_eq!(placed(port, "acme").0, "n1");
    assert_eq!(files_left(port), 1, "the install unanswered was not noted");
    let side = n2.dir.join("acme.fennec.importing");
    until("the install never began on n2", || side.exists());

    // A repair meanwhile: n2 lists no `acme`, and its take-back is refused.
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(reports(&body, "acme", "n2", "being installed"), "{body}");
    assert_eq!(
        files_left(port),
        1,
        "the note went with the install under way"
    );

    // The move again, while the install goes on: it waits and asks again.
    let moved = std::thread::spawn(move || {
        call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#)
    });
    until("the move neither asked again nor ended", || {
        p2.seen(install) >= 3 || moved.is_finished()
    });
    p2.release();
    let (status, body) = moved.join().unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").0, "n2");
    assert_eq!(files_left(port), 0);
    assert!(!n1.holds("acme"));
    assert!(!side.exists(), "the install left its image beside the file");
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A move whose source would not let go of its copy once the move was done
/// -- its `DELETE` refused -- leaves the copy noted under the identity its
/// freeze answered, and the repair after has it taken back: unnoted, it
/// stayed on the source, frozen, for good, unsaid.
#[test]
fn a_moves_source_that_would_not_go_is_taken_back() {
    let (n1, n2, n3) = (node("ms1"), node("ms2"), node("ms3"));
    let p1 = Proxy::to(n1.port);
    let port = router();
    put_node(port, "n1", &p1.addr, "ms1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "ms2", "");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "ms3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    p1.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n3"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""source_removed":false"#), "{body}");
    assert!(n1.holds("acme"));
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n1.holds("acme"), "the repair left the source");
    assert_eq!(placed(port, "acme"), ("n3".into(), Some("n2".into())));
    reads(n3.port, "acme", "get notes select title", "\"one\"");
}

/// A copy a failed attach made, which the try after did not adopt -- a
/// node of another zone than the primary's came free meanwhile, which the
/// rule puts first -- is taken back by that try, in the pass that gives the
/// tenant its replica: noted under the identities of its `PUT` and of the
/// follow that landed unanswered, it carries the second. A repair after
/// names nothing left. Unnoted, it went on following the primary beside
/// the replica the directory names, unsaid.
#[test]
fn a_copy_left_where_the_replica_went_elsewhere_is_taken_back() {
    let (n0, n1, n2) = (node("to0"), node("to1"), node("to2"));
    let p2 = Proxy::to(n2.port);
    p2.arm("/acme/follow", Act::Swallow, 1);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "to1", "a");
    put_node(port, "n2", &p2.addr, "to2", "b");
    put_node(port, "n0", &format!("127.0.0.1:{}", n0.port), "to0", "a");
    let made = std::thread::spawn(move || create_acme(port));
    p2.wait_holding();
    // The zones turn: n0 is the one of another zone than n1's now.
    put_node(port, "n2", &p2.addr, "to2", "a");
    put_node(port, "n0", &format!("127.0.0.1:{}", n0.port), "to0", "b");
    p2.release();
    let body = made.join().unwrap();
    assert!(body.contains("\"unreplicated\":"), "{body}");
    until("acme never got its replica on n0", || {
        placed(port, "acme").1.as_deref() == Some("n0")
    });
    // Recorded, the replica is not the try's end: it goes on to have n2
    // take the copy back, holding the tenant's claim across the call, and
    // a repair meeting the claim leaves the file to the next look. Asked
    // as soon as the replica read, as this test first did, the repair
    // named the copy "not taken back: another operation holds the tenant"
    // -- 6 runs of 200 beside busy loops under three CPUs. The take-back
    // is what must happen.
    until("acme's copy on n2 was never taken back", || {
        files_left(port) == 0
    });
    assert!(!n2.holds("acme"), "the try left the copy");
    reads(n0.port, "acme", "get notes select title", "\"one\"");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert_eq!(files_left(port), 0);
    reads(n0.port, "acme", "get notes select title", "\"one\"");
}

/// A replica detached that its node would not take off -- the move's
/// target in the copy's zone, where a node of another is free -- is noted
/// and reported once the tenant has its replica again: unnoted, the copy
/// went on following beside the replica the directory names, unsaid.
#[test]
fn a_detached_replica_that_stayed_is_reported() {
    let (n1, n2, n3) = (node("dt1"), node("dt2"), node("dt3"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "dt1", "a");
    put_node(port, "n2", &p2.addr, "dt2", "b");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "dt3", "b");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    p2.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n3"}"#);
    assert_eq!(status, 200, "{body}");
    until("acme never got its replica on n1", || {
        placed(port, "acme") == ("n3".into(), Some("n1".into()))
    });
    reads(n1.port, "acme", "get notes select title", "\"one\"");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(
        reports(&body, "acme", "n2", "a replica taken off its record"),
        "{body}"
    );
    assert!(n2.holds("acme"), "the repair took the copy off");
}

/// A file of the name a repair's look finds on a node, no row naming it
/// by an identity -- here one put there by hand, on the node of another
/// zone the rule puts first -- is noted and never written over: the
/// replica goes on the other node in the same repair, the file reported
/// with its row where it was. Found by the attach, it was followed, the
/// primary's image taking its place, and noted only where that failed.
#[test]
fn a_file_a_repair_found_is_reported_never_followed() {
    let (n1, n2, n3) = (node("fd1"), node("fd2"), node("fd3"));
    let p2 = Proxy::to(n2.port);
    let port = router();
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "fd1", "a");
    create_acme(port);
    made_by_hand(n2.port, "fd2", "acme");
    put_node(port, "n2", &p2.addr, "fd2", "b");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "fd3", "a");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n3"), "{body}");
    assert!(
        reports(&body, "acme", "n2", "a copy a repair found there"),
        "{body}"
    );
    assert_eq!(p2.seen("PUT /_admin/tenants/acme "), 0);
    assert_eq!(p2.seen("/acme/follow"), 0);
    reads(n2.port, "acme", "get notes select title", "\"by hand\"");
}

/// A tenant failed over, given its replica while its old primary -- the
/// node the failover took it off -- did not answer the repair's look,
/// leaves that node's file noted rather than unnoted, and the repair after,
/// the node answering, reports it with its rows in place. Answering the
/// look, the node would have kept the replica, its file made to follow.
#[test]
fn an_old_primary_silent_at_the_look_is_reported() {
    let (n1, n2, n3) = (node("op1"), node("op2"), node("op3"));
    let p1 = Proxy::to(n1.port);
    let port = router();
    put_node(port, "n1", &p1.addr, "op1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "op2", "");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "op3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme"), ("n2".into(), None));
    p1.arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").1.as_deref(), Some("n3"), "{body}");
    p1.disarm("GET /_admin/tenants HTTP");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(
        reports(&body, "acme", "n1", "the tenant's old primary"),
        "{body}"
    );
    reads(n1.port, "acme", "get notes select title", "\"one\"");
}

/// A file left on a node that does not answer the repair's look is
/// reported, said so, and fails no repair: only a tenant without its
/// replica answers 502. Its node silent, the look cannot say it is gone,
/// and it is not forgotten.
#[test]
fn a_file_left_on_a_silent_node_fails_no_repair() {
    let n1 = node("st1");
    let p1 = Proxy::to(n1.port);
    let port = router();
    put_node(port, "n1", &p1.addr, "st1", "");
    p1.arm("GET /_admin/tenants HTTP", Act::Refuse, usize::MAX);
    create_taken_back(
        port,
        &p1,
        "acme",
        "/acme/schema",
        "DELETE /_admin/tenants/acme ",
    );
    delete_by_hand(n1.port, "st1", "acme");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(
        reports(&body, "acme", "n1", "did not answer this repair's look"),
        "{body}"
    );
    assert_eq!(files_left(port), 1);
    p1.disarm("GET /_admin/tenants HTTP");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
}

/// The review's first loss: a move undone, its `DELETE` refused, noted the
/// target's copy; the tenant was moved back onto that node later and its
/// copy elsewhere deleted, so the node held the tenant's one file; and a
/// standby router promoted behind its primary -- its directory taken as
/// the copy was noted, the tenant still on its first node there -- took
/// that file back, the node finding it exactly as the router had left it,
/// lineage and change. Judged by identity now: the move back has the node
/// take its copy there back, the file the router left, and install the
/// image as a file of another; the standby's repair names the one it noted,
/// the node refuses it, and the file stays reported for an operator, the
/// tenant standing with its rows.
#[test]
fn a_tenant_moved_back_where_its_copy_was_noted_stays() {
    let (n1, n2, n3) = (node("mb1"), node("mb2"), node("mb3"));
    let p2 = Proxy::to(n2.port);
    let scratch = std::env::temp_dir().join(format!("fennec-retries-mb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let (primary, standby) = (scratch.join("r1.fennec"), scratch.join("r2.fennec"));
    let (r1, _) = router_over(Directory::open(&primary).unwrap(), true);
    put_node(r1, "n1", &format!("127.0.0.1:{}", n1.port), "mb1", "");
    put_node(r1, "n3", &format!("127.0.0.1:{}", n3.port), "mb3", "");
    create_acme(r1);
    assert_eq!(placed(r1, "acme"), ("n1".into(), Some("n3".into())));
    put_node(r1, "n2", &p2.addr, "mb2", "");
    let (status, body) = call(r1, "PUT", "/_shard/tenants/acme/quota", r#"{"rows":1000}"#);
    assert_eq!(status, 200, "{body}");
    // The move to n2 undone, its copy there left.
    p2.arm("PUT /_admin/tenants/acme/quota ", Act::Refuse, 1);
    p2.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(r1, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 502, "{body}");
    assert!(n2.holds("acme"));
    // The standby's directory, as it stood then.
    std::fs::copy(&primary, &standby).unwrap();
    // Moved back onto n2: its copy there taken back by its node, the file
    // the router left, never a `DELETE`; the image installed; n1's deleted.
    let (status, body) = call(r1, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 200, "{body}");
    assert_eq!(p2.seen("/acme/reclaim"), 1);
    assert_eq!(p2.seen("DELETE /_admin/tenants/acme "), 1);
    assert!(!n1.holds("acme"));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // The standby promoted: acme on n1 there, its copy on n2 noted as left.
    // Its repair names the identity it noted; n2 holds another file there.
    let (r2, _) = router_over(Directory::open(&standby).unwrap(), true);
    let (status, body) = repair(r2);
    assert_eq!(status, 200, "{body}");
    assert_eq!(p2.seen("/acme/reclaim"), 2, "the standby never asked");
    assert!(reports(&body, "acme", "n2", "a move undone"), "{body}");
    assert!(
        reports(&body, "acme", "n2", "holds another file there now"),
        "{body}"
    );
    assert!(
        n2.holds("acme"),
        "the standby took the tenant's one file off"
    );
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // Noted again with nothing to name: the next repair asks nothing.
    let (status, body) = repair(r2);
    assert_eq!(status, 200, "{body}");
    assert_eq!(p2.seen("/acme/reclaim"), 2);
    // The primary's own look finds the tenant there, and forgets its note.
    let (status, body) = repair(r1);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    let _ = std::fs::remove_dir_all(&scratch);
}

/// The review's attach: a file an attach's `PUT` found (409) that no row
/// notes was made to follow as found. A standby router promoted behind its
/// primary -- its directory taken while the tenant stood on n1 alone --
/// moved the tenant off the copy the primary's own move had left on n1,
/// and gave it its replica on n2, of another zone, where the primary had
/// moved it and written since: the follow had the live primary take the
/// image of the stale one, its write lost. Judged as a move's target is
/// now: the file is kept, noted for an operator, never followed.
#[test]
fn an_attach_keeps_a_live_primary_it_did_not_leave() {
    let (n1, n2, n3) = (node("la1"), node("la2"), node("la3"));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    let scratch = std::env::temp_dir().join(format!("fennec-retries-la-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let (primary, standby) = (scratch.join("r1.fennec"), scratch.join("r2.fennec"));
    let (r1, _) = router_over(Directory::open(&primary).unwrap(), false);
    put_node(r1, "n1", &p1.addr, "la1", "a");
    put_node(r1, "n2", &p2.addr, "la2", "b");
    put_node(r1, "n3", &format!("127.0.0.1:{}", n3.port), "la3", "a");
    create_acme(r1);
    assert_eq!(placed(r1, "acme"), ("n1".into(), None));
    // The standby's directory, as it stood then.
    std::fs::copy(&primary, &standby).unwrap();
    // The primary moves it to n2, its source on n1 staying, and writes.
    p1.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(r1, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(n1.holds("acme"));
    let (status, body) = query(r1, "/t/acme/query", r#"put notes {title: "two"}"#);
    assert_eq!(status, 200, "{body}");
    // The standby promoted, acme on n1 there: moved to n3, its replica
    // goes on n2, of another zone than n3's.
    let (r2, _) = router_over(Directory::open(&standby).unwrap(), true);
    let (status, body) = call(r2, "POST", "/_shard/tenants/acme/move", r#"{"to":"n3"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(p2.seen("PUT /_admin/tenants/acme ") >= 1, "no attach on n2");
    assert_eq!(
        p2.seen("/acme/follow"),
        0,
        "n2's live primary was followed over"
    );
    let (status, body) = query(n2.port, "/t/acme/query", r#"put notes {title: "three"}"#);
    assert_eq!(status, 200, "n2's primary takes no write: {body}");
    reads(n2.port, "acme", "get notes select title", "\"two\"");
    assert!(files_left(r2) >= 1, "the file was not noted");
    let (_, body) = repair(r2);
    assert!(
        reports(&body, "acme", "n2", "found there by an attach"),
        "{body}"
    );
    assert_eq!(p2.seen("/acme/follow"), 0);
    reads(n2.port, "acme", "get notes select title", "\"three\"");
    let _ = std::fs::remove_dir_all(&scratch);
}

/// A node without `--replication-token`, whose files have no lineage.
fn plain_node(tag: &str) -> Node {
    let dir = std::env::temp_dir().join(format!("fennec-retries-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        sync_on_write: true,
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, dir, tenants }
}

/// The review's second loss, on nodes without `--replication-token`, where
/// every lineage is none: a move's source noted as left, the tenant then
/// deleted, its name made again on that node with one row -- by hand here,
/// so the directory places it nowhere -- was taken back as a file of no
/// write, the row of a tenant made since lost. An identity needs no
/// lineage: the file made again carries its own, the repair's take-back
/// naming the source's is refused, and the file is reported and kept. The
/// delete asks for the source first, which n1 refuses here.
#[test]
fn a_tenant_made_again_where_a_file_of_no_lineage_was_noted_stays() {
    let (n1, n2) = (plain_node("pl1"), plain_node("pl2"));
    let p1 = Proxy::to(n1.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "pl1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "pl2", "");
    create_acme(port);
    p1.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""source_removed":false"#), "{body}");
    p1.arm("/acme/reclaim ", Act::Refuse, 1);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert!(n1.holds("acme"));
    made_by_hand(n1.port, "pl1", "acme");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert_eq!(p1.seen("/acme/reclaim"), 2, "the repair never asked");
    let why = "a deleted tenant's file that stayed";
    assert!(reports(&body, "acme", "n1", why), "{body}");
    assert!(
        reports(&body, "acme", "n1", "holds another file there now"),
        "{body}"
    );
    reads(n1.port, "acme", "get notes select title", "\"by hand\"");
    assert_eq!(files_left(port), 1);
}

/// On nodes without `--replication-token` a file left is taken back all
/// the same: its identity is the node's, no lineage needed. A move's
/// source that would not go is noted under what its freeze answered, and
/// the repair after has it taken back, the count dropping.
#[test]
fn a_file_of_no_lineage_left_is_taken_back() {
    let (n1, n2) = (plain_node("pt1"), plain_node("pt2"));
    let p1 = Proxy::to(n1.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "pt1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "pt2", "");
    create_acme(port);
    p1.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "POST", "/_shard/tenants/acme/move", r#"{"to":"n2"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""source_removed":false"#), "{body}");
    assert!(n1.holds("acme"));
    assert_eq!(files_left(port), 1);
    // Asked by hand, the repair runs whole, as on main: acme's replica
    // refused by nodes that replicate nothing (502), which fails no file.
    let (_, body) = repair(port);
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert!(!n1.holds("acme"), "the repair left the source");
    assert_eq!(files_left(port), 0);
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A node from before identities names none in its answers, and has none
/// of its files taken back: here a proxy drops every `instance` a node
/// answers with and every one the router proposes, as such a node does,
/// and answers a reclaim as such a node does, 404. A create taken back is
/// noted with no identity, reported, and asked of no node. A create whose
/// `PUT` went unanswered is noted under the identity proposed -- the router
/// cannot know what answered it -- and its reclaim met with the 404 keeps
/// the file, no `DELETE` sent in its place. Both stay for an operator.
#[test]
fn a_node_from_before_identities_has_no_file_taken_back() {
    let n1 = node("nb1");
    let p1 = Proxy::to(n1.port);
    p1.before_identities();
    let port = router();
    put_node(port, "n1", &p1.addr, "nb1", "");
    create_taken_back(
        port,
        &p1,
        "acme",
        "/acme/schema",
        "DELETE /_admin/tenants/acme ",
    );
    assert!(n1.holds("acme"));
    p1.release();
    p1.arm("PUT /_admin/tenants/beta ", Act::Swallow, 1);
    let (status, body) = call(port, "PUT", "/_shard/tenants/beta", r#"{"node":"n1"}"#);
    assert_eq!(status, 502, "{body}");
    assert!(n1.holds("beta"));
    assert_eq!(files_left(port), 2);
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(
        reports(
            &body,
            "acme",
            "n1",
            "a create taken back, its schema not applied"
        ),
        "{body}"
    );
    assert!(reports(&body, "beta", "n1", "answered 404"), "{body}");
    assert_eq!(
        p1.seen("/acme/reclaim"),
        0,
        "a file of no identity was named"
    );
    assert_eq!(p1.seen("/beta/reclaim"), 1);
    assert_eq!(p1.seen("DELETE /_admin/tenants/beta "), 0);
    assert!(n1.holds("acme"), "the repair took acme's file off");
    assert!(n1.holds("beta"), "the repair took beta's file off");
    assert_eq!(files_left(port), 2);
}

/// A router without `--replicas` places no replica unasked: a file a
/// create taken back left schedules no repair, and `aaa`, a tenant in no
/// pair with no copy, stays as it is. Where a file left had a repair run
/// to take it off, that repair gave every such tenant a replica, 2 s after.
#[test]
fn a_router_without_replicas_places_none_unasked() {
    let (n1, n2) = (node("nr1"), node("nr2"));
    let p1 = Proxy::to(n1.port);
    let (port, router) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "nr1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "nr2", "");
    create_on(port, "aaa", "n1");
    create_taken_back(
        port,
        &p1,
        "bbb",
        "/bbb/schema",
        "DELETE /_admin/tenants/bbb ",
    );
    assert_eq!(files_left(port), 1);
    assert!(!router.repair_due(), "a file left scheduled a repair");
    assert_eq!(placed(port, "aaa").1, None);
    assert!(!n2.holds("aaa"), "aaa was given a replica unasked");
    assert!(n1.holds("bbb"));
}

/// Pairs alone, no `--replicas`: a file a create taken back left on a node
/// in no pair is noted, counted and kept, schedules no repair, and its
/// tenant, made again on another node in no pair, is given no replica, nor
/// is the pair's tenant touched.
#[test]
fn pairs_alone_note_files_and_place_no_replica() {
    let n1 = node("pa1");
    let n2 = node_of("pa2", Some(n1.port));
    let (n3, n4) = (node("pa3"), node("pa4"));
    let p4 = Proxy::to(n4.port);
    let (port, router) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "pa1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "pa2", "");
    let body = format!(
        r#"{{"addr":"127.0.0.1:{}","token":"adm-pa1","region":"eu","standby":"n2"}}"#,
        n1.port
    );
    let (status, body) = call(port, "PUT", "/_shard/nodes/n1", &body);
    assert!(status == 200 || status == 201, "{body}");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "pa3", "");
    put_node(port, "n4", &p4.addr, "pa4", "");
    create_on(port, "ddd", "n1");
    reads(n2.port, "ddd", "get notes select title", "\"one\"");
    // `ccc` taken back off n4, then made on n3: no copy, by design.
    p4.arm("/ccc/schema", Act::Refuse, 1);
    p4.arm("DELETE /_admin/tenants/ccc ", Act::Refuse, 1);
    let (status, body) = call(
        port,
        "PUT",
        "/_shard/tenants/ccc",
        r#"{"node":"n4","schema":"create collection notes (title text)"}"#,
    );
    assert_eq!(status, 503, "{body}");
    create_on(port, "ccc", "n3");
    assert_eq!(files_left(port), 1);
    assert!(!router.repair_due(), "a file left scheduled a repair");
    assert_eq!(placed(port, "ccc").1, None);
    assert!(n4.holds("ccc"));
    for nd in [&n1, &n2] {
        assert!(!nd.holds("ccc"));
    }
    assert!(n2.holds("ddd"));
}

/// A paired node's tenant deleted, its standby refusing the `DELETE` of its
/// copy, leaves that copy noted and reported: unnoted, it stayed on the
/// standby for good, unsaid.
#[test]
fn a_deleted_tenants_standby_copy_that_stayed_is_reported() {
    let n1 = node("ds1");
    let n2 = node_of("ds2", Some(n1.port));
    let p2 = Proxy::to(n2.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &format!("127.0.0.1:{}", n1.port), "ds1", "");
    put_node(port, "n2", &p2.addr, "ds2", "");
    let body = format!(
        r#"{{"addr":"127.0.0.1:{}","token":"adm-ds1","region":"eu","standby":"n2"}}"#,
        n1.port
    );
    let (status, body) = call(port, "PUT", "/_shard/nodes/n1", &body);
    assert!(status == 200 || status == 201, "{body}");
    create_on(port, "acme", "n1");
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    p2.arm("DELETE /_admin/tenants/acme ", Act::Refuse, 1);
    let (status, body) = call(port, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(
        reports(
            &body,
            "acme",
            "n2",
            "a deleted tenant's standby copy that stayed"
        ),
        "{body}"
    );
    assert!(n2.holds("acme"), "the repair took the copy off");
}

/// Whether `acme`'s file on `nd` is frozen.
fn frozen(nd: &Node) -> bool {
    nd.tenants.get("acme").is_ok_and(|t| t.is_frozen())
}

/// `acme` asked to move to `to`: the status and the answer.
fn move_acme(port: u16, to: &str) -> (u16, String) {
    let body = format!(r#"{{"to":"{to}"}}"#);
    call(port, "POST", "/_shard/tenants/acme/move", &body)
}

/// A write to `acme` through the router at `port`.
fn write_acme(port: u16, title: &str) -> (u16, String) {
    let sql = format!(r#"put notes {{title: "{title}"}}"#);
    query(port, "/t/acme/query", &sql)
}

/// A node's admin call by an operator's hand, its bodies bytes: the status
/// and the answer's.
fn by_hand(port: u16, method: &str, target: &str, tag: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer adm-{tag}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(&[head.as_bytes(), body].concat()).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let status = std::str::from_utf8(&out[9..12]).unwrap().parse().unwrap();
    (status, out.split_off(end))
}

/// Waits until `acme` takes the write of `title` through the router at
/// `port`, which nobody asks anything of its moves.
fn until_written(port: u16, title: &str) {
    let mut last = String::new();
    until("acme took no write again", || {
        let (status, body) = write_acme(port, title);
        if last != body {
            eprintln!("a write of {title}: {status} {body}");
            last = body;
        }
        status == 200
    });
}

/// A move that failed as its source was cut off, its thaw never heard: the
/// source stays frozen, and the router thaws it once it answers, with
/// nobody asking. The directory said the tenant was active there, and its
/// node answered every write 503, for good. The replica the move took off
/// its target first is given again.
#[test]
fn a_source_that_never_heard_its_thaw_is_thawed_as_it_answers() {
    let (n1, n2) = (node("th1"), node("th2"));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    let port = router();
    put_node(port, "n1", &p1.addr, "th1", "");
    put_node(port, "n2", &p2.addr, "th2", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    p2.arm("PUT /_admin/tenants/acme/file ", Act::Refuse, 1);
    p1.arm("/acme/thaw ", Act::Cut, usize::MAX);
    let (status, body) = move_acme(port, "n2");
    assert_eq!(status, 502, "{body}");
    assert!(frozen(&n1));
    assert_eq!(write_acme(port, "refused").0, 503);
    p1.disarm("/acme/thaw ");
    until_written(port, "two");
    assert!(!frozen(&n1));
    let (_, shown) = call(port, "GET", "/_shard/tenants/acme", "");
    assert!(shown.contains(r#""state":"active""#), "{shown}");
    until("acme was given no replica again", || {
        placed(port, "acme") == ("n1".into(), Some("n2".into()))
    });
    reads(n2.port, "acme", "get notes select title", "\"two\"");
    assert_eq!(files_left(port), 0);
}

/// A move whose freeze its source answered nothing to, delivered once the
/// move was undone -- a connection sends its bytes again for minutes to a
/// node cut off, closed at the router or not -- freezes nothing: the thaw
/// named the move. Landing after it, it froze the tenant with no move under
/// way, and no router knew.
#[test]
fn a_freeze_landing_after_its_moves_thaw_freezes_nothing() {
    let (n1, n2) = (node("fz1"), node("fz2"));
    let p1 = Proxy::to(n1.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "fz1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "fz2", "");
    create_acme(port);
    p1.arm("/acme/freeze ", Act::Late, 1);
    let (status, body) = move_acme(port, "n2");
    assert_eq!(status, 502, "{body}");
    assert_eq!(write_acme(port, "two").0, 200);
    let answered = p1.late();
    assert!(!frozen(&n1), "the late freeze landed: {answered}");
    assert_eq!(write_acme(port, "three").0, 200);
    assert!(answered.contains(" 409 "), "{answered}");
    // The next move of it is another, which freezes its source as ever.
    let (status, body) = move_acme(port, "n2");
    assert_eq!(status, 200, "{body}");
    reads(n2.port, "acme", "get notes select title", "\"three\"");
}

/// The source of a move, or of an export, that failed as its node was
/// started again is thawed as the node answers: its router, up for longer
/// than a minute, asks each second for a while; and so does one started with
/// such a move left. The source took writes from the moment its node was back
/// while a restart ended a freeze, and kept over it, a freeze held them for
/// as long as the router waited between two looks.
#[test]
fn a_source_whose_node_is_back_is_thawed_in_seconds() {
    for (tag, left_by) in [("bk", "move"), ("bx", "export"), ("bs", "a router stopped")] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
        let dir = Directory::in_memory();
        let db = Arc::clone(dir.db());
        let (mut port, router) = router_over(dir, false);
        put_node(port, "n1", &p1.addr, &t1, "");
        put_node(port, "n2", &p2.addr, &t2, "");
        create_acme(port);
        // Its looks are ten seconds apart until something is left.
        router.settle_looks();
        // Its own thaw, and the first five asked after it.
        p1.arm("/acme/thaw ", Act::Cut, 6);
        let started = Instant::now();
        if left_by == "export" {
            p1.arm("GET /_admin/tenants/acme/file ", Act::Refuse, 1);
            let answer = asked_across(port, "export");
            assert!(answer.contains(" 502 "), "{answer}");
        } else if left_by == "move" {
            p2.arm("PUT /_admin/tenants/acme/file ", Act::Refuse, 1);
            let (status, body) = move_acme(port, "n2");
            assert_eq!(status, 502, "{body}");
        } else {
            router.stop_moves_at("frozen");
            assert_eq!(move_acme(port, "n2").0, 500);
            port = router_over(Directory::load(db).unwrap(), false).0;
        }
        assert!(frozen(&n1), "{tag}");
        until_written(port, "two");
        assert_eq!(p1.seen("/acme/thaw "), 7, "{tag}");
        // Four looks ten seconds apart at the least before it.
        let took = started.elapsed();
        assert!(took < Duration::from_secs(30), "{tag}: {took:?}");
    }
}

/// The looks at the moves left go on while the checks of the read replicas
/// wait for a node that says nothing: a move is undone as its source's node
/// answers. On one thread, a look waited out every such node before it, and
/// the source of a move an operator is to judge, its older node started
/// again, took writes for 19.8 s where ten were promised.
#[test]
fn a_look_at_the_moves_waits_for_no_read_replicas_node() {
    let (n1, n2, n3) = (node("lw1"), node("lw2"), node("lw3"));
    let p3 = Proxy::to(n3.port);
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (before, stopped) = router_over(dir, false);
    let at = |n: &Node| format!("127.0.0.1:{}", n.port);
    put_node(before, "n1", &at(&n1), "lw1", "");
    put_node(before, "n2", &at(&n2), "lw2", "");
    create_acme(before);
    stopped.stop_moves_at("frozen");
    assert_eq!(move_acme(before, "n2").0, 500);
    let mut dir = Directory::load(db).unwrap();
    let mut n = dir.node("n1").unwrap().clone();
    // Down until the check waits.
    n.addr = "127.0.0.1:1".into();
    dir.set_node("n1", n.clone()).unwrap();
    n.addr = p3.addr.clone();
    n.token = "adm-lw3".into();
    n.region = "us".into();
    dir.set_node("n3", n).unwrap();
    dir.set_reader("acme", "n3", "http://127.0.0.1:1", None, true)
        .unwrap();
    p3.arm("GET /_admin/tenants ", Act::Hold, usize::MAX);
    let cfg = Config {
        reader_timeout: Duration::from_secs(600),
        ..Config::default()
    };
    let (after, _) = router_with(dir, cfg);
    p3.wait_holding();
    put_node(after, "n1", &at(&n1), "lw1", "");
    until_written(after, "two");
    p3.release();
}

/// What the global router asks of a region's to move `acme` across regions
/// -- its export, or its thaw: the answer's status line.
fn asked_across(port: u16, what: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(WITHIN)).unwrap();
    write!(
        s,
        "POST /_shard/tenants/acme/{what} HTTP/1.1\r\nHost: localhost\r\nFennec-Global: 1\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let out = String::from_utf8_lossy(&out);
    out.lines().next().unwrap_or("").to_string()
}

/// An export for a move across regions that failed as its source was cut
/// off, its thaw never heard: the router that froze the source thaws it once
/// it answers, with nobody asking -- the global router, told of the refusal,
/// keeps no note of the move. The directory said the tenant was active, and
/// its node answered every write 503, for good. An export that succeeded
/// leaves its source frozen for that move to thaw, as before.
#[test]
fn an_export_that_failed_has_its_source_thawed_as_it_answers() {
    let n1 = node("xt1");
    let p1 = Proxy::to(n1.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "xt1", "");
    create_acme(port);
    p1.arm("GET /_admin/tenants/acme/file ", Act::Refuse, 1);
    p1.arm("/acme/thaw ", Act::Cut, usize::MAX);
    let answer = asked_across(port, "export");
    assert!(answer.contains(" 502 "), "{answer}");
    assert!(frozen(&n1));
    assert_eq!(write_acme(port, "refused").0, 503);
    p1.disarm("/acme/thaw ");
    until_written(port, "two");
    let (_, shown) = call(port, "GET", "/_shard/tenants/acme", "");
    assert!(shown.contains(r#""state":"active""#), "{shown}");

    let answer = asked_across(port, "export");
    assert!(answer.contains(" 200 "), "{answer}");
    let (status, body) = repair(port);
    assert_eq!(status, 200, "{body}");
    assert!(frozen(&n1), "thawed under its move");
    let answer = asked_across(port, "thaw");
    assert!(answer.contains(" 200 "), "{answer}");
    assert_eq!(write_acme(port, "three").0, 200);
}

/// An export whose freeze its source answered nothing to, delivered once
/// the export was undone, freezes nothing, as a move's does: the thaw named
/// it. Landing after it, it froze the tenant for good.
#[test]
fn an_exports_freeze_landing_after_its_thaw_freezes_nothing() {
    let n1 = node("xz1");
    let p1 = Proxy::to(n1.port);
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "xz1", "");
    create_acme(port);
    p1.arm("/acme/freeze ", Act::Late, 1);
    let answer = asked_across(port, "export");
    assert!(answer.contains(" 502 "), "{answer}");
    let answered = p1.late();
    assert!(!frozen(&n1), "the late freeze landed: {answered}");
    assert_eq!(write_acme(port, "two").0, 200);
}

/// An export of a tenant whose move across regions landed is refused, its
/// source left frozen for that move's finish, which goes forward: failing,
/// it thawed the source, whose writes the finish then lost.
#[test]
fn an_export_beside_a_move_that_landed_thaws_nothing() {
    let n1 = node("xn1");
    let p1 = Proxy::to(n1.port);
    let mut dir = Directory::in_memory();
    let noted = fennec_shard::directory::Move {
        tenant: "acme".into(),
        source: "eu".into(),
        region: "us".into(),
        ..Default::default()
    };
    dir.note_move(&noted).unwrap();
    dir.move_landed("acme", &Default::default()).unwrap();
    let (port, _) = router_over(dir, false);
    put_node(port, "n1", &p1.addr, "xn1", "");
    create_acme(port);
    n1.tenants.freeze("acme").unwrap();
    p1.arm("GET /_admin/tenants/acme/file ", Act::Refuse, 1);
    let answer = asked_across(port, "export");
    assert!(frozen(&n1), "{answer}");
    assert!(answer.contains(" 409 "), "{answer}");
}

/// A mark an export that failed left, met by a router beside a move of the
/// tenant that landed since -- a standby promoted before the mark's end
/// reached it -- thaws nothing: the source stands frozen for that move's
/// finish, and a node from before a freeze's name thaws it whoever froze it.
/// Thawed, it took writes the finish then dropped with it.
#[test]
fn a_failed_exports_mark_beside_a_move_that_landed_thaws_nothing() {
    let n1 = node("xm1");
    let p1 = Proxy::to(n1.port);
    p1.before_identities();
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (before, _) = router_over(dir, false);
    put_node(before, "n1", &p1.addr, "xm1", "");
    create_acme(before);
    n1.tenants.freeze("acme").unwrap();
    let mut dir = Directory::load(db).unwrap();
    dir.place_moving("acme", "n1", 0xe1, None).unwrap();
    let noted = fennec_shard::directory::Move {
        tenant: "acme".into(),
        source: "eu".into(),
        region: "us".into(),
        ..Default::default()
    };
    dir.note_move(&noted).unwrap();
    dir.move_landed("acme", &Default::default()).unwrap();
    let (after, _) = router_over(dir, false);
    let (_, body) = repair(after);
    assert!(frozen(&n1), "{body}");
    let why = "a move of it to another region landed";
    assert!(body.contains(why), "{body}");
}

/// A source cut off as its move failed, failed over, and back: its file,
/// frozen since, follows the tenant's new primary as any old primary's
/// does, by the identity the router recorded for it. Refused as frozen, a
/// move under way that no router was making, every repair met the same 409
/// and the tenant had no replica until an operator came.
#[test]
fn a_source_left_frozen_and_failed_over_is_its_tenants_replica_again() {
    let (n1, n2, n3) = (node("ff1"), node("ff2"), node("ff3"));
    let (p1, p3) = (Proxy::to(n1.port), Proxy::to(n3.port));
    let port = router();
    put_node(port, "n1", &p1.addr, "ff1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "ff2", "");
    put_node(port, "n3", &p3.addr, "ff3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // The third node holds a file of it, no place for its replica.
    n3.tenants.create("acme").unwrap();
    p1.arm("/acme/thaw ", Act::Cut, usize::MAX);
    let (status, body) = move_acme(port, "n3");
    assert_eq!(status, 409, "{body}");
    assert!(frozen(&n1));
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    // The move's own, and those of the looks a router takes at it each second
    // till the failover, which waits for one that is under way.
    let thawed = p1.seen("/acme/thaw ");
    assert!(thawed >= 1);
    assert_eq!(placed(port, "acme"), ("n2".into(), None));
    assert_eq!(write_acme(port, "two").0, 200);
    p1.disarm("/acme/thaw ");
    let (_, body) = repair(port);
    assert_eq!(
        placed(port, "acme"),
        ("n2".into(), Some("n1".into())),
        "{body}"
    );
    reads(n1.port, "acme", "get notes select title", "\"two\"");
    assert_eq!(
        p1.seen("/acme/thaw "),
        thawed,
        "thawed where it is not placed"
    );
}

/// That source's node failed over by hand as one of the router's own looks
/// at the move holds the tenant, one a second for a minute after the move
/// failed: the failover waits for the look and is done. Refused as beside
/// another operation, it answered 502 with the tenant left where it was, to
/// whoever asked in those milliseconds.
#[test]
fn a_failover_by_hand_waits_for_the_look_holding_its_tenant() {
    let (n1, n2, n3) = (node("lh1"), node("lh2"), node("lh3"));
    let p1 = Proxy::to(n1.port);
    let (port, router) = router_over(Directory::in_memory(), true);
    put_node(port, "n1", &p1.addr, "lh1", "");
    put_node(port, "n2", &format!("127.0.0.1:{}", n2.port), "lh2", "");
    put_node(port, "n3", &format!("127.0.0.1:{}", n3.port), "lh3", "");
    create_acme(port);
    assert_eq!(placed(port, "acme"), ("n1".into(), Some("n2".into())));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    n3.tenants.create("acme").unwrap();
    // The move's own thaw is cut, and the next look's stands in the proxy.
    p1.arm("/acme/thaw ", Act::Cut, 1);
    p1.arm("/acme/thaw ", Act::Hold, usize::MAX);
    let (status, body) = move_acme(port, "n3");
    assert_eq!(status, 409, "{body}");
    p1.wait_holding();
    let asked = std::thread::spawn(move || call(port, "POST", "/_shard/nodes/n1/failover", ""));
    until("the failover did not wait for the look", || {
        assert!(!asked.is_finished(), "answered beside the look");
        router.claims_waiting() == 1
    });
    p1.release();
    let (status, body) = asked.join().unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").0, "n2");
    assert_eq!(write_acme(port, "two").0, 200);
}

/// `name`, at `addr`, recorded with the standby `with`: the answer.
fn pair(port: u16, name: &str, addr: &str, tag: &str, with: &str) -> String {
    let body =
        format!(r#"{{"addr":"{addr}","token":"adm-{tag}","region":"eu","standby":"{with}"}}"#);
    let (status, body) = call(port, "PUT", &format!("/_shard/nodes/{name}"), &body);
    assert!(status == 200 || status == 201, "{body}");
    body
}

/// So in a node pair: the source, failed over to its node's standby and back
/// as the standby of that one, follows its tenant's new primary, and does
/// again as the pair is recorded again, the follow having given its file
/// another identity. Named by none, its node refused the follow as frozen,
/// the pair said the tenant had no replica, and the next failover had
/// nothing to promote: the tenant was down with both its files there.
#[test]
fn a_pairs_source_left_frozen_and_failed_over_is_its_standbys_copy_again() {
    let n1 = node("pf1");
    let (n2, n3) = (node_of("pf2", Some(n1.port)), node("pf3"));
    let p1 = Proxy::to(n1.port);
    let at = |n: &Node| format!("127.0.0.1:{}", n.port);
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (port, _) = router_over(dir, false);
    put_node(port, "n1", &p1.addr, "pf1", "");
    put_node(port, "n2", &at(&n2), "pf2", "");
    put_node(port, "n3", &at(&n3), "pf3", "");
    pair(port, "n1", &p1.addr, "pf1", "n2");
    create_acme(port);
    reads(n2.port, "acme", "get notes select title", "\"one\"");
    // The target holds a file of it, and the source never hears its thaw.
    n3.tenants.create("acme").unwrap();
    p1.arm("/acme/thaw ", Act::Cut, usize::MAX);
    let (status, body) = move_acme(port, "n3");
    assert_eq!(status, 409, "{body}");
    assert!(frozen(&n1));
    let (status, body) = call(port, "POST", "/_shard/nodes/n1/failover", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(write_acme(port, "two").0, 200);

    let back = killed_to_follow(&n1, "pf1", Some(n2.port));
    put_node(port, "n1", &at(&back), "pf1", "");
    for time in ["as it is back", "recorded again"] {
        let said = pair(port, "n2", &at(&n2), "pf2", "n1");
        assert!(said.contains(r#""unreplicated":[]"#), "{time}: {said}");
        reads(back.port, "acme", "get notes select title", "\"two\"");
        let recorded = Directory::load(Arc::clone(&db)).unwrap();
        let named = recorded.placed_instance("acme", "n1");
        assert_eq!(named, back.tenants.instance("acme"), "{time}");
    }
    let (status, body) = call(port, "POST", "/_shard/nodes/n2/failover", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(write_acme(port, "three").0, 200);
    reads(back.port, "acme", "get notes select title", "\"three\"");
}

/// A pair recorded where the directory names the standby's copy by another
/// identity than its file has, as a router of 1.0.0-rc.1 leaves it, which
/// recorded none of the follow it had a node back from a failover take: the
/// copy follows as it is found, and is named by what it has from then on.
/// Refused as another file, the tenant had no replica once its router was
/// upgraded.
#[test]
fn a_copy_an_older_router_misnamed_follows_as_its_pair_is_recorded() {
    let n1 = node("pm1");
    let n2 = node_of("pm2", Some(n1.port));
    let at = |n: &Node| format!("127.0.0.1:{}", n.port);
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (before, _) = router_over(dir, false);
    put_node(before, "n1", &at(&n1), "pm1", "");
    put_node(before, "n2", &at(&n2), "pm2", "");
    create_acme(before);
    pair(before, "n1", &at(&n1), "pm1", "n2");
    let mut dir = Directory::load(Arc::clone(&db)).unwrap();
    dir.note_placed("acme", "n2", Some(7), None).unwrap();
    let (after, _) = router_over(dir, false);
    let said = pair(after, "n1", &at(&n1), "pm1", "n2");
    assert!(said.contains(r#""unreplicated":[]"#), "{said}");
    let named = Directory::load(db).unwrap().placed_instance("acme", "n2");
    assert!(named.is_some());
    assert_eq!(named, n2.tenants.instance("acme"));
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A router stopped in the middle of a move inside its directory -- its
/// source frozen, its image installed or not -- and started again: the
/// router started undoes the move at its start, with nobody asking. The
/// source takes writes, the target's image is gone, and the same move goes.
/// Left to an operator, who was told to move the tenant again, that move
/// met the image the first one left, unnoted, and failed.
#[test]
fn a_move_its_router_stopped_in_is_undone_by_the_router_started_after() {
    let (n1, n2) = (node("sm1"), node("sm2"));
    for (step, title) in [("frozen", "two"), ("installed", "three")] {
        let dir = Directory::in_memory();
        let db = Arc::clone(dir.db());
        let (before, stopped) = router_over(dir, false);
        put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), "sm1", "");
        put_node(before, "n2", &format!("127.0.0.1:{}", n2.port), "sm2", "");
        create_acme(before);
        stopped.stop_moves_at(step);
        let (status, body) = move_acme(before, "n2");
        assert_eq!(status, 500, "{body}");
        assert!(body.contains(&format!("after `{step}`")), "{body}");
        assert!(frozen(&n1), "{step}");
        assert_eq!(n2.holds("acme"), step == "installed");

        let (after, router) = router_over(Directory::load(db).unwrap(), false);
        until_written(after, title);
        until("the move never ended", || !router.claimed("acme"));
        assert!(!n2.holds("acme"), "{step}: the target kept the image");
        assert_eq!(files_left(after), 0, "{step}");
        let (status, body) = move_acme(after, "n2");
        assert_eq!(status, 200, "{step}: {body}");
        reads(n2.port, "acme", "get notes select title", title);
        assert!(!n1.holds("acme"), "{step}");
        let (status, body) = call(after, "DELETE", "/_shard/tenants/acme", "");
        assert_eq!(status, 204, "{step}: {body}");
    }
}

/// A move under way is never undone under it: a repair as its image is
/// going across names no move left and thaws nothing, and the move goes.
#[test]
fn a_move_under_way_is_not_undone() {
    let (n1, n2) = (node("uw1"), node("uw2"));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    let (port, _) = router_over(Directory::in_memory(), false);
    put_node(port, "n1", &p1.addr, "uw1", "");
    put_node(port, "n2", &p2.addr, "uw2", "");
    create_acme(port);
    p2.arm("PUT /_admin/tenants/acme/file ", Act::Hold, 1);
    let moved = std::thread::spawn(move || move_acme(port, "n2"));
    p2.wait_holding();
    let (_, body) = repair(port);
    assert!(!body.contains("its move is not undone"), "{body}");
    assert_eq!(p1.seen("/acme/thaw "), 0, "thawed under its move");
    assert!(frozen(&n1));
    p2.release();
    let (status, body) = moved.join().unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(placed(port, "acme").0, "n2");
    reads(n2.port, "acme", "get notes select title", "\"one\"");
}

/// A router whose directory is a file beside `n`'s tenants, as
/// [`router_over`]: with the file.
fn router_on_disk(n: &Node, replicas: bool) -> (u16, Arc<Router>, PathBuf) {
    let path = n.dir.join("router").join("shard.fennec");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = fennec_core::fs::open(path.to_str().unwrap()).unwrap();
    let dir = Directory::load(Arc::new(std::sync::RwLock::new(db))).unwrap();
    let (port, router) = router_over(dir, replicas);
    (port, router, path)
}

/// `acme` moved to n2, `p2`, by the router at `before`, which stops at
/// `step`: its directory's file as it stood once the image was installed,
/// copied off at `path` -- the flip, where the router got to it, not in it.
fn taken_mid_move(
    (before, router, path): &(u16, Arc<Router>, PathBuf),
    p2: &Proxy,
    step: &'static str,
) -> PathBuf {
    let before = *before;
    p2.arm("/acme/digest ", Act::Hold, 1);
    router.stop_moves_at(step);
    let moved = std::thread::spawn(move || move_acme(before, "n2"));
    p2.wait_holding();
    let taken = path.with_file_name("taken.fennec");
    std::fs::copy(path, &taken).unwrap();
    p2.release();
    let (status, body) = moved.join().unwrap();
    assert!(body.contains(&format!("after `{step}`")), "{status} {body}");
    taken
}

/// The directory's file `taken` opened as a router started over it opens
/// one its router was killed over; `promoted`, as the standby router that
/// had it leads from it, on a history of its own.
fn opened(taken: &Path, promoted: bool) -> Directory {
    let mut db = fennec_core::fs::open(taken.to_str().unwrap()).unwrap();
    if promoted {
        db.fork(0xa2).unwrap();
    }
    Directory::load(Arc::new(std::sync::RwLock::new(db))).unwrap()
}

/// What an operator does with a move the router leaves to one
/// (`deploy/RUNBOOK.md`, *A move left in its middle*): the target's copy of
/// `acme`, with its hook secrets, in the source's place, its quota set again
/// once the tenant takes writes.
fn target_in_the_sources_place(after: u16, (n1, t1): (&Node, &str), (n2, t2): (&Node, &str)) {
    let of = "/_admin/tenants/acme";
    let read = |what: &str| {
        let (status, body) = by_hand(n2.port, "GET", &format!("{of}/{what}"), t2, b"");
        assert_eq!(status, 200, "{what}");
        body
    };
    let (image, hooks, quota) = (read("file"), read("hook-secrets"), read("quota"));
    let gone = by_hand(n1.port, "DELETE", of, t1, b"").0;
    assert!(matches!(gone, 204 | 404), "{gone}");
    let put =
        |what: &str, body: &[u8]| by_hand(n1.port, "PUT", &format!("{of}/{what}"), t1, body).0;
    assert_eq!(put("file", &image), 201);
    assert_eq!(put("hook-secrets", &hooks), 200);
    assert_eq!(by_hand(n2.port, "DELETE", of, t2, b"").0, 204);
    repair(after);
    until_written(after, "by hand");
    let quota = String::from_utf8(quota).unwrap();
    let set = quota.split_once("\"set\":").unwrap().1;
    let set = &set[..=set.find('}').unwrap()];
    let (status, body) = call(after, "PUT", "/_shard/tenants/acme/quota", set);
    assert_eq!(status, 200, "{body}");
}

/// A standby router promoted behind a move's flip -- its directory taken
/// while the move was under way, the router it takes over from stopped once
/// it had pointed the tenant at the target -- opens no write on the source
/// while the target holds rows the source does not: it says so, for an
/// operator, and undoes the move once the target's copy is gone. Where the
/// target took none, or the move never got there, it undoes it by itself.
#[test]
fn a_router_promoted_behind_a_moves_flip_opens_no_second_primary() {
    for (tag, written, gone) in [
        ("pb", true, false),
        ("pn", false, false),
        ("pg", false, true),
    ] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let p2 = Proxy::to(n2.port);
        let over = router_on_disk(&n1, false);
        let before = over.0;
        put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), &t1, "");
        put_node(before, "n2", &p2.addr, &t2, "");
        create_acme(before);
        let of = "/_shard/tenants/acme";
        let (quota, hook) = (r#"{"rows":77}"#, format!("{of}/hooks/stripe"));
        let secret = r#"{"scheme":"stripe","secrets":["whsec_kept"]}"#;
        for (target, body) in [(format!("{of}/quota"), quota), (hook, secret)] {
            assert_eq!(call(before, "PUT", &target, body).0, 200, "{target}");
        }
        let taken = taken_mid_move(&over, &p2, "flipped");
        if written {
            assert_eq!(write_acme(before, "two").0, 200);
        }

        let mut dir = opened(&taken, true);
        assert_eq!(dir.placement("acme").unwrap().node, "n1");
        if gone {
            // Nothing answers there again.
            let mut n = dir.node("n2").unwrap().clone();
            n.addr = "127.0.0.1:1".into();
            dir.set_node("n2", n).unwrap();
        }
        let (after, _) = router_over(dir, false);
        if written {
            // Passed over while the router's own look holds the tenant.
            until("the move left was never named", || {
                let (_, body) = repair(after);
                assert!(frozen(&n1), "a second primary opened: {body}");
                body.contains("its move to `n2` may have been done")
            });
            assert_eq!(move_acme(after, "n2").0, 409);
            assert!(frozen(&n1), "a second primary opened by a move");
            reads(n2.port, "acme", "get notes select title", "\"two\"");
            target_in_the_sources_place(after, (&n1, &t1), (&n2, &t2));
        } else if gone {
            until("the target was never named", || {
                let (_, body) = repair(after);
                assert!(frozen(&n1), "opened with its target unasked: {body}");
                body.contains("its target `n2` does not answer")
            });
            let (status, body) = call(after, "DELETE", "/_shard/nodes/n2", "");
            assert!(status < 300, "{status} {body}");
        } else {
            until("n2 kept the image", || !n2.holds("acme"));
        }
        until_written(after, "three");
        let (_, rows) = query(after, "/t/acme/query", "get notes count");
        // The operator's write beside the one the target took.
        let held = format!(r#""count":{}"#, 2 + 2 * usize::from(written));
        assert!(rows.contains(&held), "{rows}");
        // What goes beside the file is there whoever undid the move.
        let beside = |what: &str| {
            let target = format!("/_admin/tenants/acme/{what}");
            let (status, body) = by_hand(n1.port, "GET", &target, &t1, b"");
            assert_eq!(status, 200, "{what}");
            String::from_utf8(body).unwrap()
        };
        assert!(beside("hook-secrets").contains("whsec_kept"));
        assert!(beside("quota").contains(r#""rows":77"#));
    }
}

/// The source of a move left to an operator takes no write once its node is
/// started again, as an upgrade or a crash starts it: its freeze is kept
/// beside its file, and a node of 0.2.0, which keeps none, is asked for it
/// again at the router's next look -- while the target does not answer too,
/// nothing judged. In the node's memory alone it ended there, and the router
/// had the tenant's writes answered 200 by the source while the target held
/// others it had acknowledged. A look between two of the runbook's steps
/// leaves the file an operator put in the source's place as it is.
///
/// So of a source whose file carried no identity before the move, put there
/// by a `fennec restore` or by hand: its freeze gives it one, which the
/// router records before the image goes. Unrecorded, the file was never the
/// one the directory named, and an old node's source took writes for good.
///
/// And a source frozen still is asked for no freeze, whichever its node: a
/// 0.2.0 one waits for the requests in flight at each, and every read of the
/// tenant waited behind it for the longest one running, at every look.
#[test]
fn a_judged_moves_source_takes_no_write_once_its_node_started_again() {
    for (tag, old, silent, restored) in [
        ("js", false, false, false),
        ("jz", true, false, false),
        ("jt", true, true, false),
        ("jr", true, false, true),
    ] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let before_names = |p: &Proxy| {
            if old {
                p.before_moves_names()
            }
        };
        let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
        before_names(&p1);
        let over = router_on_disk(&n2, false);
        put_node(over.0, "n1", &p1.addr, &t1, "");
        put_node(over.0, "n2", &p2.addr, &t2, "");
        create_acme(over.0);
        if restored {
            std::fs::remove_file(n1.dir.join("acme.instance")).unwrap();
        }
        let taken = taken_mid_move(&over, &p2, "flipped");
        assert_eq!(write_acme(over.0, "acknowledged").0, 200);

        let mut dir = opened(&taken, true);
        if silent {
            let mut n = dir.node("n2").unwrap().clone();
            n.addr = "127.0.0.1:1".into();
            dir.set_node("n2", n).unwrap();
        }
        let (after, leading) = router_over(dir, false);
        let why = match silent {
            true => "its target `n2` does not answer",
            false => "its move to `n2` may have been done",
        };
        until("the move left was never named", || {
            repair(after).1.contains(why)
        });
        assert_eq!(write_acme(after, "refused").0, 503, "{tag}");
        let looks = |p: &Proxy, asked: usize| {
            for _ in 0..3 {
                leading.look_at_moves();
            }
            assert_eq!(p.seen("/acme/freeze "), asked, "{tag}: frozen, asked again");
        };
        // The move's own.
        looks(&p1, 1);

        let again = killed(&n1, &t1);
        assert_eq!(frozen(&again), !old, "{tag}: as its node started again");
        let q1 = Proxy::to(again.port);
        before_names(&q1);
        put_node(after, "n1", &q1.addr, &t1, "");
        // A look, and another where one of the router's own was holding the
        // node it had before.
        until("thawed for good by a restart", || {
            leading.look_at_moves();
            frozen(&again)
        });
        looks(&q1, usize::from(old));
        let (status, body) = write_acme(after, "the other lacks it");
        assert_eq!(status, 503, "{tag}: {body}");
        if silent {
            continue;
        }

        // The runbook's steps, a look between each two of them.
        let of = "/_admin/tenants/acme";
        let read = |what: &str| by_hand(n2.port, "GET", &format!("{of}/{what}"), &t2, b"").1;
        let (image, hooks) = (read("file"), read("hook-secrets"));
        assert_eq!(by_hand(again.port, "DELETE", of, &t1, b"").0, 204);
        leading.look_at_moves();
        for (what, body, made) in [("file", image, 201), ("hook-secrets", hooks, 200)] {
            let target = format!("{of}/{what}");
            let (status, said) = by_hand(again.port, "PUT", &target, &t1, &body);
            let said = String::from_utf8_lossy(&said).into_owned();
            assert_eq!(status, made, "{tag}: {what}: {said}");
            leading.look_at_moves();
            assert!(!frozen(&again), "{tag}: the operator's file frozen");
        }
        assert_eq!(by_hand(n2.port, "DELETE", of, &t2, b"").0, 204);
        repair(after);
        until_written(after, "by hand");
        let (_, rows) = query(after, "/t/acme/query", "get notes select title");
        for title in ["one", "acknowledged", "by hand"] {
            assert!(
                rows.contains(&format!("\"{title}\"")),
                "{tag}: {title}: {rows}"
            );
        }
        let marked = q1.seen("/acme/freeze ");
        leading.look_at_moves();
        assert_eq!(q1.seen("/acme/freeze "), marked, "held past its move's end");
    }
}

/// The source of a move whose target does not answer is held where a look
/// found it frozen, and left as it is where none did: the freeze never
/// reached its node, or the router before this one undid the move and this
/// directory's copy is behind that. Frozen all the same, a tenant that had
/// taken writes throughout was refused them for as long as the move's target
/// was down.
#[test]
fn a_source_no_look_found_frozen_takes_writes() {
    for (tag, old, undone) in [
        ("na", false, false),
        ("nb", false, true),
        ("nc", true, false),
        ("nd", true, true),
    ] {
        let mut n1 = node(tag);
        let dir = Directory::in_memory();
        let db = Arc::clone(dir.db());
        let (before, _) = router_over(dir, false);
        put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), tag, "");
        create_acme(before);
        if undone {
            n1.tenants.freeze_as("acme", Some(0xe1)).unwrap();
            n1.tenants.thaw_as("acme", Some(0xe1)).unwrap();
            n1 = killed(&n1, tag);
        }
        let p1 = Proxy::to(n1.port);
        if old {
            p1.before_moves_names();
        }
        let mut dir = Directory::load(Arc::clone(&db)).unwrap();
        let mut n = dir.node("n1").unwrap().clone();
        n.addr = p1.addr.clone();
        dir.set_node("n1", n.clone()).unwrap();
        // Nothing answers there again.
        n.addr = "127.0.0.1:1".into();
        dir.set_node("n2", n).unwrap();
        dir.place_moving("acme", "n1", 0xe1, Some("n2")).unwrap();
        drop(dir);
        db.write().unwrap().fork(0xa2).unwrap();
        let (after, leading) = router_over(Directory::load(db).unwrap(), false);
        for title in ["two", "three"] {
            leading.look_at_moves();
            let (_, body) = repair(after);
            assert!(body.contains("its target `n2` does not answer"), "{body}");
            let (status, body) = write_acme(after, title);
            assert_eq!(status, 200, "{tag}: {body}");
        }
        assert_eq!(p1.seen("/acme/freeze "), 0, "{tag}");
    }
}

/// Judged an operator's, a move has its source held though no look found it
/// frozen: its node started again before the router promoted since looked,
/// of 0.2.0 or its disk having kept no freeze, the target holding writes the
/// source lacks. A freeze another makes between the look's question and its
/// own is left as it is: taken over by the move's name, its own thaw no
/// longer ended it.
#[test]
fn a_judged_moves_source_is_held_though_its_node_started_again_first() {
    for (tag, old) in [("hj", true), ("hk", false)] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let p2 = Proxy::to(n2.port);
        let over = router_on_disk(&n2, false);
        put_node(over.0, "n1", &format!("127.0.0.1:{}", n1.port), &t1, "");
        put_node(over.0, "n2", &p2.addr, &t2, "");
        create_acme(over.0);
        let taken = taken_mid_move(&over, &p2, "flipped");
        assert_eq!(write_acme(over.0, "acknowledged").0, 200);
        std::fs::remove_file(n1.dir.join("acme.frozen")).unwrap();
        let again = killed(&n1, &t1);
        assert!(!frozen(&again));
        let q1 = Proxy::to(again.port);
        if old {
            q1.before_moves_names();
        }
        q1.arm("/acme/freeze ", Act::Hold, 1);
        let mut dir = opened(&taken, true);
        let mut n = dir.node("n1").unwrap().clone();
        n.addr = q1.addr.clone();
        dir.set_node("n1", n).unwrap();
        let (after, leading) = router_over(dir, false);
        q1.wait_holding();
        if !old {
            again.tenants.freeze_as("acme", Some(0xb0)).unwrap();
        }
        // A look after the one held, which it waits out.
        let asked = q1.seen("/_admin/open ");
        q1.release();
        until("the look never ended", || {
            leading.look_at_moves();
            q1.seen("/_admin/open ") > asked
        });
        assert!(frozen(&again), "{tag}: never held");
        if !old {
            let anothers = again.tenants.thaw_as("acme", Some(0xb0)).unwrap();
            assert!(!anothers, "taken over by the look's");
            until("not held once that ended", || {
                leading.look_at_moves();
                frozen(&again)
            });
        }
        let (status, body) = write_acme(after, "the other lacks it");
        assert_eq!(status, 503, "{tag}: {body}");
    }
}

/// A look's freeze of a source is over before the thaw that ends its move is
/// sent, a repair undoing the move beside the look: a node of 0.2.0 takes no
/// move's name, and a freeze landing after the thaw held the tenant for good,
/// no router's to end.
#[test]
fn a_look_holding_a_source_is_over_before_the_thaw_that_ends_its_move() {
    let (n1, n2) = (node("hr1"), node("hr2"));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    p1.before_moves_names();
    let over = router_on_disk(&n2, false);
    put_node(over.0, "n1", &p1.addr, "hr1", "");
    put_node(over.0, "n2", &p2.addr, "hr2", "");
    create_acme(over.0);
    let taken = taken_mid_move(&over, &p2, "flipped");
    assert_eq!(write_acme(over.0, "acknowledged").0, 200);
    let (after, leading) = router_over(opened(&taken, true), false);
    until("the move left was never named", || {
        repair(after)
            .1
            .contains("its move to `n2` may have been done")
    });
    p1.arm("/acme/freeze ", Act::Hold, 1);
    // As its node started again has it.
    n1.tenants.thaw("acme").unwrap();
    let looking = std::thread::spawn(move || leading.look_at_moves());
    p1.wait_holding();
    // An operator keeps the source's copy, which ends the move at the next
    // repair.
    let gone = by_hand(n2.port, "DELETE", "/_admin/tenants/acme", "hr2", b"");
    assert_eq!(gone.0, 204);
    let thawed = p1.seen("/acme/thaw ");
    let repaired = std::thread::spawn(move || repair(after));
    // Long enough for a thaw that waits for no look, and for none at all
    // where it does.
    let end = Instant::now() + Duration::from_millis(500);
    while p1.seen("/acme/thaw ") == thawed && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    p1.release();
    looking.join().unwrap();
    // Its own answer says nothing here: a repair of the router's beside it
    // may hold the tenant, and end the move.
    let _ = repaired.join().unwrap();
    until_written(after, "two");
    assert!(!frozen(&n1));
}

/// A move its router stopped in, whose source's node was killed meanwhile
/// and started again, is undone as any: the source, frozen still, is thawed
/// by the move's name and takes writes, the image gone from the target, and
/// nothing of the freeze is left for the node's next start.
#[test]
fn a_moves_source_started_again_is_thawed_by_the_router_that_undoes_it() {
    let (n1, n2) = (node("sr1"), node("sr2"));
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (before, stopped) = router_over(dir, false);
    put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), "sr1", "");
    put_node(before, "n2", &format!("127.0.0.1:{}", n2.port), "sr2", "");
    create_acme(before);
    stopped.stop_moves_at("installed");
    let (status, body) = move_acme(before, "n2");
    assert_eq!(status, 500, "{body}");
    let again = killed(&n1, "sr1");
    assert!(frozen(&again), "thawed by its node's restart");
    let mut dir = Directory::load(db).unwrap();
    let mut n = dir.node("n1").unwrap().clone();
    n.addr = format!("127.0.0.1:{}", again.port);
    dir.set_node("n1", n).unwrap();
    let (after, router) = router_over(dir, false);
    until_written(after, "two");
    until("the move never ended", || !router.claimed("acme"));
    assert!(!n2.holds("acme"), "the target kept the image");
    assert!(!again.dir.join("acme.frozen").exists());
    let (status, body) = move_acme(after, "n2");
    assert_eq!(status, 200, "{body}");
    reads(n2.port, "acme", "get notes select title", "\"two\"");
}

/// A promoted router's look whose digest of the target went unanswered --
/// its connection cut, once -- knows nothing of the two copies, and asks
/// again at its next. Taken for two that differ, an operator's, no look
/// asked again, and the source stayed frozen with both nodes answering.
#[test]
fn a_digest_unanswered_once_is_asked_again() {
    let (n1, n2) = (node("du1"), node("du2"));
    let p2 = Proxy::to(n2.port);
    let over = router_on_disk(&n1, false);
    put_node(over.0, "n1", &format!("127.0.0.1:{}", n1.port), "du1", "");
    put_node(over.0, "n2", &p2.addr, "du2", "");
    create_acme(over.0);
    let taken = taken_mid_move(&over, &p2, "installed");
    assert_eq!(p2.seen("/acme/digest "), 1);
    p2.arm("/acme/digest ", Act::Cut, 1);
    let (after, _) = router_over(opened(&taken, true), false);
    until_written(after, "two");
    assert_eq!(p2.seen("/acme/digest "), 3);
    until("n2 kept the image", || !n2.holds("acme"));
}

/// A tenant failed over off the source of a move the router before this one
/// may have ended: the target's file, its primary for a while, is an
/// operator's, never noted to be taken back. Noted under the move's id, the
/// very identity it carries, the next repair had the target delete it, and
/// the write it had acknowledged was on no node. So where the directory is
/// a copy of the file taken before the flip, its look having found the
/// source gone.
#[test]
fn a_failover_behind_a_moves_flip_keeps_the_targets_writes() {
    for (tag, promoted) in [("fp", true), ("fc", false)] {
        let tags = [1, 2, 3].map(|n| format!("{tag}{n}"));
        let [n1, n2, n3] = [0, 1, 2].map(|n| node(&tags[n]));
        let p2 = Proxy::to(n2.port);
        let over = router_on_disk(&n1, true);
        let before = over.0;
        put_node(
            before,
            "n1",
            &format!("127.0.0.1:{}", n1.port),
            &tags[0],
            "",
        );
        put_node(
            before,
            "n3",
            &format!("127.0.0.1:{}", n3.port),
            &tags[2],
            "",
        );
        create_acme(before);
        assert_eq!(placed(before, "acme").1.as_deref(), Some("n3"));
        reads(n3.port, "acme", "get notes select title", "\"one\"");
        put_node(before, "n2", &p2.addr, &tags[1], "");
        let taken = taken_mid_move(&over, &p2, "flipped");
        assert_eq!(write_acme(before, "acknowledged").0, 200);
        if !promoted {
            let of = "/_admin/tenants/acme";
            assert_eq!(by_hand(n1.port, "DELETE", of, &tags[0], b"").0, 204);
        }
        let (after, _) = router_over(opened(&taken, promoted), true);
        if !promoted {
            until("the move left was never named", || {
                repair(after).1.contains("holds no file of it")
            });
        }
        // 409 while the router looks at the move.
        until("n1 was never failed over", || {
            call(after, "POST", "/_shard/nodes/n1/failover", "").0 == 200
        });
        assert_eq!(placed(after, "acme").0, "n3");
        let mut body = String::new();
        until("the target's file was not left to an operator", || {
            body = repair(after).1;
            !n2.holds("acme")
                || reports(&body, "acme", "n2", "it may hold writes no other copy does")
        });
        assert!(n2.holds("acme"), "the live primary was deleted: {body}");
        reads(n2.port, "acme", "get notes select title", "acknowledged");
        assert_eq!(files_left(after), 1, "{body}");
    }
}

/// A source that holds no file of the tenant as its move is undone -- its
/// disk lost since, or the move done and the source deleted, the directory
/// a copy of the router's file taken before it was -- leaves the target's
/// image alone: the only copy, or the live primary. Its 404 taken for a
/// thaw, the image was deleted by its identity within seconds of the
/// router's start, and no node held the tenant.
#[test]
fn an_image_its_source_holds_nothing_beside_is_an_operators() {
    for (tag, step) in [("hl", "installed"), ("hc", "flipped")] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let p2 = Proxy::to(n2.port);
        let over = router_on_disk(&n1, false);
        let before = over.0;
        put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), &t1, "");
        put_node(before, "n2", &p2.addr, &t2, "");
        create_acme(before);
        let taken = taken_mid_move(&over, &p2, step);
        let done = step == "flipped";
        if done {
            assert_eq!(write_acme(before, "two").0, 200);
        }
        let of = "/_admin/tenants/acme";
        assert_eq!(by_hand(n1.port, "DELETE", of, &t1, b"").0, 204);
        let (after, _) = router_over(opened(&taken, false), false);
        until("the move left was never named", || {
            let (_, body) = repair(after);
            assert!(n2.holds("acme"), "{step}: no node holds acme: {body}");
            body.contains("its source `n1` holds no file of it")
        });
        assert_eq!(move_acme(after, "n2").0, 409, "{step}");
        assert_eq!(files_left(after), 0, "{step}");
        target_in_the_sources_place(after, (&n1, &t1), (&n2, &t2));
        let (_, rows) = query(after, "/t/acme/query", "get notes count");
        let held = format!(r#""count":{}"#, 2 + usize::from(done));
        assert!(rows.contains(&held), "{step}: {rows}");
    }
}

/// A move stopped before it cleared its target of a file an earlier one
/// left there is undone with that file still the router's to take back:
/// its image is noted beside the file's identity, not over it. Noted over,
/// the file was an operator's, and every later move onto the node refused.
#[test]
fn an_older_files_note_outlives_a_move_undone() {
    let (n1, n2) = (node("on1"), node("on2"));
    let p2 = Proxy::to(n2.port);
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let (before, stopped) = router_over(dir, false);
    put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), "on1", "");
    put_node(before, "n2", &p2.addr, "on2", "");
    create_acme(before);
    p2.arm("PUT /_admin/tenants/acme/file ", Act::Swallow, 1);
    p2.release();
    let (status, body) = move_acme(before, "n2");
    assert_eq!(status, 502, "{body}");
    assert!(n2.holds("acme"));
    assert_eq!(files_left(before), 1);
    stopped.stop_moves_at("frozen");
    let (status, body) = move_acme(before, "n2");
    assert_eq!(status, 500, "{body}");

    let (after, router) = router_over(Directory::load(db).unwrap(), false);
    until_written(after, "two");
    until("the move never ended", || !router.claimed("acme"));
    assert!(!n2.holds("acme"), "n2 kept the older file");
    assert_eq!(files_left(after), 0);
    let (status, body) = move_acme(after, "n2");
    assert_eq!(status, 200, "{body}");
}

/// A tenant with a move an operator had to judge is looked at as any is at
/// its next: what is not looked at again is that move, not the tenant. Kept
/// by its name, a later move whose source never heard its thaw left the
/// tenant frozen for good, on a router no repair was due at.
#[test]
fn a_tenant_judged_once_is_looked_at_at_its_next_move() {
    let (n1, n2) = (node("jo1"), node("jo2"));
    let (p1, p2) = (Proxy::to(n1.port), Proxy::to(n2.port));
    let over = router_on_disk(&n1, false);
    put_node(over.0, "n1", &p1.addr, "jo1", "");
    put_node(over.0, "n2", &p2.addr, "jo2", "");
    create_acme(over.0);
    let taken = taken_mid_move(&over, &p2, "flipped");
    assert_eq!(write_acme(over.0, "two").0, 200);
    let (after, router) = router_over(opened(&taken, true), false);
    // Judged by the router's own look, under the tenant's claim: a repair
    // asked for here would have others come, each looking at every move.
    until("the two copies were never compared", || {
        p2.seen("/acme/digest ") == 2
    });
    until("the look never ended", || !router.claimed("acme"));
    assert!(frozen(&n1));
    // The operator keeps the source's copy, and asks the move again.
    let of = "/_admin/tenants/acme";
    assert_eq!(by_hand(n2.port, "DELETE", of, "jo2", b"").0, 204);
    let (status, body) = move_acme(after, "n2");
    assert_eq!(status, 200, "{body}");
    // A move whose source is cut off as it fails.
    p1.arm("PUT /_admin/tenants/acme/file ", Act::Refuse, 1);
    p2.arm("/acme/thaw ", Act::Cut, usize::MAX);
    let (status, body) = move_acme(after, "n1");
    assert_eq!(status, 502, "{body}");
    assert!(frozen(&n2));
    p2.disarm("/acme/thaw ");
    until_written(after, "three");
}

/// A thaw a global router asks of a region's -- a move across regions it
/// finds noted and never exported -- undoes the region's own move the tenant
/// was left in, by that move's rule: refused where the router before this
/// one may have ended it, and its image taken back where none did. Sent
/// past it, the thaw opened the source beside a target holding writes, or
/// left the image on its node with nothing to name it.
#[test]
fn a_global_routers_thaw_undoes_the_regions_own_move_by_its_rule() {
    for (tag, step) in [("gf", "flipped"), ("gi", "installed")] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let p2 = Proxy::to(n2.port);
        let over = router_on_disk(&n1, false);
        put_node(over.0, "n1", &format!("127.0.0.1:{}", n1.port), &t1, "");
        put_node(over.0, "n2", &p2.addr, &t2, "");
        create_acme(over.0);
        let taken = taken_mid_move(&over, &p2, step);
        let done = step == "flipped";
        if done {
            assert_eq!(write_acme(over.0, "two").0, 200);
        }
        let (after, _) = router_over(opened(&taken, true), false);
        let mut answer = String::new();
        until("the thaw was never taken", || {
            let mut s = TcpStream::connect(("127.0.0.1", after)).unwrap();
            s.set_read_timeout(Some(WITHIN)).unwrap();
            write!(
                s,
                "POST /_shard/tenants/acme/thaw HTTP/1.1\r\nHost: localhost\r\n\
                 Fennec-Global: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            answer.clear();
            s.read_to_string(&mut answer).unwrap();
            // The router's own look holds the tenant meanwhile.
            !answer.contains("another operation")
        });
        assert_eq!(frozen(&n1), done, "{step}: {answer}");
        assert_eq!(n2.holds("acme"), done, "{step}: {answer}");
        let status = if done { " 409 " } else { " 200 " };
        assert!(answer.lines().next().unwrap().contains(status), "{answer}");
        assert_eq!(write_acme(after, "three").0, if done { 503 } else { 200 });
        assert_eq!(files_left(after), 0, "{step}");
    }
}

/// A source frozen by other than the move left there -- an operator's hand,
/// or a router of 0.2.0 that moved the tenant meanwhile, whose freezes name
/// no move -- is not thawed by the router, which cannot tell it from an
/// export's: a repair says so, and once it is thawed by hand, naming none
/// (`deploy/RUNBOOK.md`), the move is undone. Nor by one promoted since,
/// which looks whether the source is frozen still.
#[test]
fn a_freeze_of_another_is_said_and_thawed_by_hand() {
    for (tag, promoted) in [("fo", false), ("fpr", true)] {
        let (t1, t2) = (format!("{tag}1"), format!("{tag}2"));
        let (n1, n2) = (node(&t1), node(&t2));
        let dir = Directory::in_memory();
        let db = Arc::clone(dir.db());
        let (before, stopped) = router_over(dir, false);
        put_node(before, "n1", &format!("127.0.0.1:{}", n1.port), &t1, "");
        put_node(before, "n2", &format!("127.0.0.1:{}", n2.port), &t2, "");
        create_acme(before);
        stopped.stop_moves_at("installed");
        assert_eq!(move_acme(before, "n2").0, 500);
        let hand = |what: &str| {
            let target = format!("/_admin/tenants/acme/{what}");
            assert_eq!(by_hand(n1.port, "POST", &target, &t1, b"").0, 200);
        };
        hand("freeze");
        if promoted {
            db.write().unwrap().fork(0xa2).unwrap();
        }
        let (after, _) = router_over(Directory::load(db).unwrap(), false);
        until("the other freeze was never named", || {
            let (_, body) = repair(after);
            assert!(frozen(&n1), "{tag}: {body}");
            body.contains("`n1` holds it frozen, and not by this move")
        });
        assert!(n2.holds("acme"));
        hand("thaw");
        // Gone, or the replica a repair asked for: not the image. Undone
        // before a write lands, which a promoted router finds in one copy
        // of two, an operator's to judge.
        until("n2 kept the image", || {
            repair(after);
            let shown = call(after, "GET", "/_shard/tenants/acme", "").1;
            shown.contains(r#""state":"active""#) && files_left(after) == 0
        });
        until_written(after, "two");
    }
}

/// A tenant a stopped router left in the middle of a move, deleted or
/// failed over before the move is undone, leaves the move's image noted
/// under the identity it was proposed, which a repair has its node take
/// back. Unnoted, it was a file nobody knew of, no place for the tenant's
/// replica nor for the name made again.
#[test]
fn a_tenant_gone_from_a_stopped_move_leaves_its_image_to_be_taken_back() {
    let (n1, n2, n3) = (node("gm1"), node("gm2"), node("gm3"));
    let p1 = Proxy::to(n1.port);
    for (gone, what) in [
        ("/_shard/tenants/acme", "DELETE"),
        ("/_shard/nodes/n1/failover", "POST"),
    ] {
        let dir = Directory::in_memory();
        let db = Arc::clone(dir.db());
        let (before, stopped) = router_over(dir, true);
        put_node(before, "n1", &p1.addr, "gm1", "");
        put_node(before, "n3", &format!("127.0.0.1:{}", n3.port), "gm3", "");
        create_acme(before);
        assert_eq!(placed(before, "acme").1.as_deref(), Some("n3"));
        reads(n3.port, "acme", "get notes select title", "\"one\"");
        put_node(before, "n2", &format!("127.0.0.1:{}", n2.port), "gm2", "");
        stopped.stop_moves_at("installed");
        let (status, body) = move_acme(before, "n2");
        assert_eq!(status, 500, "{body}");
        p1.arm("/acme/thaw ", Act::Cut, usize::MAX);
        let (after, _) = router_over(Directory::load(db).unwrap(), true);
        // 409 while the router looks at the move.
        until("acme never went", || {
            matches!(call(after, what, gone, "").0, 200 | 204)
        });
        assert!(n2.holds("acme"));
        assert_eq!(files_left(after), 1, "{what}");
        until("n2 kept the image", || {
            repair(after);
            files_left(after) == 0
        });
        p1.disarm("/acme/thaw ");
        match what {
            "DELETE" => assert!(!n2.holds("acme")),
            _ => assert_eq!(placed(after, "acme").0, "n3"),
        }
    }
}
