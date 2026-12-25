//! A standby router: the directory replicated from the primary.
//!
//! The standby follows the primary's directory file the way a replica
//! follows a database -- it is one -- so it knows the same placements and
//! forwards to the same nodes, refuses `/_shard/` changes while it follows,
//! and takes them once promoted. A router lost is then a promotion, not an
//! outage. Its directory is compared with the primary's at one change, as a
//! file's replica is (`--replica-compare`), by the binary.

use crate::api_dump::Running;
use fennec_http::replication::{fresh_id, Follower, Replication};
use fennec_http::tenants::Tenants;
use fennec_shard::directory::{self, Directory, State};
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const TOKEN: &str = "directory-secret";

struct Node {
    addr: String,
    dir: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(tag: &str) -> Node {
    let dir = std::env::temp_dir().join(format!("fennec-standby-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some("adm".into()),
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(tenants, cfg);
    let listener = server.bind().unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { addr, dir }
}

struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir_file(tag: &str, name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-standby-dirs-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// A router over `path`, following `upstream` when there is one.
fn router(path: &Path, upstream: Option<&str>) -> u16 {
    let (mut db, feed) =
        fennec_http::replication::open(path.to_str().unwrap(), 8 << 20).expect("open");
    match upstream {
        Some(_) => {
            let lineage = db.history().lineage.clone();
            db.follow(lineage).unwrap();
        }
        None => {
            if db.history().lineage.is_empty() {
                db.fork(fresh_id()).unwrap();
                db.sync().unwrap();
            }
        }
    }
    let db = Arc::new(RwLock::new(db));
    let dir = Directory::load(Arc::clone(&db)).expect("directory");
    let follower = upstream.map(|url| {
        let f = Follower::new(
            url,
            TOKEN.into(),
            Arc::clone(&db),
            Some(Arc::clone(&feed)),
            true,
        )
        .unwrap();
        let run = Arc::clone(&f);
        std::thread::spawn(move || run.run());
        f
    });
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(5),
        ..Config::default()
    };
    let router = Router::replicated(
        dir,
        cfg,
        Replication::new(Some(TOKEN.into()), Some(feed), follower),
    );
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    port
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

/// Waits for `target` on the standby to answer with `want` inside it.
fn until(port: u16, target: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (_, body) = call(port, "GET", target, "", None);
        if body.contains(want) {
            return body;
        }
        assert!(Instant::now() < deadline, "{target}: {body}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_standby_forwards_from_the_primarys_directory_and_takes_over_when_promoted() {
    let n1 = node("n1");
    let files = Files(dir_file("main", "x").parent().unwrap().to_path_buf());
    let primary = router(&dir_file("main", "primary.fennec"), None);

    // The node and a tenant on it, placed through the primary.
    let (status, body) = call(
        primary,
        "PUT",
        "/_shard/nodes/n1",
        &format!(r#"{{"addr":"{}","token":"adm"}}"#, n1.addr),
        None,
    );
    assert_eq!(status, 201, "{body}");
    assert_eq!(
        call(primary, "PUT", "/_shard/tenants/acme", "", None).0,
        201
    );
    let (status, body) = call(
        primary,
        "POST",
        "/t/acme/query",
        r#"{"query":"create collection notes (title text)"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        call(
            primary,
            "POST",
            "/t/acme/query",
            r#"{"query":"put notes {title: \"one\"}"}"#,
            None
        )
        .0,
        200
    );

    // The standby follows the directory, and forwards from the same
    // placements to the same node.
    let standby = router(
        &dir_file("main", "standby.fennec"),
        Some(&format!("http://127.0.0.1:{primary}")),
    );
    until(standby, "/_shard/tenants", "acme");
    let (status, body) = call(
        standby,
        "POST",
        "/t/acme/query",
        r#"{"query":"get notes select title"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("one"), "{body}");

    // What it does not take is a change to the directory.
    let (status, body) = call(standby, "PUT", "/_shard/tenants/beta", "", None);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("primary"), "{body}");
    let (status, body) = call(standby, "DELETE", "/_shard/nodes/n1", "", None);
    assert_eq!(status, 409, "{body}");
    // Marked, so that a client of several routers -- the global entry, a
    // relay -- asks the next and takes this one for none that answered.
    let mut s = TcpStream::connect(("127.0.0.1", standby)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(
        b"DELETE /_shard/nodes/n1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.contains("\r\nFennec-Follows: 1\r\n"), "{out}");

    // Promoted -- the primary is gone, say -- it takes them.
    let (status, body) = call(standby, "POST", "/_replication/promote", "", Some(TOKEN));
    assert_eq!(status, 200, "{body}");
    let (status, body) = call(standby, "PUT", "/_shard/tenants/beta", "", None);
    assert_eq!(status, 201, "{body}");
    let (status, body) = call(
        standby,
        "POST",
        "/t/beta/query",
        r#"{"query":"create collection notes (title text)"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    // The tenant the primary placed is still served, from the same node.
    let (status, body) = call(
        standby,
        "POST",
        "/t/acme/query",
        r#"{"query":"get notes count"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains('1'), "{body}");
    drop(files);
}

/// One router a region: the primary in eu, a standby in us following its
/// directory. The standby forwards a tenant's reads and writes to its node
/// wherever it is -- in its own region or across -- answers the directory's
/// reads, regions and all, and refuses its changes, which are the
/// primary's; a tenant the primary moves across regions it forwards to
/// where it went.
#[test]
fn a_standby_router_in_another_region_forwards_every_tenant_and_changes_none() {
    let eu = node("eu");
    let us = node("us");
    let files = Files(dir_file("regions", "x").parent().unwrap().to_path_buf());
    let primary = router(&dir_file("regions", "primary.fennec"), None);
    for (name, n, region) in [("eu1", &eu, "eu"), ("us1", &us, "us")] {
        let body = format!(
            r#"{{"addr":"{}","token":"adm","region":"{region}","zone":"{region}-a"}}"#,
            n.addr
        );
        let (status, body) = call(
            primary,
            "PUT",
            &format!("/_shard/nodes/{name}"),
            &body,
            None,
        );
        assert_eq!(status, 201, "{body}");
    }
    for (t, region) in [("acme", "eu"), ("beta", "us")] {
        let body =
            format!(r#"{{"region":"{region}","schema":"create collection notes (title text)"}}"#);
        let (status, body) = call(primary, "PUT", &format!("/_shard/tenants/{t}"), &body, None);
        assert_eq!(status, 201, "{body}");
    }
    let standby = router(
        &dir_file("regions", "standby.fennec"),
        Some(&format!("http://127.0.0.1:{primary}")),
    );
    until(standby, "/_shard/tenants", "beta");

    // Both tenants' writes and reads, through the standby.
    for t in ["acme", "beta"] {
        let path = format!("/t/{t}/query");
        let put = r#"{"query":"put notes {title: \"via us\"}"}"#;
        let (status, body) = call(standby, "POST", &path, put, None);
        assert_eq!(status, 200, "{body}");
        let get = r#"{"query":"get notes select title"}"#;
        let (status, body) = call(standby, "POST", &path, get, None);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("via us"), "{body}");
    }
    // The directory's reads, each tenant's region with it.
    let (status, body) = call(standby, "GET", "/_shard/tenants/acme", "", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""region":"eu""#), "{body}");
    let (_, body) = call(standby, "GET", "/_shard/tenants?region=us", "", None);
    assert!(body.contains("beta") && !body.contains("acme"), "{body}");
    // None of its changes.
    let node_body = format!(r#"{{"addr":"{}","token":"adm","zone":"us-b"}}"#, us.addr);
    for (method, target, body) in [
        ("PUT", "/_shard/tenants/gamma", r#"{"region":"us"}"#),
        (
            "POST",
            "/_shard/tenants/acme/move",
            r#"{"to":"us1","region":"us"}"#,
        ),
        ("PUT", "/_shard/nodes/us1", node_body.as_str()),
        // What it does not read, the primary may.
        ("PUT", "/_shard/tenants/gamma", r#"{"later":true}"#),
    ] {
        let (status, answer) = call(standby, method, target, body, None);
        assert_eq!(status, 409, "{method} {target}: {answer}");
        assert!(answer.contains("primary"), "{answer}");
    }

    // The primary moves acme to us: the standby forwards it there.
    let (status, body) = call(
        primary,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"us1","region":"us"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    until(standby, "/_shard/tenants/acme", r#""node":"us1""#);
    let (status, body) = call(
        standby,
        "POST",
        "/t/acme/query",
        r#"{"query":"get notes select title"}"#,
        None,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("via us"), "{body}");
    drop(files);
}

#[test]
fn a_standbys_directory_file_does_not_open_as_a_primary() {
    let files = Files(dir_file("alone", "x").parent().unwrap().to_path_buf());
    let path = dir_file("alone", "standby.fennec");
    let mut db = fennec_core::fs::open(&path).unwrap();
    db.fork(fresh_id()).unwrap();
    let lineage = db.history().lineage.clone();
    db.follow(lineage).unwrap();
    db.sync().unwrap();
    drop(db);

    // A directory that follows refuses a write of its own, so a router over
    // it would answer every /_shard/ change with 409 -- which is what the
    // binary's --promote is for.
    let db = Arc::new(RwLock::new(fennec_core::fs::open(&path).unwrap()));
    let mut dir = Directory::load(Arc::clone(&db)).unwrap();
    assert!(dir.following());
    assert!(dir
        .set_node(
            "n1",
            fennec_shard::directory::Node {
                addr: "127.0.0.1:1".into(),
                token: "t".into(),
                ..Default::default()
            }
        )
        .is_err());
    drop(files);
}

/// A router rejoining as the standby of the one promoted over it takes that
/// one's directory as an image -- and when the image lands on the change
/// its own maps were read at, it still reads them again. The counter alone
/// missed it: both routers had made one change since the promotion, and
/// the rejoined one went on routing from the placements it had made itself.
#[test]
fn a_standby_that_takes_an_image_at_the_same_change_reads_its_maps_again() {
    let n1 = node("rejoin");
    let files = Files(dir_file("rejoin", "x").parent().unwrap().to_path_buf());
    let a_path = dir_file("rejoin", "a.fennec");
    let a = router(&a_path, None);
    let (status, body) = call(
        a,
        "PUT",
        "/_shard/nodes/n1",
        &format!(r#"{{"addr":"{}","token":"adm"}}"#, n1.addr),
        None,
    );
    assert_eq!(status, 201, "{body}");
    let b = router(
        &dir_file("rejoin", "b.fennec"),
        Some(&format!("http://127.0.0.1:{a}")),
    );
    until(b, "/_shard/nodes", "n1");

    // b is promoted while a is still taking changes: one each.
    let (status, body) = call(b, "POST", "/_replication/promote", "", Some(TOKEN));
    assert_eq!(status, 200, "{body}");
    assert_eq!(call(a, "PUT", "/_shard/tenants/xa", "", None).0, 201);
    assert_eq!(call(b, "PUT", "/_shard/tenants/yb", "", None).0, 201);

    // a comes back as b's standby, from the file it had.
    let a2_path = dir_file("rejoin", "a2.fennec");
    std::fs::copy(&a_path, &a2_path).unwrap();
    let a2 = router(&a2_path, Some(&format!("http://127.0.0.1:{b}")));
    let tenants = until(a2, "/_shard/tenants", "yb");
    assert!(!tenants.contains("xa"), "{tenants}");
    drop(files);
}

/// A standby whose maps have not come from the primary yet knows of no
/// tenant, which is not knowing there is none: it answered 404, and a client
/// that believes it stops asking. Until the directory arrives the answer is
/// 503 with a `Retry-After`.
#[test]
fn a_standby_without_its_directory_asks_to_be_asked_again() {
    let files = Files(dir_file("early", "x").parent().unwrap().to_path_buf());
    // A primary that is not there: nothing ever arrives.
    let standby = router(
        &dir_file("early", "standby.fennec"),
        Some("http://127.0.0.1:9"),
    );
    let mut s = TcpStream::connect(("127.0.0.1", standby)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "GET /t/acme/collections HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 503"), "{out}");
    assert!(out.contains("Retry-After: 1\r\n"), "{out}");
    assert!(out.ends_with(r#""retry_after":1}"#), "{out}");
    drop(files);
}

// -------------------------------------------------- compared with its primary

/// The router's binary: `main` reads `--replica-compare` and starts the
/// comparisons, as fennec-server's does.
const BIN: &str = env!("CARGO_BIN_EXE_fennec-shard");

/// The routers' `--token`, which `/_shard/` changes and `/_metrics` ask.
const ADMIN: &str = "standby-compare-admin";

/// The binary over `file`, `args` after its own, listening on a port of the
/// system's: killed when dropped.
fn router_bin(file: &Path, args: &[&str]) -> Running {
    let mut all = vec![
        "--listen",
        "127.0.0.1:0",
        "--directory",
        file.to_str().unwrap(),
        "--token",
        ADMIN,
        "--replication-token",
        TOKEN,
        "--auth-delay",
        "0",
    ];
    all.extend_from_slice(args);
    crate::api_dump::listening(Path::new(BIN), &all)
}

/// A standby of the router at `primary` over `file`, comparing its
/// directory every `compare` seconds.
fn standby_bin(file: &Path, primary: u16, compare: &str) -> Running {
    let upstream = format!("http://127.0.0.1:{primary}");
    router_bin(
        file,
        &["--replica-of", &upstream, "--replica-compare", compare],
    )
}

/// `/_replication/status` of the router at `port`.
fn status_of(port: u16) -> String {
    let (status, body) = call(port, "GET", "/_replication/status", "", Some(TOKEN));
    assert_eq!(status, 200, "{body}");
    body
}

fn number_after(text: &str, key: &str) -> Option<u64> {
    let at = text.find(key)? + key.len();
    text[at..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The last comparison the status of the router at `port` shows: its
/// change and result.
fn compared(port: u16) -> Option<(u64, String)> {
    let body = status_of(port);
    let part = &body[body.find("\"compared\":{")?..];
    let result = part.split("\"result\":\"").nth(1)?.split('"').next()?;
    Some((number_after(part, "\"seq\":")?, result.to_string()))
}

/// Waits for the standby at `standby` to stand where the router at
/// `primary` does: that change.
fn caught_up(standby: u16, primary: u16) -> u64 {
    let seq = |port| number_after(&status_of(port), "\"seq\":").unwrap();
    let want = seq(primary);
    let deadline = Instant::now() + Duration::from_secs(30);
    while seq(standby) != want {
        assert!(
            Instant::now() < deadline,
            "the standby stayed behind {want}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    want
}

/// Waits for a comparison at `seq`, or past it, to end: its result. Past
/// it, where the primary wrote its directory again on its own, the
/// comparison still covers every change up to `seq`.
fn compared_at(standby: &Running, seq: u64) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some((s, r)) = compared(standby.port) {
            if s >= seq {
                return r;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no comparison at {seq}: {:?}\n{}",
            compared(standby.port),
            standby.log.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One sample of the scrape of the router at `port`, by its exact name.
fn metric(port: u16, name: &str) -> Option<f64> {
    let (status, text) = crate::api_dump::get(port, "/_metrics", ADMIN);
    assert_eq!(status, 200, "{text}");
    text.lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
}

/// Waits for `text` in the router's log.
fn logged(r: &Running, text: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !r.log.lock().unwrap().contains(text) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// A standby router compares its directory with its primary's at one
/// change, as a file's replica does: a node added, tenants placed and one
/// deleted through the primary as the standby follows, the two compare
/// equal at the primary's change, counted, no difference said.
#[test]
fn a_standby_router_compares_its_directory_equal_with_its_primarys() {
    let n1 = node("cmp-eq");
    let files = Files(dir_file("cmp-eq", "x").parent().unwrap().to_path_buf());
    let primary = router_bin(&dir_file("cmp-eq", "primary.fennec"), &[]);
    let p = primary.port;
    let (status, body) = call(
        p,
        "PUT",
        "/_shard/nodes/n1",
        &format!(r#"{{"addr":"{}","token":"adm"}}"#, n1.addr),
        Some(ADMIN),
    );
    assert_eq!(status, 201, "{body}");
    let standby = standby_bin(&dir_file("cmp-eq", "standby.fennec"), p, "1");
    for t in ["acme", "beta", "gamma"] {
        let target = format!("/_shard/tenants/{t}");
        let (status, body) = call(p, "PUT", &target, "", Some(ADMIN));
        assert_eq!(status, 201, "{body}");
    }
    let (status, body) = call(p, "DELETE", "/_shard/tenants/beta", "", Some(ADMIN));
    assert_eq!(status, 204, "{body}");

    let at = caught_up(standby.port, p);
    assert_eq!(compared_at(&standby, at), "equal");
    let made = metric(standby.port, "fennec_replica_comparisons_total");
    assert!(made.unwrap() >= 1.0, "{made:?}");
    assert_eq!(
        metric(standby.port, "fennec_replica_comparisons_mismatched_total"),
        Some(0.0)
    );
    assert!(!standby.log.lock().unwrap().contains("differs"));
    drop((standby, primary, files));
}

/// A standby router's directory changed underneath it -- a node's row
/// altered in its file while it was down, the file's sums made again --
/// stands at its primary's change holding another row: the comparison says
/// so in an error line naming both digests, the change and the collection,
/// counts it and shows it in the status, and the standby follows on,
/// nothing repaired.
#[test]
fn a_standby_router_whose_directory_changed_underneath_says_so() {
    let files = Files(dir_file("cmp-ne", "x").parent().unwrap().to_path_buf());
    let (pf, sf) = (
        dir_file("cmp-ne", "primary.fennec"),
        dir_file("cmp-ne", "standby.fennec"),
    );
    {
        let mut dir = Directory::open(&pf).unwrap();
        let n1 = directory::Node {
            addr: crate::unsent::refusing(),
            token: "marker-aaaa".into(),
            ..directory::Node::default()
        };
        dir.set_node("n1", n1).unwrap();
        dir.place("acme", "n1", State::Active).unwrap();
        dir.db().write().unwrap().sync().unwrap();
    }
    let primary = router_bin(&pf, &[]);
    // Behind the primary's feed, which began at its open: sent an image,
    // renamed into the standby's place whole.
    let standby = standby_bin(&sf, primary.port, "0");
    let at = caught_up(standby.port, primary.port);
    drop(standby);

    let mut bytes = std::fs::read(&sf).unwrap();
    let mut changed = 0;
    let at_marker = |b: &[u8]| b.windows(11).position(|w| w == b"marker-aaaa");
    while let Some(i) = at_marker(&bytes) {
        bytes[i + 7..i + 11].copy_from_slice(b"bbbb");
        changed += 1;
    }
    assert!(changed > 0, "no marker in the standby's file");
    fennec_core::engine::resum_all(&mut bytes);
    std::fs::write(&sf, &bytes).unwrap();

    let standby = standby_bin(&sf, primary.port, "1");
    assert!(
        logged(&standby, "error: this replica differs from its primary"),
        "{}",
        standby.log.lock().unwrap()
    );
    let line = standby
        .log
        .lock()
        .unwrap()
        .lines()
        .find(|l| l.contains("error: this replica differs"))
        .unwrap()
        .to_string();
    let named = number_after(&line, "at change ");
    assert!(named.is_some_and(|c| c >= at), "{line}");
    assert!(line.contains("\"nodes\": 1 rows, digest "), "{line}");
    assert!(line.contains(" there, 1 rows, digest "), "{line}");
    assert!(!line.contains("\"tenants\""), "{line}");
    assert_eq!(compared_at(&standby, at), "differs");
    let mismatched = metric(standby.port, "fennec_replica_comparisons_mismatched_total");
    assert!(mismatched.unwrap() >= 1.0, "{mismatched:?}");
    // Nothing repaired, and still following.
    assert!(
        status_of(standby.port).contains("\"role\":\"replica\""),
        "{}",
        status_of(standby.port)
    );
    drop((standby, primary, files));
}

/// `--replica-compare 0` on a standby router asks its primary nothing,
/// while one beside it started after it asks within its second; a primary
/// router answering 404 as 0.2.0's does is said once, and the standby goes
/// on, answering.
#[test]
fn a_standby_router_told_0_asks_nothing_and_an_older_primary_is_said_once() {
    let (port, asked) = crate::older::primary();
    let files = Files(dir_file("cmp-old", "x").parent().unwrap().to_path_buf());
    let upstream = format!("http://127.0.0.1:{port}");
    let standby = |name: &str, token: &str, every: &str| {
        let file = dir_file("cmp-old", name);
        crate::api_dump::listening(
            Path::new(BIN),
            &[
                "--listen",
                "127.0.0.1:0",
                "--directory",
                file.to_str().unwrap(),
                "--token",
                ADMIN,
                "--replication-token",
                token,
                "--replica-of",
                &upstream,
                "--replica-compare",
                every,
            ],
        )
    };
    let quiet = standby("off.fennec", "token-of-the-standby-told-0", "0");
    let asking = standby("on.fennec", "token-of-the-standby-told-1", "1");
    assert!(
        logged(&asking, "answers no digest (404"),
        "{}",
        asking.log.lock().unwrap()
    );
    assert_eq!(
        *asked.lock().unwrap(),
        ["token-of-the-standby-told-1"],
        "asked by the standby told 0, or twice"
    );
    let (status, body) = call(
        asking.port,
        "GET",
        "/_replication/status",
        "",
        Some("token-of-the-standby-told-1"),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""result":"unanswered""#), "{body}");
    let (status, body) = call(
        quiet.port,
        "GET",
        "/_replication/status",
        "",
        Some("token-of-the-standby-told-0"),
    );
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("\"compared\""), "{body}");
    assert_eq!(
        asking
            .log
            .lock()
            .unwrap()
            .matches("answers no digest")
            .count(),
        1
    );
    drop((quiet, asking, files));
}
