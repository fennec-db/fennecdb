//! A region keeping its own directory (`fennec-shard --region`): its router
//! leases its nodes and fails them over with no word from any other region,
//! so a region cut off from the global router goes on taking writes and
//! fails a node over in itself -- never with two nodes taking one tenant's
//! writes -- while what needs every region, a create or a move across, is
//! refused until the regions reach each other again.
//!
//! The global router stands in eu, us keeps its own directory. Every link
//! between the two goes through a proxy the test cuts: us's router reaching
//! the global one (its copy of the global directory, the changes it sends
//! there), the eu routers reaching us's (the relays, the changes they ask
//! of it). A node of us is reached through a proxy too, which cuts it off
//! from its region's router while its own clients still reach it.

#[path = "gate.rs"]
mod gate;
#[allow(dead_code)]
#[path = "refusing.rs"]
mod refusing;

use fennec_http::replication::{fresh_id, Follower, Replication};
use fennec_http::tenants::{Replicated, Tenants};
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const ROOT: &str = "routers-token";
/// The global entry's token (`--entry-token`): a home is named to the
/// entry alone, which names its client under it.
const ENTRY: &str = "the-global-entrys-token";
const DIRS: &str = "directory-replication";
const REPL: &str = "tenant-replication";
/// The lease the routers grant. A renewal comes every third of it, and a
/// loaded machine has to be late by two of them for a node to stop: at 600
/// ms one came 499 ms late beside eight busy loops (`leases.rs`).
const TERM: Duration = Duration::from_secs(3);

struct Node {
    port: u16,
    dir: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(tag: &str) -> Node {
    let dir = std::env::temp_dir().join(format!("fennec-rl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    serving(tag, dir)
}

/// `n`, made under `tag`, killed and started again at another port: a node
/// over its files as they are, the same ones by a second name each, since a
/// copy is another file to a tenant's identity.
fn started_again(n: &Node, tag: &str) -> Node {
    let dir = PathBuf::from(format!("{}-again", n.dir.display()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(&n.dir).unwrap().flatten() {
        // The lock goes with the process that held it.
        if !e.path().to_string_lossy().ends_with(".lock") {
            std::fs::hard_link(e.path(), dir.join(e.file_name())).unwrap();
        }
    }
    serving(tag, dir)
}

fn serving(tag: &str, dir: PathBuf) -> Node {
    let tenants = Tenants::new(&dir)
        .unwrap()
        .with_replication(Replicated {
            token: REPL.into(),
            buffer: 8 << 20,
            upstream: None,
            sync_on_write: true,
        })
        .with_lease();
    let cfg = fennec_http::Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some(format!("adm-{tag}")),
        sync_on_write: true,
        // It asks no token, and a request another region's router relayed,
        // or the entry named the client of, is the network's: a node asking
        // none answers it only under `--insecure`.
        insecure: true,
        ..fennec_http::Config::default()
    };
    let server = fennec_http::Server::with_tenants(Arc::new(tenants), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, dir }
}

/// A TCP proxy: cut, it drops what it carries and refuses every connection
/// after, until healed.
struct Proxy {
    addr: String,
    cut: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Proxy {
    fn to(port: u16) -> Proxy {
        let target = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let cut = Arc::new(AtomicBool::new(false));
        let open = Arc::new(Mutex::new(Vec::new()));
        let (flag, streams) = (Arc::clone(&cut), Arc::clone(&open));
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                if flag.load(Ordering::SeqCst) {
                    let _ = client.shutdown(Shutdown::Both);
                    continue;
                }
                let Ok(server) = TcpStream::connect(&target) else {
                    continue;
                };
                let mut held = streams.lock().unwrap();
                held.push(client.try_clone().unwrap());
                held.push(server.try_clone().unwrap());
                drop(held);
                let (a, b) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                std::thread::spawn(move || copy(a, b));
                std::thread::spawn(move || copy(server, client));
            }
        });
        Proxy { addr, cut, open }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn cut(&self) {
        self.cut.store(true, Ordering::SeqCst);
        for s in self.open.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn heal(&self) {
        self.cut.store(false, Ordering::SeqCst);
    }
}

fn copy(mut from: TcpStream, mut to: TcpStream) {
    let _ = std::io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
}

struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files(tag: &str) -> Files {
    let d = std::env::temp_dir().join(format!("fennec-rl-dirs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Files(d)
}

/// A directory file a router serves to its standbys: its own primary's, or
/// following `upstream`. The database and the follower, not yet started.
fn directory(
    path: &Path,
    upstream: Option<&str>,
) -> (Arc<RwLock<fennec_core::prelude::Database>>, Replication2) {
    let (mut db, feed) = fennec_http::replication::open(path.to_str().unwrap(), 8 << 20).unwrap();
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
    let follower = upstream.map(|url| {
        let f = Follower::new(
            url,
            DIRS.into(),
            Arc::clone(&db),
            Some(Arc::clone(&feed)),
            true,
        )
        .unwrap();
        f.start("fennec-test-follower".into()).unwrap();
        f
    });
    (db, Replication2 { feed, follower })
}

struct Replication2 {
    feed: Arc<fennec_http::replication::Feed>,
    follower: Option<Arc<Follower>>,
}

impl Replication2 {
    fn into_replication(self) -> Arc<Replication> {
        Replication::new(Some(DIRS.into()), Some(self.feed), self.follower)
    }
}

fn config(region: Option<&str>, global: Option<String>) -> Config {
    Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        entry_token: Some(ENTRY.into()),
        // Bounds every call the routers make, the relays among them: short,
        // a create relayed through a loaded machine came back 503.
        upstream_timeout: Duration::from_secs(60),
        replicas: true,
        auto_failover: Some(TERM),
        region: region.map(str::to_string),
        global: global.into_iter().collect(),
        ..Config::default()
    }
}

/// Serves `router` and starts its leasing: its port.
fn serve(router: Arc<Router>, leasing: bool) -> u16 {
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    if leasing {
        router.start_leasing().unwrap();
    }
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    port
}

/// The global router over a directory of its own at `path`, or, with
/// `follows`, a standby of the one at that URL; the directory's database,
/// for a test to make its writes fail, and its replication, for a router
/// started again over it.
fn global_router(
    path: &Path,
    follows: Option<&str>,
) -> (
    Arc<Router>,
    u16,
    Arc<RwLock<fennec_core::prelude::Database>>,
    Arc<Replication>,
) {
    let (db, repl) = directory(path, follows);
    let dir = Directory::load(Arc::clone(&db)).unwrap();
    let repl = repl.into_replication();
    let router = Router::replicated(dir, config(None, None), Arc::clone(&repl));
    let port = serve(Arc::clone(&router), follows.is_none());
    (router, port, db, repl)
}

/// Region `region`'s router over its own directory at `path` -- following
/// `follows` where it is a standby of the one keeping it -- with a copy of
/// the global directory followed from `global`. Not `leasing`, its rounds
/// are the test's to run, and its lease long: no grant lapses between two
/// steps of a test on a loaded machine.
fn region_router(
    region: &str,
    path: &Path,
    follows: Option<&str>,
    global: &str,
    leasing: bool,
) -> (
    Arc<Router>,
    u16,
    Arc<RwLock<fennec_core::prelude::Database>>,
) {
    let (db, repl) = directory(path, follows);
    let dir = Directory::load(Arc::clone(&db)).unwrap();
    let (gdb, grepl) = directory(&path.with_extension("global.fennec"), Some(global));
    let gdir = Directory::load(gdb).unwrap();
    // The global copy's follower runs on a thread of its own, which holds
    // it; only the region's own directory is served to standbys.
    drop(grepl);
    let mut cfg = config(Some(region), Some(global.to_string()));
    if !leasing {
        cfg.auto_failover = Some(Duration::from_secs(600));
    }
    let router = Router::regional(dir, cfg, Some(repl.into_replication()), gdir).unwrap();
    let port = serve(Arc::clone(&router), leasing);
    (router, port, db)
}

fn call(port: u16, method: &str, target: &str, body: &str, auth: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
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

fn shard(port: u16, method: &str, target: &str, body: &str) -> (u16, String) {
    call(port, method, target, body, Some(ROOT))
}

fn query(port: u16, tenant: &str, sql: &str) -> (u16, String) {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, sql);
    body.push('}');
    call(port, "POST", &format!("/t/{tenant}/query"), &body, None)
}

/// A count of `tenant`'s notes through the router at `port`, asking for the
/// tenant's home region (`Fennec-Home`) as the global entry does, its
/// client named (`Fennec-Client`), or not asking: the status and the region
/// the answer names.
fn home(port: u16, tenant: &str, ask: bool) -> (u16, Option<String>) {
    let asked = match ask {
        true => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                .to_string();
            let mark = fennec_http::audit::EntryKey::new(ENTRY).mark("127.0.0.1", &secs);
            let mark = std::str::from_utf8(&mark).unwrap();
            format!("Fennec-Client: 127.0.0.1 {secs} {mark}\r\nFennec-Home: 1\r\n")
        }
        false => String::new(),
    };
    home_with(port, tenant, &asked)
}

/// [`home`], `asked` the request's headers.
fn home_with(port: u16, tenant: &str, asked: &str) -> (u16, Option<String>) {
    let body = r#"{"query":"get notes count"}"#;
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    write!(
        s,
        "POST /t/{tenant}/query HTTP/1.1\r\nHost: localhost\r\n{asked}Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let head = out.split_once("\r\n\r\n").map_or(out.as_str(), |(h, _)| h);
    let values = |name: &str| -> Vec<&str> {
        head.lines()
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .collect()
    };
    let named = values("fennec-home");
    assert!(named.len() <= 1, "one home named at most: {head}");
    // Every answer a router writes carries its mark, once: a relayed one
    // the relaying router's.
    assert_eq!(values("fennec-shard"), ["1"], "{head}");
    (
        out[9..12].parse().unwrap(),
        named.first().map(|v| v.to_string()),
    )
}

/// Waits until `check` holds, 60 s at most: a bound on something that must
/// happen, never on how soon.
fn until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The global router and its standby in eu, with eu1; us's router keeping
/// us's directory, with us1 and us2, each reached through a proxy; the
/// links between eu and us through proxies. Returned in a struct so nothing
/// is dropped while the test runs.
struct World {
    _files: Files,
    /// What its nodes are named after: us1's admin token is `adm-<tag>-us1`.
    tag: String,
    eu1: Node,
    /// us1 and us2.
    us_nodes: [Node; 2],
    /// Each, as us's router and the other reach it.
    us_links: [Proxy; 2],
    /// The global router, as us reaches it.
    to_global: Proxy,
    /// us's router, as eu reaches it.
    to_us: Proxy,
    global: u16,
    /// The global router's directory's database.
    global_db: Arc<RwLock<fennec_core::prelude::Database>>,
    /// The global router, and its directory's replication, which a router
    /// started again over the directory serves on.
    global_router: Arc<Router>,
    global_repl: Arc<Replication>,
    standby: u16,
    us: u16,
    /// us's router's directory's database.
    us_db: Arc<RwLock<fennec_core::prelude::Database>>,
}

impl World {
    fn new(tag: &str) -> World {
        let files = files(tag);
        let eu1 = node(&format!("{tag}-eu1"));
        let us_nodes = [1, 2].map(|i| node(&format!("{tag}-us{i}")));
        let us_links = [0, 1].map(|i| Proxy::to(us_nodes[i].port));
        let (global_at, global, global_db, global_repl) =
            global_router(&files.0.join("global.fennec"), None);
        let to_global = Proxy::to(global);
        let (_, standby, _, _) = global_router(
            &files.0.join("standby.fennec"),
            Some(&format!("http://127.0.0.1:{global}")),
        );
        let (_, us, us_db) = region_router(
            "us",
            &files.0.join("us.fennec"),
            None,
            &to_global.url(),
            true,
        );
        let to_us = Proxy::to(us);

        // eu's node, the global directory's; us keeps its own directory,
        // whose nodes the global router hands to us's router.
        let body = format!(
            r#"{{"addr":"127.0.0.1:{}","token":"adm-{tag}-eu1","region":"eu","zone":"eu-a"}}"#,
            eu1.port
        );
        let (status, answer) = shard(global, "PUT", "/_shard/nodes/eu1", &body);
        assert_eq!(status, 201, "{answer}");
        let body = format!(r#"{{"routers":["{}"]}}"#, to_us.url());
        let (status, answer) = shard(global, "PUT", "/_shard/regions/us", &body);
        assert_eq!(status, 200, "{answer}");
        for (i, zone) in ["us-a", "us-b"].iter().enumerate() {
            let (name, addr) = (format!("us{}", i + 1), &us_links[i].addr);
            let body = format!(
                r#"{{"addr":"{addr}","token":"adm-{tag}-{name}","region":"us","zone":"{zone}"}}"#
            );
            let (status, answer) = shard(global, "PUT", &format!("/_shard/nodes/{name}"), &body);
            assert_eq!(status, 201, "{name}: {answer}");
        }
        World {
            _files: files,
            tag: tag.to_string(),
            eu1,
            us_nodes,
            us_links,
            to_global,
            to_us,
            global,
            global_db,
            global_router: global_at,
            global_repl,
            standby,
            us,
            us_db,
        }
    }

    /// The global router started again over its directory, as a process
    /// started after one killed: the one before stopped at a move's step
    /// (`Router::stop_moves_at`) -- its leasing and repairs ended -- and
    /// asked nothing more. Its successor finishes the move at its start.
    /// us reaches the directory's changes through the one before, which
    /// serves the same file's.
    fn restart_global(&mut self) {
        let dir = Directory::load(Arc::clone(&self.global_db)).unwrap();
        let router = Router::replicated(dir, config(None, None), Arc::clone(&self.global_repl));
        self.global = serve(Arc::clone(&router), true);
        self.global_router = router;
    }

    /// Whether the global router has finished `tenant`'s move: no note of
    /// it left, then nothing holding its claim. The finish drops the note
    /// in the flip and goes on with the lease, the copies and the replica
    /// under the claim: waited for by the note alone, a move after it was
    /// refused 409, the claim still held.
    fn move_finished(&self, tenant: &str) -> bool {
        !self.globally(tenant).1 && !self.global_router.claimed(tenant)
    }

    /// Where the global directory has `tenant` -- its node, or `@<region>`
    /// -- and whether a move of it is noted and not finished.
    fn globally(&self, tenant: &str) -> (Option<String>, bool) {
        let d = Directory::load(Arc::clone(&self.global_db)).unwrap();
        let at = (d.placement(tenant).map(|p| p.node.clone()))
            .or_else(|| d.home(tenant).map(|r| format!("@{r}")));
        (at, d.move_of(tenant).is_some())
    }

    /// The node us's directory places `tenant` on.
    fn in_us(&self, tenant: &str) -> Option<String> {
        let d = Directory::load(Arc::clone(&self.us_db)).unwrap();
        d.placement(tenant).map(|p| p.node.clone())
    }

    /// Which nodes hold a file of `tenant`: eu1, us1, us2.
    fn files_of(&self, tenant: &str) -> [bool; 3] {
        let held = |i| self.lineage_on(i, tenant).0 == 200;
        [
            self.eu1.dir.join(format!("{tenant}.fennec")).exists(),
            held(0),
            held(1),
        ]
    }

    /// Whether eu1's lease names `tenant` alone (`GET /_admin/lease`'s
    /// epoch): the list the global router grants eu1 once it places the
    /// tenant there, before which eu1 answers a write to it 503.
    fn eu1_leases(&self, tenant: &str) -> bool {
        let token = format!("adm-{}-eu1", self.tag);
        let (status, lease) = call(self.eu1.port, "GET", "/_admin/lease", "", Some(&token));
        assert_eq!(status, 200, "{lease}");
        let epoch = fennec_shard::lease::epoch_of(&[tenant.to_string()]);
        lease.contains(&format!("\"epoch\":\"{epoch}\""))
    }

    /// A gauge of the router at `port`'s scrape.
    fn gauge(&self, port: u16, name: &str) -> String {
        let (_, scrape) = shard(port, "GET", "/_metrics", "");
        let line = format!("{name} ");
        scrape
            .lines()
            .find_map(|l| l.strip_prefix(&line))
            .map(str::to_string)
            .unwrap_or_else(|| panic!("no {name} in {scrape}"))
    }

    /// eu and us cut off from each other.
    fn partition(&self) {
        self.to_global.cut();
        self.to_us.cut();
    }

    fn heal(&self) {
        self.to_global.heal();
        self.to_us.heal();
    }

    /// What us's node `i` (0 for us1) says of its file of `tenant` (`GET
    /// /_admin/tenants/<t>/lineage`): the status, and the body naming its
    /// lineage and whether it is `ready`.
    fn lineage_on(&self, i: usize, tenant: &str) -> (u16, String) {
        let token = format!("adm-{}-us{}", self.tag, i + 1);
        let target = format!("/_admin/tenants/{tenant}/lineage");
        call(self.us_nodes[i].port, "GET", &target, "", Some(&token))
    }

    /// Waits until us's router places `tenant` with a copy a failover
    /// promotes -- of its primary's lineage, and ready: it has heard from
    /// that primary since it was told to follow it -- and answers which of
    /// us's nodes holds the primary (0 for us1). A copy that has not taken
    /// its primary's image is of a lineage of its own. And where us's router
    /// failed the tenant over during the setup -- a renewal two thirds of a
    /// lease late on a loaded machine -- the copy is the old primary's file,
    /// made to follow the new one by the repair once its node answered
    /// again, which lacks the history the new primary forked at until it has
    /// heard from it. Its node refuses to promote either (409,
    /// `tenants::Expected`), and the tenant stays on the node the test cuts
    /// off. Read off the directory each time, as that failover moves both.
    fn replicated(&self, tenant: &str) -> usize {
        let on = |shown: &str, key: &str| {
            let name = shown
                .split(&format!("\"{key}\":\""))
                .nth(1)?
                .split('"')
                .next()?;
            match name {
                "us1" => Some(0),
                "us2" => Some(1),
                _ => None,
            }
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let (_, shown) = shard(self.us, "GET", &format!("/_shard/tenants/{tenant}"), "");
            let mut told = format!("us's router placed it {shown}");
            if let (Some(p), Some(r)) = (on(&shown, "node"), on(&shown, "replica")) {
                let (status, theirs) = self.lineage_on(p, tenant);
                let (copy_status, ours) = self.lineage_on(r, tenant);
                let lineage = theirs
                    .split("\"lineage\":\"")
                    .nth(1)
                    .and_then(|l| l.split('"').next());
                if status == 200
                    && copy_status == 200
                    && lineage.is_some_and(|l| ours.contains(&format!("\"lineage\":\"{l}\"")))
                    && ours.contains("\"ready\":true")
                {
                    return p;
                }
                told = format!(
                    "{told}; its copy on us{} answered {copy_status} {ours}, its primary on us{} \
                     {status} {theirs}",
                    r + 1,
                    p + 1
                );
            }
            assert!(
                Instant::now() < deadline,
                "{tenant} never had a copy that took its primary's image and heard from it, so \
                 no failover would promote it: {told}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_region_cut_off_keeps_writing_and_fails_over_inside_itself() {
    let w = World::new("cut");
    // us's nodes went to its router's directory, not the global one.
    let (_, nodes) = shard(w.global, "GET", "/_shard/nodes", "");
    assert!(nodes.contains("eu1") && !nodes.contains("us1"), "{nodes}");
    let (_, nodes) = shard(w.us, "GET", "/_shard/nodes", "");
    assert!(nodes.contains("us1") && nodes.contains("us2"), "{nodes}");
    // A node name the global directory holds, asked of us's router, goes to
    // the global router: there is one eu1, eu's.
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    let body = format!(
        r#"{{"addr":"127.0.0.1:{}","token":"adm-cut-eu1"}}"#,
        w.eu1.port
    );
    let (status, answer) = shard(w.us, "PUT", "/_shard/nodes/eu1", &body);
    assert_eq!(status, 201, "{answer}");
    let (_, nodes) = shard(w.us, "GET", "/_shard/nodes", "");
    assert!(!nodes.contains("eu1"), "{nodes}");

    // A tenant made in us through the global router: its name taken there,
    // its placement us's.
    let (status, body) = shard(
        w.global,
        "PUT",
        "/_shard/tenants/acme",
        r#"{"region":"us","node":"us1","schema":"create collection notes (title text)"}"#,
    );
    assert_eq!(status, 201, "{body}");
    assert!(body.contains(r#""replica_on":"us2""#), "{body}");
    let (status, body) = shard(
        w.global,
        "PUT",
        "/_shard/tenants/beta",
        r#"{"region":"eu","schema":"create collection notes (title text)"}"#,
    );
    assert_eq!(status, 201, "{body}");
    // A name taken in one region is taken in every other.
    let (status, body) = shard(
        w.global,
        "PUT",
        "/_shard/tenants/acme",
        r#"{"region":"eu"}"#,
    );
    assert_eq!(status, 409, "{body}");

    // acme is written through any router: us's, the global one, its standby.
    assert_eq!(query(w.us, "acme", r#"put notes {title: "us"}"#).0, 200);
    let (status, body) = query(w.global, "acme", r#"put notes {title: "eu"}"#);
    assert_eq!(status, 200, "{body}");
    until("the standby's directory arrives", || {
        query(w.standby, "acme", r#"put notes {title: "standby"}"#).0 == 200
    });
    // The global directory names its region and no node; us's router has
    // the placement.
    let (_, list) = shard(w.global, "GET", "/_shard/tenants", "");
    assert!(
        list.contains(r#"{"name":"acme","state":"active","region":"us"}"#),
        "{list}"
    );
    let (_, acme) = shard(w.global, "GET", "/_shard/tenants/acme", "");
    assert!(acme.contains(r#""node":"us"#), "{acme}");

    // eu and us cut off from each other.
    w.partition();
    let cut = Instant::now();
    // From eu, us's tenant is out of reach, and the answer says to ask again.
    let (status, body) = query(w.global, "acme", r#"put notes {title: "lost"}"#);
    assert!(status == 502 || status == 503, "{status} {body}");
    // Past every lease granted before the cut, us goes on writing: its
    // leases come from its own router. A sleep never ends early.
    std::thread::sleep(TERM + TERM / 10);
    until("us writes acme with eu cut off", || {
        query(w.us, "acme", r#"put notes {title: "cut off"}"#).0 == 200
    });
    assert!(cut.elapsed() > TERM);
    // eu goes on writing its own.
    assert_eq!(query(w.global, "beta", r#"put notes {title: "eu"}"#).0, 200);

    // What needs both regions is refused, nothing done by half: a move
    // across, a create in us -- through either router.
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/beta/move",
        r#"{"region":"us"}"#,
    );
    assert_eq!(status, 503, "{body}");
    let (status, written) = query(w.global, "beta", r#"put notes {title: "thawed"}"#);
    if status != 200 {
        // Which refusal it was: beta left frozen on eu1, or placed `moving`
        // still, or eu1's lease lapsed -- each its own cause.
        let tok = format!("adm-{}-eu1", w.tag);
        let open = call(w.eu1.port, "GET", "/_admin/open", "", Some(&tok)).1;
        let lease = call(w.eu1.port, "GET", "/_admin/lease", "", Some(&tok)).1;
        let placed = shard(w.global, "GET", "/_shard/tenants/beta", "").1;
        panic!(
            "the move was undone ({body}), but beta's write answered {status} {written}; \
             eu1 holds {open} under the lease {lease}, and the directory places it {placed}"
        );
    }
    let (status, body) = shard(
        w.global,
        "PUT",
        "/_shard/tenants/gamma",
        r#"{"region":"us"}"#,
    );
    assert_eq!(status, 503, "{body}");
    let (status, body) = shard(w.us, "PUT", "/_shard/tenants/delta", "");
    assert_eq!(status, 503, "{body}");
    let (_, list) = shard(w.global, "GET", "/_shard/tenants", "");
    assert!(!list.contains("gamma") && !list.contains("delta"), "{list}");

    // acme's node cut off from its region's router; its own clients still
    // reach it. It stops taking writes before us's router promotes acme's
    // replica -- inside us, with eu out of reach. Its node is read here,
    // once its copy is one the failover promotes: a machine loaded enough
    // to leave a renewal two thirds of a lease late has us's router fail
    // acme over on its own before, as it must.
    let p = w.replicated("acme");
    let (old, new) = (&w.us_nodes[p], format!(r#""node":"us{}""#, 2 - p));
    w.us_links[p].cut();
    let (mut fenced, mut promoted, mut unknown) = (None, None, false);
    let what = format!("us{} fenced and acme promoted on us{}", p + 1, 2 - p);
    until(&what, || {
        let (direct, body) = query(old.port, "acme", r#"put notes {title: "direct"}"#);
        match direct {
            200 => assert!(
                promoted.is_none(),
                "the old node wrote acme after the new took it"
            ),
            // Its lease lapsed, or -- a grant landing as the link was cut
            // -- names acme no more: the fence either way.
            503 => {
                assert!(
                    body.contains("lease") || body.contains("another node"),
                    "{body}"
                );
                fenced.get_or_insert_with(Instant::now);
            }
            // Landed while the lease ran and answered once it had lapsed --
            // its wait for the replica's cut stream a second -- so not a
            // success, which the replica promoted may never have had. One
            // at the most, before the fence: every write after is fenced.
            500 => {
                assert!(body.contains(r#""outcome":"unknown""#), "{body}");
                assert!(
                    !unknown && fenced.is_none(),
                    "a second unknown outcome, or one after the fence: {body}"
                );
                unknown = true;
            }
            other => panic!("us{} answered {other}: {body}", p + 1),
        }
        if promoted.is_none() && query(w.us, "acme", r#"put notes {title: "failed over"}"#).0 == 200
        {
            let (_, acme) = shard(w.us, "GET", "/_shard/tenants/acme", "");
            if acme.contains(&new) {
                promoted = Some(Instant::now());
            }
        }
        fenced.is_some() && promoted.is_some()
    });
    assert!(
        fenced.unwrap() < promoted.unwrap(),
        "the old node stopped after the new took acme"
    );
    // Both written: one refuses.
    let (status, body) = query(old.port, "acme", r#"put notes {title: "stale"}"#);
    assert_eq!(status, 503, "{body}");
    assert_eq!(query(w.us, "acme", r#"put notes {title: "us2"}"#).0, 200);

    // The regions reach each other again: every router sends acme where us
    // failed it over, having been told nothing.
    w.heal();
    for (router, name) in [(w.global, "global"), (w.standby, "standby"), (w.us, "us")] {
        until(&format!("{name} writes acme on us2"), || {
            let (status, _) = query(router, "acme", &format!(r#"put notes {{title: "{name}"}}"#));
            status == 200
        });
        let (_, rows) = query(
            router,
            "acme",
            r#"get notes where title = "failed over" count"#,
        );
        assert!(rows.contains('1'), "{name}: {rows}");
    }
    let (_, acme) = shard(w.global, "GET", "/_shard/tenants/acme", "");
    assert!(acme.contains(&new), "{acme}");
    let (status, body) = query(old.port, "acme", r#"put notes {title: "stale"}"#);
    assert_ne!(status, 200, "the old primary took a write: {body}");

    // And the move refused under the partition goes through.
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/beta/move",
        r#"{"region":"us"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains(r#""region":"us""#) && body.contains(r#""source_removed":true"#),
        "{body}"
    );
    for router in [w.global, w.us] {
        until("beta written in us", || {
            query(router, "beta", r#"put notes {title: "moved"}"#).0 == 200
        });
    }
    let (_, rows) = query(w.us, "beta", r#"get notes where title = "thawed" count"#);
    assert!(rows.contains('1'), "beta's rows came with it: {rows}");
    let (_, held) = call(
        w.eu1.port,
        "GET",
        "/_admin/tenants",
        "",
        Some("adm-cut-eu1"),
    );
    assert!(!held.contains("beta"), "{held}");
    let (_, list) = shard(w.global, "GET", "/_shard/tenants?region=us", "");
    assert!(list.contains("acme") && list.contains("beta"), "{list}");

    // Back to eu: out of us's directory, into the global one.
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/beta/move",
        r#"{"region":"eu"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""to":"eu1""#), "{body}");
    until("beta written in eu through us's router", || {
        query(w.us, "beta", r#"put notes {title: "home"}"#).0 == 200
    });
    let (_, beta) = shard(w.us, "GET", "/_shard/tenants/beta", "");
    assert!(beta.contains(r#""node":"eu1""#), "{beta}");

    // A delete through us's router goes by the global one.
    let (status, body) = shard(w.us, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    let (status, _) = shard(w.global, "GET", "/_shard/tenants/acme", "");
    assert_eq!(status, 404);
}

/// A request asking for its tenant's home (`Fennec-Home`) is told the
/// region of the node it reached, by whichever router it was sent to --
/// the one placing the tenant, or one relaying it there, which names
/// nothing of its own -- and after a move across, the region it went to;
/// and so is it where the placing router cannot reach the node. One that
/// does not ask is told nothing: the global entry
/// (integrations/cloudflare/entry) learns where to send a tenant from it.
/// Nor is one whose asker the routers cannot vouch for: the entry names
/// its client under `--entry-token`. Every answer carries the router's
/// mark (`Fennec-Shard`).
#[test]
fn a_tenants_home_is_named_to_a_request_asking_for_it() {
    let w = World::new("home");
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    for (tenant, region) in [("acme", "us"), ("beta", "eu")] {
        let body =
            format!(r#"{{"region":"{region}","schema":"create collection notes (title text)"}}"#);
        let (status, answer) = shard(w.global, "PUT", &format!("/_shard/tenants/{tenant}"), &body);
        assert_eq!(status, 201, "{tenant}: {answer}");
    }
    let us = Some("us".to_string());
    let eu = Some("eu".to_string());
    // us's tenant: placed by us's router, relayed to it by the global one.
    assert_eq!(home(w.us, "acme", true), (200, us.clone()));
    assert_eq!(home(w.global, "acme", true), (200, us.clone()));
    assert_eq!(home(w.global, "acme", false), (200, None));
    assert_eq!(home(w.us, "acme", false), (200, None));
    // Asked by a caller no router can vouch for -- no entry's mark -- the
    // home is named to no one, and a relaying router asks none of the
    // home's router for it: it told a caller holding nothing which names
    // were tenants, and where.
    assert_eq!(home_with(w.us, "acme", "Fennec-Home: 1\r\n"), (200, None));
    assert_eq!(
        home_with(w.global, "acme", "Fennec-Home: 1\r\n"),
        (200, None)
    );
    until("the standby's directory arrives", || {
        home(w.standby, "acme", true) == (200, us.clone())
    });
    // eu's, placed by the global directory: by the global router, and by
    // us's router from its copy of it, which forwards to the node itself.
    assert_eq!(home(w.global, "beta", true), (200, eu.clone()));
    until("us's copy places beta", || {
        home(w.us, "beta", true) == (200, eu.clone())
    });
    // A tenant no directory holds: the router's own 404, naming nothing.
    assert_eq!(home(w.global, "nobody", true), (404, None));
    // us's nodes out of its router's reach: its 502 names the home it
    // could not reach, through the global router too -- a home's answer,
    // which the entry tries no other region after.
    for link in &w.us_links {
        link.cut();
    }
    assert_eq!(home(w.us, "acme", true), (502, us.clone()));
    assert_eq!(home(w.global, "acme", true), (502, us.clone()));
    for link in &w.us_links {
        link.heal();
    }
    until("us reaches its nodes again", || {
        home(w.us, "acme", true) == (200, us.clone())
    });

    // acme moved across to eu: every router names eu from then on.
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"eu"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(home(w.global, "acme", true), (200, eu.clone()));
    until("us's router sends acme to eu", || {
        home(w.us, "acme", true) == (200, eu.clone())
    });
}

/// us's router lost -- cut off, say, and its standby promoted over it --
/// and still running: the nodes the promoted one leases refuse the old
/// one's grants and its promotions, so the two never lease a node at once.
#[test]
fn a_promoted_region_router_fences_the_one_before_it_at_its_nodes() {
    let files = files("fence");
    let us1 = node("fence-us1");
    let (_, global, _, _) = global_router(&files.0.join("global.fennec"), None);
    let global_url = format!("http://127.0.0.1:{global}");
    let (a, a_port, _) = region_router("us", &files.0.join("a.fennec"), None, &global_url, false);
    let (b, b_port, _) = region_router(
        "us",
        &files.0.join("b.fennec"),
        Some(&format!("http://127.0.0.1:{a_port}")),
        &global_url,
        false,
    );
    let routers =
        format!(r#"{{"routers":["http://127.0.0.1:{a_port}","http://127.0.0.1:{b_port}"]}}"#);
    let (status, body) = shard(global, "PUT", "/_shard/regions/us", &routers);
    assert_eq!(status, 200, "{body}");
    let body = format!(
        r#"{{"addr":"127.0.0.1:{}","token":"adm-fence-us1"}}"#,
        us1.port
    );
    let (status, answer) = shard(a_port, "PUT", "/_shard/nodes/us1", &body);
    assert_eq!(status, 201, "{answer}");
    let (status, answer) = shard(
        global,
        "PUT",
        "/_shard/tenants/acme",
        r#"{"region":"us","schema":"create collection notes (title text)"}"#,
    );
    assert_eq!(status, 201, "{answer}");
    assert_eq!(query(global, "acme", r#"put notes {title: "one"}"#).0, 200);
    let lease = || call(us1.port, "GET", "/_admin/lease", "", Some("adm-fence-us1")).1;
    assert!(
        lease().contains(r#""authority":"us","term":1"#),
        "{}",
        lease()
    );
    // b follows a's directory, and refuses its changes until promoted.
    until("b's directory arrives", || {
        shard(b_port, "GET", "/_shard/tenants", "")
            .1
            .contains("acme")
    });
    let (status, body) = shard(b_port, "PUT", "/_shard/nodes/us1", &body);
    assert_eq!(status, 409, "{body}");

    // b promoted: its term is 2, and its first grant fences a at us1.
    let (status, body) = call(b_port, "POST", "/_replication/promote", "", Some(DIRS));
    assert_eq!(status, 200, "{body}");
    let (_, region) = shard(b_port, "GET", "/_shard/region", "");
    assert!(
        region.contains(r#""region":"us","following":false,"term":2"#),
        "{region}"
    );
    b.lease_round();
    assert!(lease().contains(r#""term":2"#), "{}", lease());
    a.lease_round();
    assert!(
        lease().contains(r#""term":2"#),
        "a took us1 back: {}",
        lease()
    );
    // a's grant and a's promotion, as a sends them, refused by name.
    let (_, a_region) = shard(a_port, "GET", "/_shard/region", "");
    let history = a_region
        .split("\"history\":\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    let grant = format!(
        r#"{{"ms":60000,"epoch":"x","primaries":["acme"],"authority":"us","term":1,"history":"{history}"}}"#
    );
    let (status, body) = call(
        us1.port,
        "POST",
        "/_admin/lease",
        &grant,
        Some("adm-fence-us1"),
    );
    assert_eq!(status, 409, "{body}");
    assert!(
        body.contains(r#""held_by":{"authority":"us","term":2"#),
        "{body}"
    );
    let mut s = TcpStream::connect(("127.0.0.1", us1.port)).unwrap();
    write!(
        s,
        "POST /_admin/tenants/acme/promote HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer \
         adm-fence-us1\r\nFennec-Lease-Holder: us 1 {history}\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 409"), "{out}");
    // b leases it, and acme takes writes through it.
    let (status, body) = query(b_port, "acme", r#"put notes {title: "two"}"#);
    assert_eq!(status, 200, "{body}");
}

/// Event `id` for order `order` to `tenant`'s hook `stripe` through the
/// router at `port`, signed as Stripe signs one under `secret`: its status,
/// body and whether it was answered from its key.
fn hook_event(port: u16, tenant: &str, secret: &str, id: &str, order: &str) -> (u16, String, bool) {
    let body = format!(r#"{{"id":"{id}","order":"{order}"}}"#);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mac = fennec_http::crypto::hmac_sha256(secret.as_bytes(), format!("{t}.{body}").as_bytes());
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    write!(
        s,
        "POST /t/{tenant}/_hooks/stripe HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Stripe-Signature: t={t},v1={hex}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    (
        out[9..12].parse().unwrap(),
        body.to_string(),
        head.contains("Idempotent-Replayed: true"),
    )
}

/// The version of the hook secrets a node at `dir` keeps for `tenant`,
/// read from the line its sidecar names it on: none where it keeps none.
fn hooks_version(dir: &Path, tenant: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(format!("{tenant}.hooks"))).ok()?;
    let line = text.lines().nth(1)?;
    Some(line.strip_prefix("version ")?.to_string())
}

/// A tenant of a region keeping its own directory: its hook secrets set
/// through the global router, relayed to its region's router, which sends
/// them to its primary and its replica; an event to it through the global
/// router taken once; and a move across regions carrying the set to its
/// target before the flip, router to router -- the keys of its events
/// with its image, so an event sent again is answered from its key there.
#[test]
fn a_tenants_hook_secrets_go_with_it_across_regions() {
    let w = World::new("hooks");
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    let body =
        r#"{"region":"us","schema":"create collection orders (ref text @hash, status text)"}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme", body);
    assert_eq!(status, 201, "{answer}");
    for q in [
        "put orders {ref: 'o-1', status: 'open'}",
        "put orders {ref: 'o-2', status: 'open'}",
        "create statement paid($order text from event.order) on hook stripe as set orders \
         {status: 'paid'} where ref = $order require 1",
    ] {
        let (status, answer) = query(w.global, "acme", q);
        assert_eq!(status, 200, "{q}: {answer}");
    }
    let set = r#"{"scheme":"stripe","secrets":["whsec_across"]}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme/hooks/stripe", set);
    assert_eq!(status, 200, "{answer}");
    assert!(answer.contains(r#""behind":[]"#), "{answer}");
    let held = hooks_version(&w.us_nodes[0].dir, "acme");
    assert!(held.is_some());
    assert_eq!(
        hooks_version(&w.us_nodes[1].dir, "acme"),
        held,
        "its replica holds it"
    );
    let (status, listing) = shard(w.global, "GET", "/_shard/tenants/acme/hooks", "");
    assert_eq!(status, 200, "{listing}");
    assert!(listing.contains(r#""name":"stripe""#), "{listing}");
    assert!(!listing.contains("whsec_across"), "{listing}");

    let (status, body, replayed) = hook_event(w.global, "acme", "whsec_across", "evt_1", "o-1");
    assert_eq!((status, replayed), (200, false), "{body}");
    let (status, body, _) = hook_event(w.global, "acme", "whsec_other", "evt_2", "o-2");
    assert_eq!(status, 401, "{body}");

    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"eu"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        hooks_version(&w.eu1.dir, "acme"),
        held,
        "the target holds the set"
    );
    for nd in &w.us_nodes {
        assert_eq!(
            hooks_version(&nd.dir, "acme"),
            None,
            "gone with the source's copies"
        );
    }
    let (status, body, replayed) = hook_event(w.global, "acme", "whsec_across", "evt_1", "o-1");
    assert_eq!((status, replayed), (200, true), "{body}");
    let (status, body, replayed) = hook_event(w.global, "acme", "whsec_across", "evt_2", "o-2");
    assert_eq!((status, replayed), (200, false), "{body}");
}

/// A move across regions holds the source region router's claim only for
/// its export, the tenant marked moving in that router's directory until
/// the flip: a hook's or a quota's change relayed home meanwhile -- through
/// the global router or to the home router itself -- is refused (409),
/// never taken by the frozen source and lost with it. The target holds the
/// set the export carried.
#[test]
fn a_hook_set_while_its_tenant_moves_across_regions_is_refused() {
    let w = World::new("hooksmoving");
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    let body =
        r#"{"region":"us","schema":"create collection orders (ref text @hash, status text)"}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme", body);
    assert_eq!(status, 201, "{answer}");
    for q in [
        "put orders {ref: 'o-1', status: 'open'}",
        "put orders {ref: 'o-2', status: 'open'}",
        "create statement paid($order text from event.order) on hook stripe as set orders \
         {status: 'paid'} where ref = $order require 1",
    ] {
        let (status, answer) = query(w.global, "acme", q);
        assert_eq!(status, 200, "{q}: {answer}");
    }
    let set = r#"{"scheme":"stripe","secrets":["whsec_before"]}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme/hooks/stripe", set);
    assert_eq!(status, 200, "{answer}");
    let held = hooks_version(&w.us_nodes[0].dir, "acme")
        .or_else(|| hooks_version(&w.us_nodes[1].dir, "acme"));
    assert!(held.is_some());

    // eu2, reached through a gate holding the move at its install.
    let eu2 = node("hooksmoving-eu2");
    let gate = crate::gate::Gate::to(&format!("127.0.0.1:{}", eu2.port));
    let body = format!(
        r#"{{"addr":"{}","token":"adm-hooksmoving-eu2","region":"eu","zone":"eu-b"}}"#,
        gate.addr
    );
    let (status, answer) = shard(w.global, "PUT", "/_shard/nodes/eu2", &body);
    assert_eq!(status, 201, "{answer}");
    gate.close("/_admin/tenants/acme/file ");
    let global = w.global;
    let moving = std::thread::spawn(move || {
        shard(
            global,
            "POST",
            "/_shard/tenants/acme/move",
            r#"{"region":"eu","to":"eu2"}"#,
        )
    });
    gate.held();
    let during = r#"{"scheme":"stripe","secrets":["whsec_during"]}"#;
    for port in [w.global, w.us] {
        let (status, answer) = shard(port, "PUT", "/_shard/tenants/acme/hooks/stripe", during);
        assert_eq!(status, 409, "{answer}");
        let (status, answer) = shard(port, "PUT", "/_shard/tenants/acme/quota", r#"{"rows":5}"#);
        assert_eq!(status, 409, "{answer}");
    }
    gate.open();
    let (status, answer) = moving.join().unwrap();
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        hooks_version(&eu2.dir, "acme"),
        held,
        "the set the export carried"
    );
    let (status, body, _) = hook_event(w.global, "acme", "whsec_before", "evt_1", "o-1");
    assert_eq!(status, 200, "{body}");
    let (status, body, _) = hook_event(w.global, "acme", "whsec_during", "evt_2", "o-2");
    assert_eq!(status, 401, "{body}");
}

/// A move across regions flips the global directory in one block -- the
/// tenant's home, and beside it its lineage, quota, hook set and replica
/// records dropped -- and where the global directory keeps the region it
/// leaves, a flip it refuses undoes the move: the tenant on its node,
/// active and taking writes, nothing of it in the region it was going to.
/// Written a statement at a time, the home flipped, the lineage was
/// refused after it, and the move answered 500 with the tenant routed to
/// a region it was frozen out of.
#[test]
fn a_move_across_regions_whose_flip_the_global_directory_refuses_is_undone() {
    let w = World::new("flip");
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    let body = r#"{"region":"eu","schema":"create collection notes (title text)"}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme", body);
    assert_eq!(status, 201, "{answer}");
    assert_eq!(
        query(w.global, "acme", r#"put notes {title: "before"}"#).0,
        200
    );
    // The lineage its node named, which the flip drops in its block.
    assert_eq!(crate::refusing::rows(&w.global_db, "lineages", "acme"), 1);

    let refusing = crate::refusing::refuse(&w.global_db, "lineages");
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"us"}"#,
    );
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    let (_, acme) = shard(w.global, "GET", "/_shard/tenants/acme", "");
    assert!(
        acme.contains(r#""node":"eu1""#) && acme.contains(r#""state":"active""#),
        "{acme}"
    );
    for i in 0..2 {
        let (status, body) = w.lineage_on(i, "acme");
        assert_eq!(status, 404, "us{} holds a copy: {body}", i + 1);
    }
    let (status, body) = query(w.global, "acme", r#"put notes {title: "after"}"#);
    assert_eq!(status, 200, "{body}");

    // With the disk back, the move goes through.
    refusing.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"us"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(crate::refusing::rows(&w.global_db, "lineages", "acme"), 0);
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    let (status, body) = query(w.global, "acme", "get notes count");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""count":2"#), "{body}");
}

/// A tenant leaving a region that keeps its own directory: that region's
/// router says whether its source went, and the move answers as it said --
/// a source its node would not delete is `source_removed: false`, noted as
/// left there under the identity its freeze answered, counted by that
/// router's `fennec_router_files_left`, and taken back by its node at the
/// next repair once it answers. The release's answer unread, the move said
/// `true`, and the frozen file stayed on its node unnoted, which no repair
/// reached. The tenant arrived in us by a move, whose taking in records no
/// identity: only the one its freeze answered names the file there, and
/// noted with none, the repair never took it back.
#[test]
fn a_source_that_would_not_go_after_a_move_across_regions_is_said_and_noted() {
    let w = World::new("left");
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    // us3, reached through a gate that ends its tenant's `DELETE`s unsent.
    let us3 = node("left-us3");
    let gate = crate::gate::Gate::to(&format!("127.0.0.1:{}", us3.port));
    let body = format!(
        r#"{{"addr":"{}","token":"adm-left-us3","region":"us","zone":"us-c"}}"#,
        gate.addr
    );
    let (status, answer) = shard(w.global, "PUT", "/_shard/nodes/us3", &body);
    assert_eq!(status, 201, "{answer}");
    // Made in eu and moved to us3: us's directory has no identity of its
    // file but the one the freeze out of us answers.
    let body = r#"{"region":"eu","schema":"create collection notes (title text)"}"#;
    let (status, answer) = shard(w.global, "PUT", "/_shard/tenants/acme", body);
    assert_eq!(status, 201, "{answer}");
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"us","to":"us3"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(us3.dir.join("acme.fennec").exists(), "{body}");
    assert_eq!(query(w.global, "acme", r#"put notes {title: "us"}"#).0, 200);
    let files_left = || {
        let (_, scrape) = shard(w.us, "GET", "/_metrics", "");
        scrape
            .lines()
            .find_map(|l| l.strip_prefix("fennec_router_files_left "))
            .map(str::to_string)
            .unwrap_or_else(|| panic!("no fennec_router_files_left in {scrape}"))
    };
    assert_eq!(files_left(), "0");

    gate.cut("DELETE /_admin/tenants/acme ");
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"region":"eu"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""to":"eu1""#), "{body}");
    assert!(body.contains(r#""source_removed":false"#), "{body}");
    assert_eq!(files_left(), "1");
    let (status, body) = query(w.global, "acme", "get notes count");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""count":1"#), "{body}");

    // Answering again, us3 takes the file back at the next repair: noted
    // under the identity its file carries.
    gate.open();
    until("the repair takes the source back off us3", || {
        let (status, body) = shard(w.us, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        files_left() == "0"
    });
    assert!(!us3.dir.join("acme.fennec").exists(), "us3 kept its file");
}

/// `tenant` made in eu with a note: the World's global copy in us waited
/// for first, which the move's relays read.
fn made_in_eu(w: &World, tenant: &str) {
    until("us's copy of the global directory arrives", || {
        shard(w.us, "GET", "/_shard/regions", "")
            .1
            .contains(r#""name":"us""#)
    });
    let body = r#"{"region":"eu","schema":"create collection notes (title text)"}"#;
    let (status, answer) = shard(w.global, "PUT", &format!("/_shard/tenants/{tenant}"), body);
    assert_eq!(status, 201, "{answer}");
    let (status, body) = query(w.global, tenant, r#"put notes {title: "made"}"#);
    assert_eq!(status, 200, "{body}");
}

/// A move of `tenant` across to `region` through the global router: the
/// status and the body.
fn move_to(w: &World, tenant: &str, region: &str) -> (u16, String) {
    let body = format!(r#"{{"region":"{region}"}}"#);
    shard(
        w.global,
        "POST",
        &format!("/_shard/tenants/{tenant}/move"),
        &body,
    )
}

/// A note written through the global router, wherever `tenant` is: the
/// count of its notes after it.
fn write_one(w: &World, tenant: &str) -> String {
    let (status, body) = query(w.global, tenant, r#"put notes {title: "one more"}"#);
    assert_eq!(status, 200, "a write to {tenant}: {body}");
    let (status, body) = query(w.global, tenant, "get notes count");
    assert_eq!(status, 200, "{body}");
    body
}

/// A move into a region keeping its own directory whose directory refuses
/// to record it is undone, each step: the tenant on its node in eu,
/// active and taking writes, nothing of it in us -- no record, no file --
/// and its move's note dropped, so a move after it goes through.
#[test]
fn a_move_into_a_region_whose_directory_refuses_it_is_undone() {
    let w = World::new("intorefused");
    made_in_eu(&w, "acme");
    let refusing = crate::refusing::refuse(&w.us_db, "tenants");
    let (status, body) = move_to(&w, "acme", "us");
    // us's router's 500, relayed.
    assert_eq!(status, 502, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.in_us("acme"), None);
    assert_eq!(w.files_of("acme"), [true, false, false]);
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    refusing.store(false, Ordering::SeqCst);
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// A move out of a region keeping its own directory whose directory
/// refuses to let it go is undone, each step: the tenant in us, active and
/// taking writes, its copy in eu deleted, its move's note dropped.
#[test]
fn a_move_out_of_a_region_whose_directory_refuses_the_release_is_undone() {
    let w = World::new("outrefused");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    let held = w.files_of("acme");
    // The release drops its lineage; the export and the thaw write none.
    let refusing = crate::refusing::refuse(&w.us_db, "lineages");
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 502, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    assert!(w.in_us("acme").is_some());
    assert_eq!(w.files_of("acme"), held);
    assert!(!held[0], "{held:?}");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    refusing.store(false, Ordering::SeqCst);
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 200, "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.files_of("acme"), [true, false, false]);
}

/// A move out of a region keeping its own directory whose flip the global
/// directory refuses after the region let the tenant go is the one step
/// not undone -- the tenant's copies there are gone -- and is finished: its
/// note stays, the tenant at home in a region whose directory does not
/// place it is counted (`fennec_router_tenants_unhomed`) and named by a
/// repair, and the repair once the disk is back flips it, the tenant on
/// eu1 taking writes, nothing of it in us. Before the note the move left
/// the tenant in eu alone, unrouted, every request answered 503 as one
/// moving for good, and said nothing.
#[test]
fn a_move_whose_flip_is_refused_after_the_release_is_finished_by_a_repair() {
    let w = World::new("flipfinish");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    assert_eq!(w.gauge(w.global, "fennec_router_tenants_unhomed"), "0");

    let refusing = crate::refusing::refuse(&w.global_db, "lineages");
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 500, "{body}");
    assert!(
        body.contains("a repair (POST /_shard/replicas) finishes it"),
        "{body}"
    );
    assert_eq!(w.globally("acme"), (Some("@us".into()), true));
    assert_eq!(w.in_us("acme"), None);
    assert_eq!(w.files_of("acme"), [true, false, false]);
    // Its home's router places it nowhere: a tenant moving, for good.
    let (status, body) = query(w.global, "acme", "get notes count");
    assert_eq!(status, 503, "{body}");
    // A move or a delete of it meanwhile is the repair's to finish first.
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 409, "{body}");
    let (status, body) = shard(w.global, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 409, "{body}");

    // A repair with the disk still gone names it, once -- a move noted is
    // the finish's to name, never a home looked at again -- and counts it.
    let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
    assert_eq!(status, 502, "{body}");
    assert!(body.contains("is not finished"), "{body}");
    assert_eq!(body.matches("acme").count(), 1, "{body}");
    assert_eq!(w.gauge(w.global, "fennec_router_tenants_unhomed"), "1");

    refusing.store(false, Ordering::SeqCst);
    let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
    assert!(status == 200 || status == 502, "{body}");
    assert!(!body.contains("acme"), "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.gauge(w.global, "fennec_router_tenants_unhomed"), "0");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));
    assert_eq!(w.files_of("acme"), [true, false, false]);
}

/// The global router killed at each step of a move into us -- its note
/// written, the source frozen and exported, the image imported, the
/// directory flipped -- and started again over its directory: the router
/// started finishes the move it finds noted, back where us does not hold
/// the tenant and forward where it does, and its repair takes back a
/// source the flip left. At each, the global directory and us's place the
/// tenant once, it takes writes, and only its node's files are left.
#[test]
fn a_global_router_killed_at_each_step_of_a_move_into_a_region_finishes_it_started_again() {
    let mut w = World::new("killinto");
    made_in_eu(&w, "acme");
    let mut notes = 1;
    for step in ["noted", "exported", "landed", "flipped"] {
        w.global_router.stop_moves_at(step);
        let (status, body) = move_to(&w, "acme", "us");
        assert_eq!(status, 500, "{step}: {body}");
        assert!(body.contains(&format!("after `{step}`")), "{step}: {body}");
        w.restart_global();
        until("the router started finishes the move", || {
            w.move_finished("acme")
        });
        let forward = matches!(step, "landed" | "flipped");
        match forward {
            false => {
                assert_eq!(w.globally("acme").0.as_deref(), Some("eu1"), "{step}");
                assert_eq!(w.in_us("acme"), None, "{step}");
                assert_eq!(w.files_of("acme"), [true, false, false], "{step}");
            }
            true => {
                assert_eq!(w.globally("acme").0.as_deref(), Some("@us"), "{step}");
                assert!(w.in_us("acme").is_some(), "{step}");
                // The source the flip noted as left on eu1, taken back.
                until("a repair takes the source off eu1", || {
                    let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
                    assert!(status == 200 || status == 502, "{step}: {body}");
                    w.gauge(w.global, "fennec_router_files_left") == "0"
                });
                assert!(!w.files_of("acme")[0], "{step}: eu1 kept its file");
            }
        }
        notes += 1;
        let count = write_one(&w, "acme");
        assert!(
            count.contains(&format!(r#""count":{notes}"#)),
            "{step}: {count}"
        );
        if forward {
            let (status, body) = move_to(&w, "acme", "eu");
            assert_eq!(status, 200, "{step}: {body}");
        }
    }
}

/// The global router killed at each step of a move out of us -- its note
/// written, the source frozen and exported, the image installed on eu1,
/// us's release, the flip -- and started again over its directory: back
/// where the image is not on eu1 yet, forward from there, us asked to let
/// go of the tenant again where it already had. At each, one directory
/// places the tenant, it takes writes, and only its node's files are left.
#[test]
fn a_global_router_killed_at_each_step_of_a_move_out_of_a_region_finishes_it_started_again() {
    let mut w = World::new("killout");
    made_in_eu(&w, "acme");
    let mut notes = 1;
    for step in ["noted", "exported", "landed", "released", "flipped"] {
        let (status, body) = move_to(&w, "acme", "us");
        assert_eq!(status, 200, "{step}: {body}");
        w.global_router.stop_moves_at(step);
        let (status, body) = move_to(&w, "acme", "eu");
        assert_eq!(status, 500, "{step}: {body}");
        assert!(body.contains(&format!("after `{step}`")), "{step}: {body}");
        // The source us exported is the global router's to thaw: eu1 may
        // hold its image, which us's own router looks at no move of its
        // own for.
        if matches!(step, "exported" | "landed") {
            let (status, body) = shard(w.us, "POST", "/_shard/replicas", "");
            assert_eq!(status, 200, "{step}: {body}");
            let (status, body) = query(w.us, "acme", r#"put notes {title: "early"}"#);
            assert_eq!(status, 503, "{step}: {body}");
        }
        w.restart_global();
        until("the router started finishes the move", || {
            w.move_finished("acme")
        });
        let forward = !matches!(step, "noted" | "exported");
        match forward {
            false => {
                assert_eq!(w.globally("acme").0.as_deref(), Some("@us"), "{step}");
                assert!(w.in_us("acme").is_some(), "{step}");
                assert!(!w.files_of("acme")[0], "{step}: eu1 holds a copy");
            }
            true => {
                assert_eq!(w.globally("acme").0.as_deref(), Some("eu1"), "{step}");
                assert_eq!(w.in_us("acme"), None, "{step}");
                assert_eq!(w.files_of("acme"), [true, false, false], "{step}");
                // Granted it by the finish, or -- the router before stopped
                // past its flip, no note left to finish -- by the first
                // round of the one started. A write before that is answered
                // 503 with `retry_after`, eu1's lease naming it elsewhere:
                // CI's arm64 runner had it 1.7 ms after the router started.
                until("eu1's lease names acme", || w.eu1_leases("acme"));
            }
        }
        notes += 1;
        let count = write_one(&w, "acme");
        assert!(
            count.contains(&format!(r#""count":{notes}"#)),
            "{step}: {count}"
        );
        if !forward {
            let (status, body) = move_to(&w, "acme", "eu");
            assert_eq!(status, 200, "{step}: {body}");
        }
    }
}

/// A move into us its global router stopped in once us held the image, its
/// source's node started again before a router finishes it, us out of reach:
/// the tenant is placed on the source still, and leased there, and takes no
/// write, its freeze kept. The finish goes forward and compares nothing: with
/// the freeze ended by the restart, a write answered 200 meanwhile was gone
/// with the source.
#[test]
fn a_source_started_again_takes_no_write_the_finish_of_its_move_would_drop() {
    let mut w = World::new("again");
    made_in_eu(&w, "acme");
    w.global_router.stop_moves_at("landed");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 500, "{body}");
    w.partition();
    w.eu1 = started_again(&w.eu1, "again-eu1");
    {
        let mut d = Directory::load(Arc::clone(&w.global_db)).unwrap();
        let mut n = d.node("eu1").unwrap().clone();
        n.addr = format!("127.0.0.1:{}", w.eu1.port);
        d.set_node("eu1", n).unwrap();
    }
    w.restart_global();
    // Leased the tenant, the source refuses its writes for the move alone.
    until("eu1's lease names acme", || w.eu1_leases("acme"));
    assert!(w.globally("acme").1, "the move finished with us cut off");
    let mut answered = 0;
    for _ in 0..3 {
        let (status, body) = query(w.global, "acme", r#"put notes {title: "early"}"#);
        answered += usize::from(status == 200);
        assert_eq!(status, 503, "{body}");
        assert!(body.contains("being moved"), "{body}");
    }
    w.heal();
    until("the finish goes forward", || {
        shard(w.global, "POST", "/_shard/replicas", "");
        w.move_finished("acme") && w.globally("acme").0.as_deref() == Some("@us")
    });
    let count = write_one(&w, "acme");
    assert!(
        count.contains(&format!(r#""count":{}"#, 2 + answered)),
        "{count}"
    );
}

/// Refuses, as a failing disk would, a move's note written landed
/// (`Directory::move_landed`) while `0` holds: the step between a move's
/// install in a region the global directory keeps and its release.
struct FailLanding(Arc<AtomicBool>);

impl fennec_core::prelude::Hook for FailLanding {
    fn name(&self) -> &str {
        "fail-landing"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(
        &self,
        schema: &fennec_core::prelude::Schema,
        _: fennec_core::prelude::WriteOp,
        doc: &mut fennec_core::prelude::Document,
    ) -> fennec_core::prelude::Result<()> {
        let landed = matches!(
            doc.get("landed"),
            Some(fennec_core::prelude::Value::Bool(true))
        );
        if schema.name == "moves" && landed && self.0.load(Ordering::SeqCst) {
            return Err(fennec_core::prelude::Error::Io(
                "the directory's disk is gone".into(),
            ));
        }
        Ok(())
    }
}

impl fennec_core::prelude::Plugin for FailLanding {
    fn name(&self) -> &str {
        "fail-landing"
    }
    fn init(&self, reg: &mut fennec_core::prelude::Registry) -> fennec_core::prelude::Result<()> {
        reg.register_hook(Arc::new(FailLanding(Arc::clone(&self.0))));
        Ok(())
    }
}

/// A move out of a region keeping its own directory whose image eu1 took,
/// but whose landing the global directory does not note, is undone before
/// that region lets the tenant go: eu1's copy deleted, the note dropped,
/// the tenant thawed in us and taking writes.
#[test]
fn a_move_whose_landing_the_global_directory_refuses_is_undone() {
    let w = World::new("landing");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    let refusing = Arc::new(AtomicBool::new(true));
    let plugin = FailLanding(Arc::clone(&refusing));
    w.global_db
        .write()
        .unwrap()
        .install_plugin(&plugin)
        .unwrap();
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    assert!(w.in_us("acme").is_some());
    assert!(!w.files_of("acme")[0], "eu1 kept the image");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    refusing.store(false, Ordering::SeqCst);
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 200, "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// Cuts a [`Proxy`] as the directory it is installed in lands the first
/// row of a collection and one kind after it -- of `tenants` a delete (a
/// release), or an insert (an import's record) -- the router going on with
/// what it was asked while the answer its caller waits for over the proxy is
/// lost, as a link cut at that moment loses it. The proxy stays cut until
/// healed.
#[derive(Clone)]
struct CutAt {
    coll: &'static str,
    delete: bool,
    armed: Arc<AtomicBool>,
    cut: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl CutAt {
    fn install(
        db: &Arc<RwLock<fennec_core::prelude::Database>>,
        proxy: &Proxy,
        coll: &'static str,
        delete: bool,
    ) {
        let plugin = CutAt {
            coll,
            delete,
            armed: Arc::new(AtomicBool::new(true)),
            cut: Arc::clone(&proxy.cut),
            open: Arc::clone(&proxy.open),
        };
        db.write().unwrap().install_plugin(&plugin).unwrap();
    }
}

impl fennec_core::prelude::Hook for CutAt {
    fn name(&self) -> &str {
        "cut-at"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn after_write(
        &self,
        coll: &str,
        op: fennec_core::prelude::WriteOp,
        _: &fennec_core::prelude::Document,
    ) -> fennec_core::prelude::Result<()> {
        let kind = match self.delete {
            true => matches!(op, fennec_core::prelude::WriteOp::Delete),
            false => matches!(op, fennec_core::prelude::WriteOp::Insert),
        };
        if coll == self.coll && kind && self.armed.swap(false, Ordering::SeqCst) {
            self.cut.store(true, Ordering::SeqCst);
            for s in self.open.lock().unwrap().drain(..) {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        Ok(())
    }
}

impl fennec_core::prelude::Plugin for CutAt {
    // One a collection: a directory takes a plugin's name once.
    fn name(&self) -> &str {
        self.coll
    }
    fn init(&self, reg: &mut fennec_core::prelude::Registry) -> fennec_core::prelude::Result<()> {
        reg.register_hook(Arc::new(self.clone()));
        Ok(())
    }
}

/// A move out of us whose release us carried out -- letting the tenant go
/// and deleting its copies there -- but whose answer the global router
/// lost is the step not undone: answered 503, its note kept, landed, eu1's
/// image kept, and the repair once us is reached again takes it forward,
/// us's 404 taken as let go. Taken for a refusal, the move was undone: the
/// image on eu1 deleted after us had deleted the source, and nothing of
/// the tenant was left on any node.
#[test]
fn a_release_whose_answer_is_lost_is_not_undone_and_is_finished_forward() {
    let w = World::new("lostrelease");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    CutAt::install(&w.us_db, &w.to_us, "tenants", true);
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("stays noted"), "{body}");
    assert!(!body.contains("nothing was changed"), "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), true));
    assert!(w.files_of("acme")[0], "eu1's image went");

    w.to_us.heal();
    until("a repair finishes the move forward", || {
        let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        !w.globally("acme").1
    });
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.in_us("acme"), None);
    until("us's copies are gone", || {
        w.files_of("acme") == [true, false, false]
    });
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// A move into us whose import us recorded and leased but whose answer the
/// global router lost, us then out of reach: its copy there cannot be
/// deleted, so its note stays, unlanded, the tenant thawed on eu1 taking
/// writes, a move of it asked again failing as it takes that note back
/// first; the repair once us is reached takes the move back, us's copy
/// deleted -- never forward onto
/// it, as the copy us's router answered it held was the import's alone,
/// and the writes eu1 took since were lost to that finish. Undone with the
/// note dropped, us kept a leased copy no note named, and every move into
/// us after was refused 409 for good.
#[test]
fn an_import_whose_answer_is_lost_is_taken_back_by_a_finish_never_forward() {
    let w = World::new("lostimport");
    made_in_eu(&w, "acme");
    CutAt::install(&w.us_db, &w.to_us, "tenants", false);
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("may have run there"), "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), true));
    assert!(write_one(&w, "acme").contains(r#""count":2"#));
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 503, "{body}");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), true));

    w.to_us.heal();
    until("a repair takes the move back", || {
        let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        !w.globally("acme").1
    });
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.in_us("acme"), None);
    until("us's copies are gone", || {
        w.files_of("acme") == [true, false, false]
    });
    let (status, body) = query(w.global, "acme", "get notes count");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""count":2"#), "{body}");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// A tenant us's router made but whose answer the global router lost is told
/// as what it is, a change that may have been made and which read of us's
/// router tells, where the client was told nothing was changed. Its name was
/// given back, so the global router answers for no such tenant until its
/// create is sent again: us's router refuses that in the words the global
/// one reads (`region::EXISTS`), the name is kept, and the tenant is
/// reached.
#[test]
fn a_create_whose_answer_is_lost_is_told_it_may_have_been_made() {
    let w = World::new("lostcreate");
    CutAt::install(&w.us_db, &w.to_us, "tenants", false);
    let made = r#"{"region":"us","schema":"create collection notes (title text)"}"#;
    let create = || shard(w.global, "PUT", "/_shard/tenants/acme", made);
    let (status, body) = create();
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("may have been made there"), "{body}");
    assert!(body.contains("GET /_shard/tenants/acme of"), "{body}");
    assert!(!body.contains("nothing was changed"), "{body}");
    until("us's router tells it was", || {
        shard(w.us, "GET", "/_shard/tenants/acme", "").0 == 200
    });
    assert_eq!(w.globally("acme"), (None, false));

    // Refused in other words while the first create still runs in us, its
    // name given back again.
    w.to_us.heal();
    until("us's router says it exists", || {
        let (status, body) = create();
        assert_eq!(status, 409, "{body}");
        body.contains("already exists")
    });
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    until("acme is written through the global router", || {
        query(w.global, "acme", r#"put notes {title: "eu"}"#).0 == 200
    });
}

/// A quota, a hook and a read replica us's router took, each answer lost on
/// its way to the global router: the 503 names the read of us's router that
/// shows the change. It named the tenant's for each, which answers the same
/// whichever way the change went.
#[test]
fn a_change_whose_answer_is_lost_names_the_read_that_shows_it() {
    let w = World::new("lostchange");
    made_in_eu(&w, "beta");
    let made = r#"{"region":"us","schema":"create collection notes (title text)"}"#;
    let (status, body) = shard(w.global, "PUT", "/_shard/tenants/acme", made);
    assert_eq!(status, 201, "{body}");
    let hook = r#"{"scheme":"stripe","secrets":["whsec_lost"]}"#;
    for (coll, change, sent, shown) in [
        (
            "quotas",
            "acme/quota",
            r#"{"rows":7}"#,
            r#""set":{"rows":7}"#,
        ),
        ("hook_sets", "acme/hooks/stripe", hook, r#""name":"stripe""#),
        ("readers", "beta/read-replicas/us", "", r#""node":"us"#),
    ] {
        CutAt::install(&w.us_db, &w.to_us, coll, false);
        // Refused while us's router ends the change before: its caller is
        // gone, and it holds the tenant until its copies were sent it.
        let (mut status, mut body) = (409, String::new());
        until("us's router takes the change", || {
            (status, body) = shard(w.global, "PUT", &format!("/_shard/tenants/{change}"), sent);
            status != 409
        });
        assert_eq!(status, 503, "{change}: {body}");
        let read = body
            .split_once("may have been made there, which GET ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .unwrap_or_else(|| panic!("{change}: {body}"));
        w.to_us.heal();
        until(&format!("GET {read} shows {change}"), || {
            shard(w.us, "GET", read, "").1.contains(shown)
        });
    }
}

/// Lets the next `0` writes into the global directory's `moves` through,
/// then refuses every one after, as a disk gone between them would.
#[derive(Clone)]
struct RefuseMovesAfter(Arc<AtomicUsize>);

impl fennec_core::prelude::Hook for RefuseMovesAfter {
    fn name(&self) -> &str {
        "refuse-moves-after"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(
        &self,
        schema: &fennec_core::prelude::Schema,
        _: fennec_core::prelude::WriteOp,
        _: &mut fennec_core::prelude::Document,
    ) -> fennec_core::prelude::Result<()> {
        if schema.name != "moves" {
            return Ok(());
        }
        let left = self.0.load(Ordering::SeqCst);
        if left == 0 {
            return Err(fennec_core::prelude::Error::Io(
                "the directory's disk is gone".into(),
            ));
        }
        self.0.store(left - 1, Ordering::SeqCst);
        Ok(())
    }
}

impl fennec_core::prelude::Plugin for RefuseMovesAfter {
    fn name(&self) -> &str {
        "refuse-moves-after"
    }
    fn init(&self, reg: &mut fennec_core::prelude::Registry) -> fennec_core::prelude::Result<()> {
        reg.register_hook(Arc::new(self.clone()));
        Ok(())
    }
}

/// A move out of us whose release us refuses, after the global directory
/// noted it landed, and whose undoing that directory then cannot note, is
/// left whole: eu1's image kept, the tenant frozen in us, the note landed,
/// and the repair once both disks are back takes it forward. Undone with
/// its note left landed, eu1's image went first, and the finish took the
/// move forward onto a node that held nothing, us deleting the source.
#[test]
fn a_move_whose_undoing_cannot_be_noted_is_left_whole_and_finished_forward() {
    let w = World::new("unnotedundo");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    let releasing = crate::refusing::refuse(&w.us_db, "lineages");
    // The note and its landing go through; marking it undone does not.
    let moves = Arc::new(AtomicUsize::new(2));
    let plugin = RefuseMovesAfter(Arc::clone(&moves));
    w.global_db
        .write()
        .unwrap()
        .install_plugin(&plugin)
        .unwrap();
    let (status, body) = move_to(&w, "acme", "eu");
    assert_eq!(status, 502, "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), true));
    assert!(w.in_us("acme").is_some());
    assert!(w.files_of("acme")[0], "eu1's image went");

    releasing.store(false, Ordering::SeqCst);
    moves.store(usize::MAX, Ordering::SeqCst);
    until("a repair finishes the move forward", || {
        let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        !w.globally("acme").1
    });
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert_eq!(w.in_us("acme"), None);
    until("us's copies are gone", || {
        w.files_of("acme") == [true, false, false]
    });
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// eu2, the global directory's, reached through a gate.
fn eu2_gated(w: &World) -> (Node, crate::gate::Gate) {
    let eu2 = node(&format!("{}-eu2", w.tag));
    let gate = crate::gate::Gate::to(&format!("127.0.0.1:{}", eu2.port));
    let body = format!(
        r#"{{"addr":"{}","token":"adm-{}-eu2","region":"eu","zone":"eu-b"}}"#,
        gate.addr, w.tag
    );
    let (status, answer) = shard(w.global, "PUT", "/_shard/nodes/eu2", &body);
    assert_eq!(status, 201, "{answer}");
    (eu2, gate)
}

/// A move out of us undone after eu2 took its image, whose `DELETE` eu2
/// does not take: the image is noted as left there under the identity its
/// install answered, counted, and taken back by the repair once eu2
/// answers, and a move onto eu2 after goes through. Logged alone, it stayed
/// on eu2 unnoted, and a move there after was refused for a file nobody
/// noted.
#[test]
fn an_image_a_move_undone_could_not_delete_is_noted_and_taken_back() {
    let w = World::new("unlandnoted");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    let (eu2, gate) = eu2_gated(&w);
    let refusing = Arc::new(AtomicBool::new(true));
    w.global_db
        .write()
        .unwrap()
        .install_plugin(&FailLanding(Arc::clone(&refusing)))
        .unwrap();
    gate.cut("DELETE /_admin/tenants/acme ");
    let to_eu2 = r#"{"region":"eu","to":"eu2"}"#;
    let (status, body) = shard(w.global, "POST", "/_shard/tenants/acme/move", to_eu2);
    assert_eq!(status, 500, "{body}");
    assert_eq!(w.globally("acme"), (Some("@us".into()), false));
    assert!(eu2.dir.join("acme.fennec").exists(), "{body}");
    assert_eq!(w.gauge(w.global, "fennec_router_files_left"), "1");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));

    gate.open();
    until("a repair takes the image back off eu2", || {
        let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        w.gauge(w.global, "fennec_router_files_left") == "0"
    });
    assert!(!eu2.dir.join("acme.fennec").exists(), "eu2 kept the image");
    refusing.store(false, Ordering::SeqCst);
    let (status, body) = shard(w.global, "POST", "/_shard/tenants/acme/move", to_eu2);
    assert_eq!(status, 200, "{body}");
    assert_eq!(w.globally("acme"), (Some("eu2".into()), false));
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// A move out of us held after us let the tenant go and before the global
/// directory flips its home -- us's `DELETE` of its source held at us3 --
/// has its source noted in us's directory by the release's block, and a
/// repair of the global router meanwhile neither names the tenant nor
/// counts it as homed nowhere: its claim is held, the move its own. Counted
/// from us's list alone, a repair beside a move named a tenant that was
/// fine and the gauge kept it, critical ten minutes on, until the next
/// look; and a tenant properly homed is never counted.
#[test]
fn a_move_held_between_its_release_and_its_flip_is_noted_there_and_counted_by_no_repair() {
    let w = World::new("heldrelease");
    made_in_eu(&w, "acme");
    let us3 = node("heldrelease-us3");
    let gate = crate::gate::Gate::to(&format!("127.0.0.1:{}", us3.port));
    let body = format!(
        r#"{{"addr":"{}","token":"adm-heldrelease-us3","region":"us","zone":"us-c"}}"#,
        gate.addr
    );
    let (status, answer) = shard(w.global, "PUT", "/_shard/nodes/us3", &body);
    assert_eq!(status, 201, "{answer}");
    let to_us3 = r#"{"region":"us","to":"us3"}"#;
    let (status, body) = shard(w.global, "POST", "/_shard/tenants/acme/move", to_us3);
    assert_eq!(status, 200, "{body}");
    assert!(write_one(&w, "acme").contains(r#""count":2"#));
    // At home in us, which places it: no repair counts it.
    let (_, body) = shard(w.global, "POST", "/_shard/replicas", "");
    assert!(!body.contains("acme"), "{body}");
    assert_eq!(w.gauge(w.global, "fennec_router_tenants_unhomed"), "0");

    gate.close("DELETE /_admin/tenants/acme ");
    let global = w.global;
    let moving = std::thread::spawn(move || {
        let to_eu = r#"{"region":"eu"}"#;
        shard(global, "POST", "/_shard/tenants/acme/move", to_eu)
    });
    gate.held();
    let us = Directory::load(Arc::clone(&w.us_db)).unwrap();
    assert_eq!(us.placement("acme").map(|p| p.node.clone()), None);
    let noted = us.leftover("acme", "us3").unwrap();
    assert!(
        noted.is_some_and(|l| !l.instances.is_empty()),
        "us3's frozen source unnoted as us let the tenant go"
    );
    let (_, body) = shard(w.global, "POST", "/_shard/replicas", "");
    assert!(!body.contains("acme"), "{body}");
    assert_eq!(w.gauge(w.global, "fennec_router_tenants_unhomed"), "0");

    gate.open();
    let (status, body) = moving.join().unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""source_removed":true"#), "{body}");
    let us = Directory::load(Arc::clone(&w.us_db)).unwrap();
    assert_eq!(us.leftover("acme", "us3").unwrap().map(|l| l.node), None);
    assert!(!us3.dir.join("acme.fennec").exists(), "us3 kept its file");
    assert_eq!(w.globally("acme"), (Some("eu1".into()), false));
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}

/// A move across regions whose export failed as its source was cut off --
/// its image asked for and its thaw both unanswered -- has the source thawed
/// by the router that froze it once the node answers, with nobody asking:
/// the global router where the tenant leaves eu, whose directory is its own,
/// and us's where it leaves us. The global router keeps no note of a move
/// refused at its export, so its repair asked for no thaw: the tenant was
/// active in the directory, its node answering every write 503, for good.
/// The same move goes then.
#[test]
fn a_source_of_a_failed_export_is_thawed_by_the_router_that_froze_it() {
    let w = World::new("exportcut");
    made_in_eu(&w, "acme");
    let (_eu2, eu_gate) = eu2_gated(&w);
    let us3 = node("exportcut-us3");
    let us_gate = crate::gate::Gate::to(&format!("127.0.0.1:{}", us3.port));
    let body = format!(
        r#"{{"addr":"{}","token":"adm-exportcut-us3","region":"us","zone":"us-c"}}"#,
        us_gate.addr
    );
    let (status, answer) = shard(w.global, "PUT", "/_shard/nodes/us3", &body);
    assert_eq!(status, 201, "{answer}");
    let moved = |to: &str| shard(w.global, "POST", "/_shard/tenants/acme/move", to);
    let (status, body) = moved(r#"{"to":"eu2"}"#);
    assert_eq!(status, 200, "{body}");
    for (gate, home, to) in [
        (&eu_gate, "eu2", r#"{"region":"us","to":"us3"}"#),
        (&us_gate, "@us", r#"{"region":"eu","to":"eu2"}"#),
    ] {
        gate.cut("GET /_admin/tenants/acme/file ");
        gate.cut("POST /_admin/tenants/acme/thaw ");
        let (status, body) = moved(to);
        assert_eq!(status, 502, "{body}");
        assert_eq!(w.globally("acme"), (Some(home.into()), false));
        let write = r#"put notes {title: "after"}"#;
        let (status, body) = query(w.global, "acme", write);
        assert_eq!(status, 503, "{body}");
        gate.open();
        until("acme takes writes again", || {
            query(w.global, "acme", write).0 == 200
        });
        until("the same move goes", || {
            // Its claim held by the look that thawed it, for a moment.
            let (status, body) = moved(to);
            assert!(status == 200 || status == 409, "{body}");
            status == 200
        });
    }
}

/// A move across regions that failed after its export, its source's thaw
/// unanswered, keeps its note, and a repair of the global router thaws the
/// source and drops it: that router asks again by itself.
#[test]
fn a_noted_moves_source_that_never_heard_its_thaw_is_thawed_by_a_repair() {
    let w = World::new("notedthaw");
    made_in_eu(&w, "acme");
    let (_eu2, gate) = eu2_gated(&w);
    let (status, body) = shard(
        w.global,
        "POST",
        "/_shard/tenants/acme/move",
        r#"{"to":"eu2"}"#,
    );
    assert_eq!(status, 200, "{body}");
    let refusing = crate::refusing::refuse(&w.us_db, "tenants");
    gate.cut("POST /_admin/tenants/acme/thaw ");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 502, "{body}");
    assert_eq!(w.globally("acme"), (Some("eu2".into()), true));
    refusing.store(false, Ordering::SeqCst);
    gate.open();
    until("a repair finishes undoing the move", || {
        let (status, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(status == 200 || status == 502, "{body}");
        !w.globally("acme").1
    });
    assert!(write_one(&w, "acme").contains(r#""count":2"#));
}

/// A tenant at home in a region keeping its own directory, deleted, goes
/// from the global directory's nodes too, where that directory names a file
/// of it from before it moved there: the region's router knows of none, and
/// the name given back forgot it.
#[test]
fn a_homed_tenant_deleted_goes_from_the_global_directorys_nodes_too() {
    let w = World::new("homeddelete");
    made_in_eu(&w, "acme");
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    w.replicated("acme");
    // A copy on eu1, down as the tenant left: the directory's own word of it.
    let token = "adm-homeddelete-eu1";
    let target = "/_admin/tenants/acme";
    let (status, made) = call(w.eu1.port, "PUT", target, "", Some(token));
    assert_eq!(status, 201, "{made}");
    let id = made.split("\"instance\":\"").nth(1).unwrap();
    let id = fennec_http::instance::parse(&id[..16]).unwrap();
    let mut d = Directory::load(Arc::clone(&w.global_db)).unwrap();
    d.note_placed("acme", "eu1", Some(id), None).unwrap();
    assert_eq!(w.files_of("acme"), [true, true, true]);
    let (status, body) = shard(w.global, "DELETE", "/_shard/tenants/acme", "");
    assert_eq!(status, 204, "{body}");
    assert_eq!(w.files_of("acme"), [false, false, false]);
}

/// A request is read whole where it arrives, before the router keeping the
/// directory it touches is asked: a homed tenant's read replicas were taken
/// off first, and a create's name taken, for one that router then refuses.
#[test]
fn a_change_of_a_region_is_read_whole_before_it_is_relayed() {
    let w = World::new("readwhole");
    let target = "/_shard/tenants/acme";
    let sent = r#"{"region":"us","qouta":{"rows":1}}"#;
    let why = "a tenant takes `node`, `region`, `schema` and `quota`, not `qouta`";
    for port in [w.global, w.us] {
        let (status, body) = shard(port, "PUT", target, sent);
        assert_eq!(status, 400, "{body}");
        assert!(body.contains(why), "{body}");
        assert_eq!(shard(port, "GET", target, "").0, 404);
    }
    let sent = r#"{"region":"us","schema":"create collection notes (title text)"}"#;
    let (status, body) = shard(w.global, "PUT", target, sent);
    assert_eq!(status, 201, "{body}");
    let (status, body) = shard(w.global, "PUT", &format!("{target}/read-replicas/eu"), "");
    assert_eq!(status, 201, "{body}");
    for port in [w.global, w.us] {
        let (status, body) = shard(port, "DELETE", &format!("{target}?forget"), "");
        assert_eq!(status, 400, "{body}");
        assert!(body.contains("read-replicas/<region>?forget"), "{body}");
    }
    let (_, list) = shard(w.global, "GET", &format!("{target}/read-replicas"), "");
    assert!(list.contains("eu1"), "{list}");
    assert!(w.files_of("acme")[0]);
    let (status, body) = shard(w.global, "DELETE", target, "");
    assert_eq!(status, 204, "{body}");
}

/// The identity the node at `port` says its file of `tenant` carries.
fn carried(port: u16, token: &str, tenant: &str) -> Option<u64> {
    let target = format!("/_admin/tenants/{tenant}/lineage");
    let (status, body) = call(port, "GET", &target, "", Some(token));
    assert_eq!(status, 200, "{body}");
    let id = body.split("\"instance\":\"").nth(1)?;
    fennec_http::instance::parse(&id[..16])
}

/// A move across regions records the file it made by the identity its
/// install answered, in whichever directory places the tenant, as a create
/// and a move within a region do -- and forgets the one its source's node
/// deleted. Left out, the global directory named the file the tenant left eu
/// from as the one it came back to, and us's named none.
#[test]
fn a_move_across_regions_records_the_file_it_made() {
    let w = World::new("recorded");
    made_in_eu(&w, "acme");
    let in_eu = || {
        let d = Directory::load(Arc::clone(&w.global_db)).unwrap();
        d.placed_file("acme", "eu1")
    };
    let eu1 = || carried(w.eu1.port, "adm-recorded-eu1", "acme");
    let made = eu1();
    assert!(made.is_some());
    assert_eq!(in_eu(), Some(made));
    let (status, body) = move_to(&w, "acme", "us");
    assert_eq!(status, 200, "{body}");
    assert_eq!(in_eu(), None);
    let p = w.replicated("acme");
    let name = format!("us{}", p + 1);
    let d = Directory::load(Arc::clone(&w.us_db)).unwrap();
    let theirs = carried(w.us_nodes[p].port, &format!("adm-recorded-{name}"), "acme");
    assert!(theirs.is_some());
    assert_eq!(d.placed_file("acme", &name), Some(theirs));
    until("the move back goes", || {
        // Its claim held by a repair, for a moment.
        let (status, body) = move_to(&w, "acme", "eu");
        assert!(status == 200 || status == 409, "{body}");
        status == 200
    });
    let back = eu1();
    assert!(back.is_some() && back != made);
    assert_eq!(in_eu(), Some(back));
}

/// A copy from before its tenant went to another region and came back stays
/// on its node, onto the node it left too: it followed the file that went,
/// not the one that came. The global directory's row of that node named the
/// first still, and the repair took the copy back as one of the second --
/// where a failover in between had promoted a copy behind it, with the last
/// of the writes that one was never sent.
#[test]
fn a_copy_from_before_a_move_across_regions_stays() {
    let w = World::new("rowback");
    made_in_eu(&w, "acme");
    let (eu2, gate) = eu2_gated(&w);
    let on = |copy: &str| {
        let _ = shard(w.global, "POST", "/_shard/replicas", "");
        let (_, shown) = shard(w.global, "GET", "/_shard/tenants/acme", "");
        shown.contains(r#""node":"eu1""#) && shown.contains(&format!(r#""replica":"{copy}""#))
    };
    until("eu2 holds the replica", || on("eu2"));
    until("eu2 reads it", || {
        query(eu2.port, "acme", "get notes select title")
            .1
            .contains("made")
    });
    // eu2 cut off from the router, in eu1's zone now, so that eu3, of
    // another, is the replica's place from here.
    let put = |name: &str, addr: &str, zone: &str| {
        let body = format!(
            r#"{{"addr":"{addr}","token":"adm-rowback-{name}","region":"eu","zone":"{zone}"}}"#
        );
        let (status, answer) = shard(w.global, "PUT", &format!("/_shard/nodes/{name}"), &body);
        assert!(status == 200 || status == 201, "{answer}");
    };
    put("eu2", &gate.addr, "eu-a");
    gate.cut(" /_admin");
    gate.cut(" /health");
    let eu3 = node("rowback-eu3");
    put("eu3", &format!("127.0.0.1:{}", eu3.port), "eu-c");
    until("eu3 holds the replica", || {
        let _ = shard(w.global, "POST", "/_shard/nodes/eu2/failover", "");
        on("eu3")
    });
    let moved = |to: &str| {
        until("the move goes", || {
            // Its claim held by a repair, for a moment.
            let (status, body) = shard(w.global, "POST", "/_shard/tenants/acme/move", to);
            assert!(status == 200 || status == 409, "{body}");
            status == 200
        })
    };
    moved(r#"{"region":"us"}"#);
    // The copies the move deleted are named no more, the one cut off is.
    let named = |node: &str| {
        let d = Directory::load(Arc::clone(&w.global_db)).unwrap();
        d.placed_file("acme", node).is_some()
    };
    assert_eq!(["eu1", "eu2", "eu3"].map(named), [false, true, false]);
    w.replicated("acme");
    moved(r#"{"region":"eu","to":"eu1"}"#);
    until("eu3 holds the replica again", || on("eu3"));
    until("eu3 says it is ready", || {
        let target = "/_admin/tenants/acme/lineage";
        let (_, body) = call(eu3.port, "GET", target, "", Some("adm-rowback-eu3"));
        body.contains("\"ready\":true")
    });
    let copy = eu2.dir.join("acme.fennec");
    assert!(copy.exists());
    gate.open();
    for _ in 0..3 {
        let (_, body) = shard(w.global, "POST", "/_shard/replicas", "");
        assert!(copy.exists(), "taken back: {body}");
    }
}

/// A tenant that arrived in us by a move leaves it again while us is cut off
/// from the global router, whose note of that arrival, landed, stands in
/// us's copy of its directory. Read as a move of the tenant's out of us that
/// waits for its finish, it had us's router refuse each export, 409, asking
/// for a repair that had nothing to finish, for as long as the cut.
#[test]
fn an_arrival_noted_landed_in_a_stale_copy_refuses_no_export() {
    let mut w = World::new("stalenote");
    made_in_eu(&w, "acme");
    w.global_router.stop_moves_at("landed");
    let (status, body) = move_to(&w, "acme", "us");
    assert!(body.contains("after `landed`"), "{status} {body}");
    // A change after the note, in us's copy once it shows there.
    let mut d = Directory::load(Arc::clone(&w.global_db)).unwrap();
    d.set_region("later", Some(&["http://127.0.0.1:9".to_string()]))
        .unwrap();
    until("us's copy of the global directory has the note", || {
        let (_, listed) = shard(w.us, "GET", "/_shard/regions", "");
        listed.contains(r#""name":"later""#)
    });
    w.to_global.cut();
    w.restart_global();
    until("the move is finished", || w.move_finished("acme"));
    assert!(write_one(&w, "acme").contains(r#""count":2"#));
    until("the move back goes", || {
        // Its claim held by a repair of us's, for a moment.
        let (status, body) = move_to(&w, "acme", "eu");
        assert!(!body.contains("a repair"), "{status} {body}");
        status == 200
    });
    assert!(write_one(&w, "acme").contains(r#""count":3"#));
}
