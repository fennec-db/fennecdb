//! A node's tenants archived into a bucket under one fence for the node,
//! held to its guarantees: a real node of tenants, the root in a store in
//! memory that lists as R2 does (`bucket_line::mem`), at a hundredth of the
//! server's timings, each test waiting on events, bounded
//! (docs/design/replication.md#a-nodes-tenants-in-a-bucket).

use fennec_archive::archive::Target;
use fennec_archive::bucket_line::fence::{Fence, Options, Status};
use fennec_archive::bucket_line::follow::Archiving;
use fennec_archive::bucket_line::mem::{Client, MemObjects};
use fennec_archive::bucket_line::names::Name;
use fennec_archive::bucket_line::read::{self, View};
use fennec_archive::bucket_line::records::{
    Claim, Ends, Kind, LineKind, Note, Start, TenantLine, Word,
};
use fennec_archive::bucket_line::root::{self, LineAt, Root, Under};
use fennec_archive::bucket_line::writer::LineWriter;
use fennec_archive::bucket_line::{Line, Timings};
use fennec_archive::node_archive::bucket::{self, NodeArchiving};
use fennec_archive::node_archive::Restoring;
use fennec_archive::seal::Key;
use fennec_core::prelude::*;
use fennec_http::objects::Objects;
use fennec_http::tenants::{Replicated, Tenant, Tenants};
use fennec_http::{Config, Server};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const REPL: &str = "repl";

const T: Timings = Timings {
    renew: Duration::from_millis(100),
    valid: Duration::from_millis(300),
    lag: Duration::from_millis(300),
};

/// The settle pass at a hundredth of the server's 160 s.
const SETTLE: Duration = Duration::from_millis(1600);

/// The longest a test waits for what must happen.
const BOUND: Duration = Duration::from_secs(60);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "fennec-node-bucket-{}-{tag}-{:08x}",
        std::process::id(),
        fennec_http::crypto::id_u64() as u32
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn key() -> Key {
    Key::from_hex(&"5a".repeat(32)).unwrap()
}

struct Node {
    url: String,
    tenants: Arc<Tenants>,
}

/// A node of tenants that replicates them, as `fennec-server --dir
/// --replication-token --sync always` serves one; `follows`, the standby
/// of the node at that address.
fn node(dir: &Path, follows: Option<&str>) -> Node {
    fennec_http::audit::set_delay(0);
    let tenants = Arc::new(Tenants::new(dir).unwrap().with_replication(Replicated {
        token: REPL.into(),
        buffer: 8 << 20,
        upstream: follows.map(str::to_string),
        sync_on_write: true,
    }));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some("adm".into()),
        sync_on_write: true,
        ..Config::default()
    };
    let server = Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { url, tenants }
}

fn exec(t: &Tenant, sql: &str) {
    let durable = {
        let mut g = t.db.write().unwrap();
        g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        g.flush().unwrap()
    };
    if let Some(d) = durable {
        d().unwrap();
    }
}

fn seq(t: &Tenant) -> u64 {
    t.db.read().unwrap().change_seq()
}

type Rows = Vec<(u64, Vec<Value>)>;

fn rows(db: &Database) -> Rows {
    let r = db
        .query(&fennec_ql::parse_one("get notes").unwrap(), &[])
        .unwrap();
    r.rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| (r.id, r.values.clone()))
        .collect()
}

/// A tenant made, with a collection and `n` notes.
fn made(node: &Node, name: &str, n: usize) -> Arc<Tenant> {
    let t = node.tenants.create(name).unwrap();
    exec(&t, "create collection notes (title text, n int @hash)");
    for i in 0..n {
        exec(&t, &format!("put notes {{title: \"{name} {i}\", n: {i}}}"));
    }
    t
}

fn write(t: &Tenant, i: usize) {
    exec(t, &format!("put notes {{title: \"more {i}\", n: {i}}}"));
}

fn options(dir: &Path) -> NodeArchiving {
    let mut na = NodeArchiving::new(Archiving {
        timings: T,
        put_every: Duration::from_millis(20),
        image_every: Duration::from_secs(3600),
        keep: None,
        settle: SETTLE,
        host: "test".into(),
        version: "0.0.0".into(),
    });
    na.settle = SETTLE;
    na.scratch = dir.join(format!(
        "scratch-{:08x}",
        fennec_http::crypto::id_u64() as u32
    ));
    na
}

/// An archiver of every tenant of the node at `url` into the root at
/// `objects`, on its own thread: what it said kept.
struct Archiver {
    stop: Arc<AtomicBool>,
    done: std::thread::JoinHandle<std::io::Result<()>>,
    said: Arc<Mutex<Vec<String>>>,
}

fn archiver(objects: Arc<dyn Objects>, key: Option<Key>, url: &str, na: NodeArchiving) -> Archiver {
    let stop = Arc::new(AtomicBool::new(false));
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let (flag, url, words) = (Arc::clone(&stop), url.to_string(), Arc::clone(&said));
    let done = std::thread::spawn(move || {
        let upstream = fennec_archive::node_archive::node_upstream(&url, REPL.into()).unwrap();
        let report = move |s: &str| words.lock().unwrap().push(s.to_string());
        bucket::follow(objects, key, &upstream, &na, &flag, &report)
    });
    Archiver { stop, done, said }
}

impl Archiver {
    fn finish(self) -> std::io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        self.done.join().unwrap()
    }

    fn said(&self, what: &str) -> bool {
        self.said.lock().unwrap().iter().any(|s| s.contains(what))
    }

    fn wait_said(&self, what: &str) {
        self.until(&format!("the archiver did not say `{what}`"), || {
            self.said(what)
        });
    }

    /// Waits until `cond` holds, [`BOUND`] at most, a failure naming
    /// everything the archiver said: what it waited on and could not do.
    fn until(&self, what: &str, cond: impl FnMut() -> bool) {
        until_else(cond, || {
            let said = self.said.lock().unwrap().join("\n  ");
            format!("{what}; the archiver said:\n  {said}")
        });
    }
}

/// Waits until `cond` holds, [`BOUND`] at most.
fn until(what: &str, cond: impl FnMut() -> bool) {
    until_else(cond, || what.to_string());
}

/// Waits until `cond` holds, [`BOUND`] at most, failing with `why`.
fn until_else(mut cond: impl FnMut() -> bool, why: impl FnOnce() -> String) {
    let deadline = Instant::now() + BOUND;
    while !cond() {
        if Instant::now() >= deadline {
            panic!("{}", why());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The changes of the images in the line `label`, by their keys.
fn images_in(m: &MemObjects, label: &str) -> Vec<u64> {
    let prefix = format!("{label}/image-");
    m.keys()
        .iter()
        .filter_map(|k| {
            k.strip_prefix(prefix.as_str())?
                .split('-')
                .next()?
                .parse()
                .ok()
        })
        .collect()
}

fn has(m: &MemObjects, key: &str) -> bool {
    m.bytes(key).is_some()
}

/// The line `label` of the root at `objects`, read as any line, no root
/// read.
fn line_of(objects: &Arc<dyn Objects>, label: &str, key: Option<Key>) -> Option<Line> {
    Line::open(Under::new(Arc::clone(objects), format!("{label}/")), key).unwrap()
}

/// The end of the line `label`, as a holder reads it.
fn end_of(objects: &Arc<dyn Objects>, label: &str, key: Option<Key>) -> u64 {
    let Some(line) = line_of(objects, label, key) else {
        return 0;
    };
    let view = View::read(&line).unwrap();
    read::line_end(&line, &view).map_or(0, |e| e.0)
}

fn archived(objects: &Arc<dyn Objects>, label: &str, key: Option<Key>, seq: u64) {
    until(&format!("{label} did not reach {seq}"), || {
        end_of(objects, label, key.clone()) >= seq
    });
}

/// The line `label` restored to its end, read as any line: its rows.
fn restored(objects: &Arc<dyn Objects>, label: &str, key: Option<Key>, d: &Path) -> Rows {
    let line = line_of(objects, label, key).unwrap();
    let out = d.join(format!(
        "{label}-{:08x}.fennec",
        fennec_http::crypto::id_u64() as u32
    ));
    read::restore(&line, &out, Target::End, &d.join("restore-scratch")).unwrap();
    let db = fennec_core::fs::open(&out).unwrap();
    let r = rows(&db);
    drop(db);
    let _ = std::fs::remove_file(&out);
    r
}

fn root_of(objects: Arc<dyn Objects>, key: Option<Key>) -> Root {
    Root::open(objects, key).unwrap().unwrap()
}

fn obj(c: &Arc<Client>) -> Arc<dyn Objects> {
    Arc::clone(c) as Arc<dyn Objects>
}

/// A way to the node whose connections a test cuts, and which, shut,
/// takes none: the archiver's stream made again, or kept from the node.
struct Proxy {
    url: String,
    open: Arc<AtomicBool>,
    conns: Arc<Mutex<Vec<TcpStream>>>,
}

fn proxy(to: &str) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let to = to.trim_start_matches("http://").to_string();
    let open = Arc::new(AtomicBool::new(true));
    let conns: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
    let (o, c) = (Arc::clone(&open), Arc::clone(&conns));
    std::thread::spawn(move || {
        for a in listener.incoming() {
            let Ok(a) = a else { continue };
            if !o.load(Ordering::SeqCst) {
                let _ = a.shutdown(Shutdown::Both);
                continue;
            }
            let Ok(b) = TcpStream::connect(&to) else {
                continue;
            };
            let mut held = c.lock().unwrap();
            held.push(a.try_clone().unwrap());
            held.push(b.try_clone().unwrap());
            drop(held);
            let ways = [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)];
            for (mut from, mut into) in ways {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut into);
                    let _ = into.shutdown(Shutdown::Both);
                    let _ = from.shutdown(Shutdown::Both);
                });
            }
        }
    });
    Proxy { url, open, conns }
}

impl Proxy {
    /// Every connection through it closed: a stream ended under its reader.
    fn cut(&self) {
        for s in self.conns.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    /// Shut, every connection cut and none taken; open again.
    fn shut(&self, on: bool) {
        self.open.store(!on, Ordering::SeqCst);
        if on {
            self.cut();
        }
    }
}

/// Guarantee 2: idle tenants cost nothing. A node of many tenants, each
/// written once and archived; a second holder takes over after a clean
/// stop, settles, and then its requests over 50 renewals are a lone
/// fence's within its count, no line holding a `.start` of its
/// generation. Mutations: a `.start` put eagerly at the takeover; an image
/// or a prune of a tenant not written.
#[test]
fn idle_tenants_cost_the_fence_alone() {
    const N: usize = 1001;
    let d = scratch("idle");
    let n = node(&d.join("node"), None);
    let ts: Vec<Arc<Tenant>> = (0..N).map(|i| made(&n, &format!("t{i}"), 1)).collect();
    let m = MemObjects::new();
    let a1 = archiver(obj(&m.client()), None, &n.url, options(&d));
    until("every tenant's line began", || {
        m.keys().iter().filter(|k| k.ends_with("/began")).count() == N
    });
    a1.finish().unwrap();
    drop(ts);
    let c2 = m.client();
    let mut na = options(&d);
    na.archiving.image_every = Duration::from_millis(500);
    na.archiving.keep = Some(Duration::from_secs(3600));
    let a2 = archiver(obj(&c2), None, &n.url, na);
    a2.wait_said("settled every line");
    // A lone fence over its own store, beside it, the same window.
    let lone = MemObjects::new();
    let cl = lone.client();
    let opts = Options {
        kind: Kind::Archiver,
        host: "lone".into(),
        version: "0.0.0".into(),
    };
    let f = Fence::start(
        Arc::new(Line::open_or_make(obj(&cl), None, 1).unwrap()),
        T,
        opts,
    )
    .unwrap();
    f.wait(BOUND, |s| matches!(s, Status::Holding { .. }));
    let (r0, l0) = (c2.requests(), cl.requests());
    std::thread::sleep(T.renew * 50);
    let (r1, l1) = (c2.requests() - r0, cl.requests() - l0);
    f.stop();
    a2.finish().unwrap();
    assert!(
        r1 <= l1 + l1 / 5 + 4,
        "the archiver of {N} idle tenants made {r1} requests in 50 renewals, a lone fence {l1}"
    );
    let begun: Vec<String> = m
        .keys()
        .into_iter()
        .filter(|k| !k.starts_with('.') && k.ends_with("/gen/0000000002.start"))
        .collect();
    assert!(
        begun.is_empty(),
        "idle lines begun: {:?}",
        &begun[..begun.len().min(5)]
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 3: a tenant's line is a line alone. Restored and verified with
/// no read of its root, plain and sealed; sealed, it binds its tenant.
#[test]
fn a_tenants_line_restores_alone() {
    for sealed in [false, true] {
        let key = sealed.then(key);
        let d = scratch("alone");
        let n = node(&d.join("node"), None);
        let acme = made(&n, "acme", 20);
        let beta = made(&n, "beta", 3);
        let m = MemObjects::new();
        let o = obj(&m.client());
        let a = archiver(Arc::clone(&o), key.clone(), &n.url, options(&d));
        archived(&o, "acme", key.clone(), seq(&acme));
        archived(&o, "beta", key.clone(), seq(&beta));
        write(&acme, 100);
        archived(&o, "acme", key.clone(), seq(&acme));
        a.finish().unwrap();
        let want = rows(&acme.db.read().unwrap());
        let gets_before = m.take_gets();
        drop(gets_before);
        assert_eq!(restored(&o, "acme", key.clone(), &d), want, "{sealed}");
        let line = line_of(&o, "acme", key.clone()).unwrap();
        assert_eq!(line.tenant(), Some("acme"));
        let v = root::verify_line(&line, &d.join("verify")).unwrap();
        assert!(v.images >= 1, "{v:?}");
        assert!(
            m.take_gets().iter().all(|k| k.starts_with("acme/")),
            "a tenant's line read something of its root"
        );
        if sealed {
            // Its objects copied under another tenant's prefix, its record
            // naming that tenant: the seal names acme, and refuses.
            for k in m.keys() {
                if let Some(rest) = k.strip_prefix("acme/") {
                    m.put_raw(&format!("evil/{rest}"), &m.bytes(&k).unwrap());
                }
            }
            let mut rec = line.record.clone();
            rec.kind = LineKind::Tenant {
                tenant: "evil".into(),
                node: match rec.kind {
                    LineKind::Tenant { node, .. } => node,
                    _ => unreachable!(),
                },
            };
            m.put_raw("evil/fennec-line", &rec.encode());
            let evil = line_of(&o, "evil", key.clone()).unwrap();
            let out = d.join("evil.fennec");
            let e = read::restore(&evil, &out, Target::End, &d.join("evil-scratch")).unwrap_err();
            assert!(!out.exists(), "{e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Holds generation 1's renewals and its put of `acme`'s next segment,
/// until 2 claims: the put is on its way as 1's lease lapses. One write, so
/// the segment held holds every write since: writes a `put_every` apart
/// would leave the later ones for a segment the lost generation never
/// sends, and the line short of the node.
fn late_segment_of_one(
    m: &MemObjects,
    n: &Node,
    acme: &Tenant,
    d: &Path,
) -> (Archiver, Arc<Client>) {
    let c1 = m.client();
    let a1 = archiver(obj(&c1), None, &n.url, options(d));
    archived(&obj(&m.client()), "acme", None, seq(acme));
    c1.hold_puts("acme/writes-");
    write(acme, 10);
    until("1's segment was not sent", || c1.held() >= 1);
    c1.hold_puts(".node/lease/");
    (a1, c1)
}

/// Guarantee 4: a tenant's `.start` is at the end read after the claim,
/// before the generation's first object. Generation 1's segment for
/// `acme` held across 2's claim; 2 writes to `acme`; the held put let go
/// lands past 2's start and a restore passes it over. Mutations: `.start`
/// at the node's place rather than the bucket's; `.start` after the first
/// segment; `after` naming the node's history rather than the head read.
#[test]
fn late_put_of_an_ended_root_generation_is_passed_over() {
    let d = scratch("late-put");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let (a1, c1) = late_segment_of_one(&m, &n, &acme, &d);
    let a2 = archiver(obj(&m.client()), None, &n.url, options(&d));
    until("2 did not begin acme", || {
        has(&m, "acme/gen/0000000002.start")
    });
    archived(&o, "acme", None, seq(&acme));
    c1.let_puts_go();
    let late = || {
        m.keys()
            .into_iter()
            .filter(|k| k.starts_with("acme/writes-") && k.ends_with(".g0000000001.log"))
            .count()
    };
    let before = late();
    until("1's held segment did not land", || {
        late() > before || c1.held() == 0
    });
    a1.finish().unwrap();
    write(&acme, 50);
    archived(&o, "acme", None, seq(&acme));
    a2.finish().unwrap();
    let line = line_of(&o, "acme", None).unwrap();
    let view = View::read(&line).unwrap();
    let two = view.start(2).unwrap().unwrap();
    assert_eq!(two.after, 1);
    assert_eq!(view.range(1).unwrap().unwrap().1, Some(two.change));
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 4, a tenant 2 does not write to: its range stays open, the
/// late segment read as the node's writes; then bounded once 2 writes.
#[test]
fn an_idle_tenants_late_put_continues_its_line() {
    let d = scratch("late-idle");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let (a1, c1) = late_segment_of_one(&m, &n, &acme, &d);
    let c2 = m.client();
    c2.hold_puts("acme/");
    let a2 = archiver(obj(&c2), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    until("2 did not try to begin acme", || c2.held() >= 1);
    c1.let_puts_go();
    until("1's held segment did not land", || {
        end_of(&o, "acme", None) >= seq(&acme)
    });
    // 1's range open: the late segment read, the node's own writes.
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    a1.finish().unwrap();
    c2.let_puts_go();
    until("2 did not begin acme", || {
        has(&m, "acme/gen/0000000002.start")
    });
    write(&acme, 60);
    archived(&o, "acme", None, seq(&acme));
    a2.finish().unwrap();
    let line = line_of(&o, "acme", None).unwrap();
    let view = View::read(&line).unwrap();
    let two = view.start(2).unwrap().unwrap();
    assert_eq!(view.range(1).unwrap().unwrap().1, Some(two.change));
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 5: the root's manifest and `.end` only after every put of the
/// generation returned. A put held as a stop is asked: every other line
/// ends, and the root's records wait for it. Mutation: the root's `.end`
/// before the workers drained.
#[test]
fn the_roots_end_follows_every_put() {
    let d = scratch("ends");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let beta = made(&n, "beta", 3);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    archived(&o, "beta", None, seq(&beta));
    write(&beta, 7);
    archived(&o, "beta", None, seq(&beta));
    c.hold_puts("acme/writes-");
    write(&acme, 9);
    until("acme's segment was not sent", || c.held() >= 1);
    a.stop.store(true, Ordering::SeqCst);
    until("beta did not end", || has(&m, "beta/gen/0000000001.end"));
    assert!(!has(&m, ".node/ends/0000000001"));
    assert!(!has(&m, ".node/gen/0000000001.end"));
    c.let_puts_go();
    a.finish().unwrap();
    assert!(has(&m, "acme/gen/0000000001.end"));
    let ends = root_of(Arc::clone(&o), None).ends(1).unwrap().unwrap();
    assert_eq!(ends.lines.len(), 2);
    let acme_end = ends.lines.iter().find(|l| l.tenant == "acme").unwrap();
    assert_eq!(acme_end.end, seq(&acme));
    assert!(has(&m, ".node/gen/0000000001.end"));
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 6: a tenant's line is no server's home, and a server's line
/// is no tenant's: refused by kind, the others archived. Mutation: the
/// kind check removed.
#[test]
fn a_tenants_line_is_no_servers_home() {
    let d = scratch("home");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 2);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    a.finish().unwrap();
    let at: Arc<dyn Objects> = Under::new(Arc::clone(&o), "acme/");
    let e = Line::open_or_make(Arc::clone(&at), None, now_ms())
        .err()
        .unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(e.to_string().contains("tenant `acme`'s line"), "{e}");
    assert!(Line::open(at, None).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_servers_line_is_no_tenants() {
    let d = scratch("servers");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 2);
    let beta = made(&n, "beta", 2);
    let m = MemObjects::new();
    let o = obj(&m.client());
    Line::open_or_make(Under::new(Arc::clone(&o), "acme/"), None, now_ms()).unwrap();
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "beta", None, seq(&beta));
    a.wait_said("one database's line");
    a.finish().unwrap();
    let line = line_of(&o, "acme", None).unwrap();
    assert_eq!(line.record.kind, LineKind::Database);
    assert!(!m
        .keys()
        .iter()
        .any(|k| k.starts_with("acme/") && k != "acme/fennec-line"));
    drop(acme);
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 6: a writer pointed once at the wrong prefix leaves no key
/// there, and the right one goes on. Mutation: the cross HEAD removed, or
/// made after the create.
#[test]
fn a_misdirected_start_leaves_nothing() {
    let d = scratch("misdirected");
    let n = node(&d.join("node"), None);
    let _t = made(&n, "acme", 1);
    // A node archiver at a server's prefix.
    let m = MemObjects::new();
    let o = obj(&m.client());
    Line::open_or_make(Arc::clone(&o), None, now_ms()).unwrap();
    let before = m.keys();
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    // Refused at once: an archiver that took the prefix would follow the
    // node until stopped.
    let refused = Instant::now() + Duration::from_secs(10);
    while !a.done.is_finished() {
        if Instant::now() > refused {
            a.stop.store(true, Ordering::SeqCst);
            let _ = a.done.join();
            panic!("the archiver took a server's prefix as its root");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let e = a.done.join().unwrap().unwrap_err();
    assert!(e.to_string().contains("one database's line"), "{e}");
    assert_eq!(m.keys(), before);
    Line::open_or_make(Arc::clone(&o), None, now_ms()).unwrap();
    // A server at a node's root.
    let m = MemObjects::new();
    let o = obj(&m.client());
    Root::open_or_make(Arc::clone(&o), None, now_ms()).unwrap();
    let before = m.keys();
    let e = Line::open_or_make(Arc::clone(&o), None, now_ms())
        .err()
        .unwrap();
    assert!(e.to_string().contains("a node's root"), "{e}");
    assert_eq!(m.keys(), before);
    Root::open_or_make(Arc::clone(&o), None, now_ms()).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 6: a database's line and a node's root made at one prefix at
/// once, a hundred rounds: never both written; where both records stay,
/// both refuse, naming the key to remove.
#[test]
fn a_root_and_a_line_never_share_a_prefix() {
    for _ in 0..100 {
        let m = MemObjects::new();
        let (a, b) = (obj(&m.client()), obj(&m.client()));
        let go = Arc::new(Barrier::new(2));
        let g = Arc::clone(&go);
        let root = std::thread::spawn(move || {
            g.wait();
            Root::open_or_make(a, None, 1).map(|_| ())
        });
        go.wait();
        let line = Line::open_or_make(b, None, 1).map(|_| ());
        let root = root.join().unwrap();
        assert!(!(root.is_ok() && line.is_ok()), "both wrote one prefix");
        let both = m.bytes("fennec-line").is_some() && m.bytes(".node/fennec-line").is_some();
        for e in [root.err(), line.err()].into_iter().flatten() {
            let e = e.to_string();
            assert!(e.contains("remove by hand") || e.contains("holds"), "{e}");
        }
        if both {
            // Both kinds refuse the prefix at every start, saying how to
            // clear it.
            let o = obj(&m.client());
            for e in [
                Line::open_or_make(Arc::clone(&o), None, 1).err().unwrap(),
                Root::open_or_make(o, None, 1).err().unwrap(),
            ] {
                let e = e.to_string();
                assert!(e.contains("remove by hand"), "{e}");
                assert!(
                    e.contains("`.node/fennec-line`") && e.contains("`fennec-line`"),
                    "{e}"
                );
            }
        }
    }
}

/// Guarantee 6: a tenant whose label is another root's prefix is passed
/// over, said, rather than its line laid among that root's keys.
#[test]
fn a_tenant_under_another_root_is_passed_over() {
    let d = scratch("nested");
    let n = node(&d.join("node"), None);
    let _acme = made(&n, "acme", 1);
    let beta = made(&n, "beta", 1);
    let m = MemObjects::new();
    let o = obj(&m.client());
    Root::open_or_make(Under::new(Arc::clone(&o), "acme/"), None, now_ms()).unwrap();
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "beta", None, seq(&beta));
    a.wait_said("a node's root");
    a.finish().unwrap();
    assert!(!has(&m, "acme/fennec-line"));
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 7: a tenant restored to an earlier moment -- here another
/// made under its name -- begins a numbered line; the old one ends and is
/// noted gone; a restore to a moment takes the line that began last by
/// then. Mutations: the old line written on; the number reused.
#[test]
fn a_diverged_tenant_begins_line_two() {
    let d = scratch("diverged");
    let n = node(&d.join("node"), None);
    let old = made(&n, "acme", 6);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&old));
    let old_rows = rows(&old.db.read().unwrap());
    let before = now_ms();
    std::thread::sleep(Duration::from_millis(5));
    drop(old);
    n.tenants.delete("acme").unwrap();
    let new = made(&n, "acme", 2);
    until("line 2 did not begin", || has(&m, "acme.000002/began"));
    archived(&o, "acme.000002", None, seq(&new));
    a.finish().unwrap();
    assert!(has(&m, ".node/lines/acme.000002"));
    assert!(has(&m, "acme/gen/0000000001.end"));
    let line1 = line_of(&o, "acme", None).unwrap();
    assert_eq!(root::last_word(&line1).unwrap().0, Word::Gone);
    let r = root_of(Arc::clone(&o), None);
    let out = d.join("end");
    let done = root::restore_all(&r, &out, Target::End, &d.join("s1")).unwrap();
    assert!(
        matches!(&done[..], [(t, Restoring::Restored(_, l))] if t == "acme" && l == "acme.000002"),
        "{done:?}"
    );
    let db = fennec_core::fs::open(out.join("acme.fennec")).unwrap();
    assert_eq!(rows(&db), rows(&new.db.read().unwrap()));
    drop(db);
    let out = d.join("before");
    let done = root::restore_all(&r, &out, Target::Time(before), &d.join("s2")).unwrap();
    assert!(
        matches!(&done[..], [(_, Restoring::Restored(_, l))] if l == "acme"),
        "{done:?}"
    );
    let db = fennec_core::fs::open(out.join("acme.fennec")).unwrap();
    assert_eq!(rows(&db), old_rows);
    drop(db);
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 7: an ended generation's line record landing late names a
/// line that never began, which every reader and holder passes over.
/// Mutation: the highest-numbered record taken whether or not it began.
#[test]
fn a_late_line_record_is_passed_over() {
    let d = scratch("late-record");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    a1.finish().unwrap();
    let a2 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let late = TenantLine {
        tenant: "acme".into(),
        made: now_ms(),
        gen: 1,
        history: 0xdead,
    };
    m.put_raw(&root::record_key("acme", 2), &late.encode());
    write(&acme, 40);
    archived(&o, "acme", None, seq(&acme));
    a2.finish().unwrap();
    let a3 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("3 did not hold the root", || {
        has(&m, ".node/gen/0000000003.start")
    });
    write(&acme, 41);
    archived(&o, "acme", None, seq(&acme));
    a3.finish().unwrap();
    assert!(!m.keys().iter().any(|k| k.starts_with("acme.000002/")));
    let r = root_of(Arc::clone(&o), None);
    let done = root::restore_all(&r, &d.join("out"), Target::End, &d.join("s")).unwrap();
    assert!(
        matches!(&done[..], [(_, Restoring::Restored(_, l))] if l == "acme"),
        "{done:?}"
    );
    // Verified as read: the record that never began is no line, and no
    // failure. Mutation: `verify_all` taking every record's line.
    let verified = root::verify_all(&r, &d.join("v")).unwrap();
    assert!(
        matches!(&verified[..], [(l, Ok(_))] if l == "acme"),
        "{verified:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 8: notes in order, a late note of an ended generation passed
/// over where a later generation's note precedes it. Mutations: notes read
/// by time; the generation ignored.
#[test]
fn a_late_note_is_passed_over() {
    let m = MemObjects::new();
    let r = Root::open_or_make(obj(&m.client()), None, 1).unwrap();
    let at = LineAt {
        tenant: "acme".into(),
        n: 1,
        label: "acme".into(),
    };
    let line = r.make_line(&at, 1).unwrap();
    root::put_note(&line, 1, 1, Note { gone: true, at: 10 }).unwrap();
    root::put_note(
        &line,
        2,
        2,
        Note {
            gone: false,
            at: 20,
        },
    )
    .unwrap();
    // Generation 1's note, landing late at the next number, later by time.
    root::put_note(&line, 3, 1, Note { gone: true, at: 30 }).unwrap();
    assert_eq!(root::last_word(&line).unwrap(), (Word::Back, 3));
    assert_eq!(
        root::standing(&root::notes(&line).unwrap()),
        [(1, 1), (2, 2)]
    );
}

/// Guarantee 9: gone and back within a generation, on the same history,
/// goes on in one line: notes, no `.end`, no second line. Mutation: an
/// `.end` at `G`.
#[test]
fn gone_and_back_in_one_generation() {
    let d = scratch("gone-back");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    n.tenants.freeze("acme").unwrap();
    let image = n.tenants.export("acme").unwrap();
    drop(acme);
    n.tenants.delete("acme").unwrap();
    until("gone was not noted", || {
        m.keys().iter().any(|k| k.starts_with("acme/presence-"))
    });
    n.tenants.import("acme", &image).unwrap();
    let acme = n.tenants.get("acme").unwrap();
    write(&acme, 30);
    archived(&o, "acme", None, seq(&acme));
    let line = line_of(&o, "acme", None).unwrap();
    until("back was not noted", || {
        root::last_word(&line).unwrap().0 == Word::Back
    });
    a.finish().unwrap();
    assert!(!m.keys().iter().any(|k| k.starts_with("acme.")));
    let ends: Vec<String> = m
        .keys()
        .into_iter()
        .filter(|k| k.starts_with("acme/gen/") && k.ends_with(".end"))
        .collect();
    assert_eq!(ends, ["acme/gen/0000000001.end"], "one `.end`, the stop's");
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 9: a standby's tenant promoted: the stream's lineage written
/// as a history object in its line, no new line.
#[test]
fn a_promotion_writes_a_history() {
    let d = scratch("promoted");
    let p = node(&d.join("primary"), None);
    let s = node(&d.join("standby"), Some(&p.url));
    let t = made(&p, "t", 3);
    s.tenants
        .import("t", &p.tenants.export("t").unwrap())
        .unwrap();
    s.tenants.follow("t", None).unwrap();
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a = archiver(Arc::clone(&o), None, &s.url, options(&d));
    write(&t, 10);
    archived(&o, "t", None, seq(&t));
    drop(t);
    let (_, id) = s.tenants.promote("t").unwrap();
    let st = s.tenants.get("t").unwrap();
    write(&st, 20);
    archived(&o, "t", None, seq(&st));
    let line = line_of(&o, "t", None).unwrap();
    until("the line did not take the new history", || {
        let view = View::read(&line).unwrap();
        fennec_archive::bucket_line::follow::line_history(&line, &view)
            .unwrap()
            .current()
            == id
    });
    a.finish().unwrap();
    assert!(!m.keys().iter().any(|k| k.starts_with("t.")));
    assert_eq!(restored(&o, "t", None, &d), rows(&st.db.read().unwrap()));
    let _ = std::fs::remove_dir_all(&d);
}

/// A line of `gens` generations of the root under `acme`, each with a
/// segment and an `.end` but the last, which crashed.
fn line_of_gens(gens: u64) -> (MemObjects, LineAt) {
    let m = MemObjects::new();
    let r = Root::open_or_make(obj(&m.client()), None, 1).unwrap();
    let at = LineAt {
        tenant: "acme".into(),
        n: 1,
        label: "acme".into(),
    };
    let line = Arc::new(r.make_line(&at, 1).unwrap());
    let mut db = Database::new();
    let tap = Tap::default();
    db.set_sink(Box::new(tap.clone()));
    let run = |db: &mut Database, sql: &str| {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        tap.0.lock().unwrap().pop().unwrap()
    };
    let mut at_change = 0;
    for g in 1..=gens {
        let head = View::read(&line).unwrap().below(g).head().unwrap_or(0);
        let start = Start {
            change: at_change,
            time: 0,
            history: 0,
            after: head,
        };
        let mut w = LineWriter::begin_in_root(Arc::clone(&line), g, start, db.history()).unwrap();
        if g == 1 {
            let rec = run(&mut db, "create collection notes (n int)");
            w.segment(1, &[1], &rec).unwrap();
            let image = db.snapshot();
            w.images()
                .image(db.change_seq(), image.len() as u64, &mut |out| {
                    out.write_all(&image)
                })
                .unwrap();
            w.imaged(db.change_seq()).unwrap();
        }
        let first = db.change_seq() + 1;
        let rec = run(&mut db, &format!("put notes {{n: {g}}}"));
        w.segment(first, &[g], &rec).unwrap();
        at_change = w.at();
        if g < gens {
            let end = fennec_archive::bucket_line::records::End {
                change: w.at(),
                time: w.latest(),
            };
            fennec_archive::bucket_line::writer::put_record(&line, Name::End(g), g, &end.encode())
                .unwrap();
        }
    }
    (m, at)
}

#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Vec<Vec<u8>>>>);

impl fennec_core::engine::Sink for Tap {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// Guarantee 10: a takeover after a crash reads each line once, its
/// requests bounded by its newest generations: a line of eleven
/// generations costs what a line of one does, within one request.
/// Mutation: `View` fetching every record.
#[test]
fn a_takeover_reads_each_line_once() {
    let mut counts = Vec::new();
    for gens in [1, 11] {
        let (m, at) = line_of_gens(gens);
        let c = m.client();
        let r = root_of(obj(&c), None);
        let before = c.requests();
        let (end, _) = bucket::line_place(&r, &[at]).unwrap().unwrap();
        assert_eq!(end, gens + 1);
        counts.push(c.requests() - before);
    }
    assert!(
        counts[1] <= counts[0] + 1,
        "a takeover read 1 generation in {} requests, 11 in {}",
        counts[0],
        counts[1]
    );
}

/// Guarantee 10: after a clean stop the next holder reads the manifest,
/// one GET, and no line until it writes there or settles; a line the
/// manifest lacks is read in full; a manifest of a generation that did not
/// end cleanly is not read. Mutation: a manifest trusted after a crash.
#[test]
fn a_handover_reads_the_manifest() {
    let d = scratch("manifest");
    let n = node(&d.join("node"), None);
    let ts: Vec<Arc<Tenant>> = ["a", "b", "c"].iter().map(|t| made(&n, t, 2)).collect();
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    for (t, name) in ts.iter().zip(["a", "b", "c"]) {
        archived(&o, name, None, seq(t));
    }
    a1.finish().unwrap();
    // The manifest put again without `c`: `c` is read in full.
    let r = root_of(Arc::clone(&o), None);
    let mut ends = r.ends(1).unwrap().unwrap();
    ends.lines.retain(|l| l.tenant != "c");
    m.put_raw(".node/ends/0000000001", &ends.encode());
    m.take_gets();
    let mut na = options(&d);
    na.settle = Duration::from_secs(3600);
    let a2 = archiver(Arc::clone(&o), None, &n.url, na);
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let gets = m.take_gets();
    assert!(
        gets.iter().any(|k| k == ".node/ends/0000000001"),
        "{gets:?}"
    );
    assert!(
        !gets
            .iter()
            .any(|k| k.starts_with("a/") || k.starts_with("b/")),
        "{gets:?}"
    );
    assert!(gets.iter().any(|k| k.starts_with("c/")), "{gets:?}");
    a2.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 10's last clause: a manifest whose generation has no `.end`
/// -- its holder crashed -- is not read, and every line is.
#[test]
fn a_manifest_after_a_crash_is_not_read() {
    let d = scratch("crashed");
    let n = node(&d.join("node"), None);
    let a_t = made(&n, "a", 2);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let c1 = m.client();
    let a1 = archiver(obj(&c1), None, &n.url, options(&d));
    archived(&o, "a", None, seq(&a_t));
    // Its client cut: its stop puts nothing, its lease lapses.
    c1.cut(true);
    let _ = a1.finish();
    assert!(!has(&m, ".node/gen/0000000001.end"));
    m.put_raw(".node/ends/0000000001", &Ends::default().encode());
    m.take_gets();
    let a2 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let gets = m.take_gets();
    assert!(
        !gets.iter().any(|k| k.starts_with(".node/ends/")),
        "{gets:?}"
    );
    assert!(gets.iter().any(|k| k.starts_with("a/")), "{gets:?}");
    write(&a_t, 9);
    archived(&o, "a", None, seq(&a_t));
    a2.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 11: one tenant's slow put holds up no other. Mutation: one
/// queue for every put.
#[test]
fn one_tenants_slow_put_holds_up_no_other() {
    let d = scratch("slow");
    let n = node(&d.join("node"), None);
    let slow = made(&n, "slow", 2);
    let fast = made(&n, "fast", 2);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let a = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "slow", None, seq(&slow));
    archived(&o, "fast", None, seq(&fast));
    c.hold_puts("slow/");
    write(&slow, 10);
    until("slow's put was not sent", || c.held() >= 1);
    for i in 0..5 {
        write(&fast, 20 + i);
    }
    archived(&o, "fast", None, seq(&fast));
    assert!(end_of(&o, "slow", None) < seq(&slow));
    c.let_puts_go();
    archived(&o, "slow", None, seq(&slow));
    a.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// The plain bytes of `label`'s segments after its last rollup: what its
/// writer keeps in memory.
fn unrolled(m: &MemObjects, label: &str) -> usize {
    let keys = m.keys();
    let rolled = keys
        .iter()
        .filter_map(
            |k| match Name::parse(k.strip_prefix(&format!("{label}/"))?) {
                Some(Name::Rollup { last, .. }) => Some(last),
                _ => None,
            },
        )
        .max()
        .unwrap_or(0);
    keys.iter()
        .filter(
            |k| match k.strip_prefix(&format!("{label}/")).and_then(Name::parse) {
                Some(Name::Segment { first, .. }) => first > rolled,
                _ => false,
            },
        )
        .map(|k| m.bytes(k).unwrap().len())
        .sum()
}

/// Guarantee 12: the writers' spills are held to their budget across
/// tenants, the largest rolled up early. Mutation: no budget.
#[test]
fn the_spill_is_held_to_its_budget() {
    let d = scratch("spill");
    let n = node(&d.join("node"), None);
    let names = ["a", "b", "c", "d"];
    let ts: Vec<Arc<Tenant>> = names.iter().map(|t| made(&n, t, 1)).collect();
    let m = MemObjects::new();
    let o = obj(&m.client());
    let mut na = options(&d);
    na.spill_most = 64 << 10;
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    for (t, name) in ts.iter().zip(names) {
        archived(&o, name, None, seq(t));
    }
    let text = "x".repeat(4000);
    for i in 0..30 {
        for t in &ts {
            exec(t, &format!("put notes {{title: \"{text}\", n: {i}}}"));
        }
    }
    for (t, name) in ts.iter().zip(names) {
        archived(&o, name, None, seq(t));
    }
    a.finish().unwrap();
    assert!(
        m.keys().iter().any(|k| k.contains("/roll-")),
        "no rollup came before its ten minutes"
    );
    let total: usize = names.iter().map(|l| unrolled(&m, l)).sum();
    assert!(
        total <= (64 << 10) + (64 << 10) / 4,
        "{total} bytes unrolled"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 13: the archiver's threads do not grow with tenants.
/// Mutation: a fence or a thread a tenant.
#[test]
fn threads_do_not_grow_with_tenants() {
    let mut seen = Vec::new();
    for count in [10, 1001] {
        let d = scratch(&format!("threads-{count}"));
        let n = node(&d.join("node"), None);
        let ts: Vec<Arc<Tenant>> = (0..count).map(|i| made(&n, &format!("t{i}"), 1)).collect();
        let m = MemObjects::new();
        let na = options(&d);
        let threads = Arc::clone(&na.threads);
        let a = archiver(obj(&m.client()), None, &n.url, na);
        until("every tenant's line began", || {
            m.keys().iter().filter(|k| k.ends_with("/began")).count() == count
        });
        a.wait_said("settled every line");
        seen.push(threads.load(Ordering::SeqCst));
        a.finish().unwrap();
        drop(ts);
        let _ = std::fs::remove_dir_all(&d);
    }
    assert_eq!(seen[0], seen[1], "{seen:?}");
    assert_eq!(seen[0], bucket::WORKERS + 2);
}

/// Guarantee 14: a hostile root is refused by name -- a label out of
/// shape, a record naming another tenant, a line of another root, a
/// sealed note of another tenant, a key of no form. Mutation: a field
/// read loosely.
#[test]
fn hostile_root() {
    let m = MemObjects::new();
    let o = obj(&m.client());
    let r = Root::open_or_make(Arc::clone(&o), Some(key()), 1).unwrap();
    let at = |t: &str| LineAt {
        tenant: t.into(),
        n: 1,
        label: t.into(),
    };
    let acme = r.make_line(&at("acme"), 1).unwrap();
    let beta = r.make_line(&at("beta"), 1).unwrap();
    // A record naming another tenant.
    let rec = TenantLine {
        tenant: "beta".into(),
        made: 1,
        gen: 1,
        history: 1,
    };
    r.put_record(1, &rec).unwrap();
    m.put_raw(
        &root::record_key("acme", 1),
        &m.bytes(&root::record_key("beta", 1)).unwrap(),
    );
    let e = r.record("acme", 1).unwrap_err();
    assert!(e.to_string().contains(".node/lines/acme.000001"), "{e}");
    // A sealed note of another tenant, copied into acme's line.
    root::put_note(&beta, 1, 1, Note { gone: true, at: 5 }).unwrap();
    m.put_raw(
        "acme/presence-0000000001.g0000000001",
        &m.bytes("beta/presence-0000000001.g0000000001").unwrap(),
    );
    let e = root::read_note(&acme, 1, 1).unwrap_err();
    assert!(e.to_string().contains("sealed as another tenant's"), "{e}");
    // A line of another root under this one's tenant.
    let other = MemObjects::new();
    let r2 = Root::open_or_make(obj(&other.client()), Some(key()), 1).unwrap();
    r2.make_line(&at("gamma"), 1).unwrap();
    m.put_raw(
        "gamma/fennec-line",
        &other.bytes("gamma/fennec-line").unwrap(),
    );
    let e = r.open_line(&at("gamma")).err().unwrap();
    assert!(e.to_string().contains("gamma"), "{e}");
    // A label out of shape, a key of no form.
    m.put_raw(".node/lines/Acme.000001", b"x");
    let e = r.lines().unwrap_err();
    assert!(e.to_string().contains(".node/lines/Acme.000001"), "{e}");
    let _ = m;
    let m = MemObjects::new();
    let o = obj(&m.client());
    let r = Root::open_or_make(Arc::clone(&o), None, 1).unwrap();
    let acme = r.make_line(&at("acme"), 1).unwrap();
    m.put_raw("acme/presence-1.g1", b"gone 1\n");
    assert!(root::notes(&acme)
        .unwrap_err()
        .to_string()
        .contains("presence-1.g1"));
}

/// Guarantee 15: a prune of the root keeps every fence key and record: no
/// line record, `fennec-line`, `.start`, claim or `began` let go. Mutation:
/// a `.start` or a record let go.
#[test]
fn prune_keeps_records_and_starts() {
    let d = scratch("prune");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let mut na = options(&d);
    na.archiving.image_every = Duration::from_millis(200);
    let a = archiver(Arc::clone(&o), None, &n.url, na.clone());
    archived(&o, "acme", None, seq(&acme));
    for i in 0..3 {
        write(&acme, 10 + i);
        let at = seq(&acme);
        archived(&o, "acme", None, at);
        // The image this write earns, at its change at least: a count of
        // images read once the write is archived misses the image put
        // between its segment and that read, and waits for one more that
        // never comes.
        a.until(&format!("no image at change {at} beside"), || {
            images_in(&m, "acme").iter().any(|&s| s >= at)
        });
    }
    a.finish().unwrap();
    let a2 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("2 did not hold", || has(&m, ".node/gen/0000000002.start"));
    write(&acme, 20);
    archived(&o, "acme", None, seq(&acme));
    a2.finish().unwrap();
    let r = root_of(Arc::clone(&o), None);
    let p = root::prune_all(&r, 0, now_ms() + 1).unwrap();
    let deleted = m.deleted();
    assert!(!deleted.is_empty(), "{p:?}");
    for k in &deleted {
        let kept = k.starts_with(root::LINES)
            || k.ends_with("fennec-line")
            || k.ends_with(".start")
            || k.ends_with(".claim")
            || k.ends_with("/began");
        assert!(!kept, "{k} let go");
    }
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// A written tenant is owed its image until one is put: the node refusing
/// the image's own stream, the tenant written before and not after, the
/// image a pass could not take is taken at the next. Mutation: the
/// tenant's mark of a write not imaged let go of with the failed image.
#[test]
fn a_failed_image_is_taken_at_the_next_pass() {
    let d = scratch("image-again");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let p = proxy(&n.url);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let mut na = options(&d);
    na.archiving.image_every = Duration::from_millis(200);
    let a = archiver(Arc::clone(&o), None, &p.url, na);
    archived(&o, "acme", None, seq(&acme));
    // A pass held in its image's put, the tenant's mark of the write it
    // images taken.
    c.hold_puts("acme/image-");
    write(&acme, 10);
    archived(&o, "acme", None, seq(&acme));
    a.until("no image waited for its put", || c.held() >= 1);
    // A write that pass never sees, and the node's door shut to a new
    // stream, the main one kept: the next pass's image fails.
    write(&acme, 11);
    let at = seq(&acme);
    archived(&o, "acme", None, at);
    p.open.store(false, Ordering::SeqCst);
    c.let_puts_go();
    a.wait_said("tenant `acme`: image: ");
    p.open.store(true, Ordering::SeqCst);
    a.until(&format!("no image at change {at}"), || {
        images_in(&m, "acme").iter().any(|&s| s >= at)
    });
    a.finish().unwrap();
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// A pass the root's lease lapses under goes on once reads open: the pass
/// held in `acme`'s image put while `beta` is written, the root's renewal
/// held past the lease, `acme`'s put let go; `beta`, written before and
/// not after, is imaged once the lease holds again. Mutation: the mark
/// taken before reads are asked and let go of while they are closed.
#[test]
fn a_pass_a_lapse_cuts_goes_on_once_reads_open() {
    let d = scratch("image-lapse");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let beta = made(&n, "beta", 3);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let mut na = options(&d);
    na.archiving.image_every = Duration::from_millis(200);
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    archived(&o, "acme", None, seq(&acme));
    archived(&o, "beta", None, seq(&beta));
    // A pass held in `acme`'s image put, `beta` after it in the pass.
    c.hold_puts("acme/image-");
    write(&acme, 10);
    archived(&o, "acme", None, seq(&acme));
    a.until("no image of acme waited for its put", || c.held() >= 1);
    write(&beta, 10);
    let at = seq(&beta);
    archived(&o, "beta", None, at);
    // The settle pass done first: each of its ops asks the gate, which a
    // lapse longer than `wait` shuts for good.
    a.wait_said("settled every line");
    // The root's renewal held: the lease is out a lease after the renewal
    // was sent at the latest, and a sleep never ends early.
    c.hold_puts(".node/lease/");
    a.until("no renewal of the root waited for its put", || {
        c.held() >= 2
    });
    std::thread::sleep(T.valid);
    c.let_go_of("acme/image-");
    a.wait_said("the pass goes on from tenant `beta` once it is");
    c.let_go_of(".node/lease/");
    a.until(&format!("no image of beta at change {at}"), || {
        images_in(&m, "beta").iter().any(|&s| s >= at)
    });
    a.finish().unwrap();
    assert_eq!(
        restored(&o, "beta", None, &d),
        rows(&beta.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// A tenant the stream says is gone from the node is asked no image, its
/// write not imaged or not: the pass held in `acme`'s image put while
/// `gone` is written and deleted on the node, that pass and the next ask
/// the node nothing of it. Mutation: a gone tenant asked at every pass,
/// the node answering 404, its mark put back each time.
#[test]
fn a_tenant_gone_from_the_node_is_asked_no_image() {
    let d = scratch("image-gone");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let gone = made(&n, "gone", 3);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let mut na = options(&d);
    na.archiving.image_every = Duration::from_millis(200);
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    archived(&o, "acme", None, seq(&acme));
    archived(&o, "gone", None, seq(&gone));
    // A pass held in `acme`'s image put, `gone` after it in the pass.
    c.hold_puts("acme/image-");
    write(&acme, 10);
    archived(&o, "acme", None, seq(&acme));
    a.until("no image of acme waited for its put", || c.held() >= 1);
    write(&gone, 10);
    archived(&o, "gone", None, seq(&gone));
    drop(gone);
    n.tenants.delete("gone").unwrap();
    a.wait_said("tenant `gone` is no longer on the node");
    // A write the stream takes after `gone`'s end: the stream is past it.
    write(&acme, 11);
    let at = seq(&acme);
    archived(&o, "acme", None, at);
    c.let_puts_go();
    a.until(&format!("no image of acme at change {at}"), || {
        images_in(&m, "acme").iter().any(|&s| s >= at)
    });
    let asked: Vec<String> = a
        .said
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.starts_with("tenant `gone`: image"))
        .cloned()
        .collect();
    assert!(
        asked.is_empty(),
        "the node was asked for gone's image: {asked:?}"
    );
    a.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 17's twin: an ended generation's `.start` landing late in a
/// line the holder has not begun heads the chain and cuts the range below
/// it, until the settle pass begins the line after the head it read.
/// Mutation: no settle pass.
#[test]
fn a_late_start_in_an_idle_line_is_settled() {
    let d = scratch("late-start");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    for i in 0..3 {
        write(&acme, 10 + i);
        archived(&o, "acme", None, seq(&acme));
    }
    a1.finish().unwrap();
    // An ended generation 2 of the root, which read acme early.
    m.put_raw(".node/gen/0000000002.claim", b"");
    m.put_raw(".node/gen/0000000002.end", b"change 0\ntime 0\n");
    let a3 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("3 did not hold the root", || {
        has(&m, ".node/gen/0000000003.start")
    });
    let late = Start {
        change: 2,
        time: 0,
        history: 0,
        after: 1,
    };
    m.put_raw("acme/gen/0000000002.start", &late.encode());
    let line = line_of(&o, "acme", None).unwrap();
    assert_eq!(
        View::read(&line).unwrap().range(1).unwrap().unwrap().1,
        Some(2)
    );
    a3.wait_said("settled every line");
    let view = View::read(&line).unwrap();
    assert_eq!(view.start(3).unwrap().unwrap().after, 1);
    assert_eq!(view.range(2).unwrap(), None);
    a3.finish().unwrap();
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 18: a late `gone` of an ended generation, landing after the
/// next holder read the line and heard the tenant present, is answered at
/// the settle pass by a `back`. Mutations: no settle pass; one before
/// `SETTLED`; only `gone` answered.
#[test]
fn a_late_gone_is_answered() {
    let d = scratch("late-gone");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    a1.finish().unwrap();
    let a2 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let line = line_of(&o, "acme", None).unwrap();
    root::put_note(
        &line,
        1,
        1,
        Note {
            gone: true,
            at: now_ms(),
        },
    )
    .unwrap();
    assert_eq!(root::last_word(&line).unwrap().0, Word::Gone);
    a2.wait_said("settled every line");
    assert_eq!(root::last_word(&line).unwrap().0, Word::Back);
    a2.finish().unwrap();
    let r = root_of(Arc::clone(&o), None);
    let done = root::restore_all(&r, &d.join("out"), Target::End, &d.join("s")).unwrap();
    assert!(
        matches!(&done[..], [(_, Restoring::Restored(..))]),
        "{done:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 18's mirror: a late `back` of a tenant gone, answered by a
/// `gone`.
#[test]
fn a_late_back_is_answered() {
    let d = scratch("late-back");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    drop(acme);
    n.tenants.delete("acme").unwrap();
    let line = line_of(&o, "acme", None).unwrap();
    until("gone was not noted", || {
        root::last_word(&line).unwrap().0 == Word::Gone
    });
    a1.finish().unwrap();
    let a2 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let (_, highest) = root::last_word(&line).unwrap();
    root::put_note(
        &line,
        highest + 1,
        1,
        Note {
            gone: false,
            at: now_ms(),
        },
    )
    .unwrap();
    assert_eq!(root::last_word(&line).unwrap().0, Word::Back);
    a2.wait_said("settled every line");
    assert_eq!(root::last_word(&line).unwrap().0, Word::Gone);
    a2.finish().unwrap();
    let r = root_of(Arc::clone(&o), None);
    let done = root::restore_all(&r, &d.join("out"), Target::End, &d.join("s")).unwrap();
    assert!(matches!(&done[..], [(_, Restoring::Gone(_))]), "{done:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The bytes of the files under `dir`, a generation's scratch directory
/// among them.
fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_bytes(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Guarantee 19: the images in scratch are held to their budget -- never
/// past it and one image -- one larger than the budget taken alone, and
/// every image lands, no write lost. Mutations: no budget; the budget
/// counted in memory only; an image larger than the budget never taken.
#[test]
fn the_image_scratch_is_held_to_its_budget() {
    const MOST: u64 = 1 << 20;
    let d = scratch("scratch");
    let n = node(&d.join("node"), None);
    let big = "y".repeat(512 << 10);
    let mut ts = Vec::new();
    for i in 0..20 {
        let t = made(&n, &format!("t{i}"), 0);
        exec(&t, &format!("put notes {{title: \"{big}\", n: {i}}}"));
        ts.push(t);
    }
    let huge = made(&n, "huge", 0);
    let text = "z".repeat(1600 << 10);
    exec(&huge, &format!("put notes {{title: \"{text}\", n: 1}}"));
    let m = MemObjects::new();
    let c = m.client();
    for i in 0..20 {
        c.hold_puts(&format!("t{i}/image-"));
    }
    let o = obj(&c);
    let mut na = options(&d);
    na.scratch_most = MOST;
    let dir = na.scratch.clone();
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    let peak = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let watching = Arc::new(AtomicBool::new(true));
    let (p, w, sd) = (Arc::clone(&peak), Arc::clone(&watching), dir.clone());
    let watcher = std::thread::spawn(move || {
        while w.load(Ordering::SeqCst) {
            p.fetch_max(dir_bytes(&sd), Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    until("no image was held", || c.held() >= 1);
    std::thread::sleep(Duration::from_millis(200));
    c.let_puts_go();
    for (i, t) in ts.iter().enumerate() {
        archived(&o, &format!("t{i}"), None, seq(t));
    }
    archived(&o, "huge", None, seq(&huge));
    a.finish().unwrap();
    watching.store(false, Ordering::SeqCst);
    watcher.join().unwrap();
    let peak = peak.load(Ordering::SeqCst);
    assert!(peak > 0, "the scratch was never seen holding an image");
    assert!(peak <= MOST + (1700 << 10), "the scratch held {peak} bytes");
    for (i, t) in ts.iter().enumerate() {
        assert_eq!(
            restored(&o, &format!("t{i}"), None, &d),
            rows(&t.db.read().unwrap())
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The gate: nothing is put in any line but while the root's lease is seen
/// held, asked before every put rather than once an op. Generation 2 begins
/// `acme` lazily -- its `.start`, then its history, then its segment, one
/// op -- its `.start` held as it goes and its renewals held after, so 3
/// claims the root; let go, the `.start` lands late and no later put of 2's
/// follows it. Mutations: the gate asked once an op alone; no gate.
#[test]
fn a_lost_lease_puts_nothing_more() {
    let d = scratch("gate");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    a1.finish().unwrap();
    let c2 = m.client();
    let a2 = archiver(obj(&c2), None, &n.url, options(&d));
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    c2.hold_puts("acme/gen/");
    write(&acme, 20);
    until("2's start of acme was not sent", || c2.held() >= 1);
    c2.hold_puts(".node/lease/");
    let a3 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    until("3 did not hold the root", || {
        has(&m, ".node/gen/0000000003.start")
    });
    let twos = || {
        m.keys()
            .into_iter()
            .filter(|k| k.starts_with("acme/") && k.contains(".g0000000002"))
            .collect::<Vec<_>>()
    };
    c2.let_go_of("acme/gen/");
    until("2's start did not land", || {
        has(&m, "acme/gen/0000000002.start")
    });
    until("2 neither stopped nor put", || {
        a2.said("waiting as a standby") || !twos().is_empty()
    });
    assert_eq!(
        twos(),
        Vec::<String>::new(),
        "2 put into acme past its lease"
    );
    archived(&o, "acme", None, seq(&acme));
    c2.let_puts_go();
    a2.finish().unwrap();
    a3.finish().unwrap();
    assert!(twos().is_empty());
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// A tenant passed over -- here its prefix held a server's line -- is taken
/// again when the stream is made again, as the directory's session reads
/// every archive at each stream, from what its line holds. Mutation: a
/// tenant passed over for the rest of the generation.
#[test]
fn a_tenant_passed_over_is_taken_again_with_the_next_stream() {
    let d = scratch("again");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 2);
    let beta = made(&n, "beta", 2);
    let p = proxy(&n.url);
    let m = MemObjects::new();
    let o = obj(&m.client());
    Line::open_or_make(Under::new(Arc::clone(&o), "acme/"), None, now_ms()).unwrap();
    let a = archiver(Arc::clone(&o), None, &p.url, options(&d));
    archived(&o, "beta", None, seq(&beta));
    a.wait_said("one database's line");
    // The operator takes the server's line away, and the node's stream
    // ends -- the node restarted.
    for k in m.keys().into_iter().filter(|k| k.starts_with("acme/")) {
        o.delete(&k).unwrap();
    }
    p.cut();
    a.wait_said("tenant `acme`: taken again");
    archived(&o, "acme", None, seq(&acme));
    write(&acme, 7);
    archived(&o, "acme", None, seq(&acme));
    a.finish().unwrap();
    assert_eq!(
        restored(&o, "acme", None, &d),
        rows(&acme.db.read().unwrap())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// The image scratch: a generation's start removes the root's scratch an
/// archiver killed with images waiting left -- its lock held by no one --
/// and leaves a live archiver's and another root's. Mutation: the scratch
/// named for the process alone, never looked for again.
#[test]
fn a_killed_archivers_scratch_goes_at_the_next_start() {
    let d = scratch("scratch-left");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 2);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let r = Root::open_or_make(Arc::clone(&o), None, now_ms()).unwrap();
    let na = options(&d);
    let name = bucket::scratch_name(&r);
    let dead = na.scratch.join(format!("{name}dead"));
    std::fs::create_dir_all(&dead).unwrap();
    std::fs::write(dead.join("lock"), b"").unwrap();
    std::fs::write(dead.join("0.image"), vec![7u8; 4096]).unwrap();
    let live = na.scratch.join(format!("{name}live"));
    std::fs::create_dir_all(&live).unwrap();
    let held = std::fs::File::create(live.join("lock")).unwrap();
    held.lock().unwrap();
    let other = na
        .scratch
        .join(format!("{}{}-x", bucket::SCRATCH_NAME, "0".repeat(32)));
    std::fs::create_dir_all(&other).unwrap();
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    archived(&o, "acme", None, seq(&acme));
    assert!(!dead.exists(), "a killed archiver's images were left");
    assert!(live.exists(), "a live archiver's scratch was taken");
    assert!(other.exists(), "another root's scratch was taken");
    a.finish().unwrap();
    drop(held);
    let _ = std::fs::remove_dir_all(&d);
}

/// Guarantee 18 where the stream comes late: at `SETTLED` the holder has
/// not reached the node, so nothing is said of `acme` and its late `gone`
/// stays; once the stream says `acme` is there, the settle pass's notes
/// owed answer it with a `back`. Mutation: the notes judged once, at
/// `SETTLED` alone.
#[test]
fn a_late_gone_is_answered_once_the_stream_comes() {
    let d = scratch("late-gone-late");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 3);
    let p = proxy(&n.url);
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &n.url, options(&d));
    archived(&o, "acme", None, seq(&acme));
    a1.finish().unwrap();
    p.shut(true);
    // The node at the proxy's address: told it moved, or refused.
    let mut moved = options(&d);
    moved.node_moved = true;
    let a2 = archiver(Arc::clone(&o), None, &p.url, moved);
    until("2 did not hold the root", || {
        has(&m, ".node/gen/0000000002.start")
    });
    let line = line_of(&o, "acme", None).unwrap();
    root::put_note(
        &line,
        1,
        1,
        Note {
            gone: true,
            at: now_ms(),
        },
    )
    .unwrap();
    a2.wait_said("settled every line");
    assert_eq!(root::last_word(&line).unwrap().0, Word::Gone);
    p.shut(false);
    until("the late gone was not answered", || {
        root::last_word(&line).unwrap().0 == Word::Back
    });
    a2.finish().unwrap();
    let r = root_of(Arc::clone(&o), None);
    let done = root::restore_all(&r, &d.join("out"), Target::End, &d.join("s")).unwrap();
    assert!(
        matches!(&done[..], [(_, Restoring::Restored(..))]),
        "{done:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// The seconds a report of the lag says the oldest write waiting is old.
fn lag_said(said: &str) -> Option<f64> {
    let rest = said.split("the oldest not yet in the bucket ").nth(1)?;
    rest.split(" s old").next()?.parse().ok()
}

/// The lag: every `say_every` the archiver says how old the oldest write
/// taken and not yet in the bucket is -- the node's writes have no fence,
/// so the log is an operator's measure of the archive's recovery point. A
/// segment held, the age said grows past the hold. Mutations: the writes
/// taken said alone; the age of a put out not counted.
#[test]
fn the_lag_is_said() {
    let d = scratch("lag");
    let n = node(&d.join("node"), None);
    let acme = made(&n, "acme", 2);
    let m = MemObjects::new();
    let c = m.client();
    let o = obj(&c);
    let mut na = options(&d);
    na.say_every = Duration::from_millis(100);
    let a = archiver(Arc::clone(&o), None, &n.url, na);
    archived(&o, "acme", None, seq(&acme));
    c.hold_puts("acme/writes-");
    write(&acme, 30);
    until("the segment was not sent", || c.held() >= 1);
    until("the lag past the hold was not said", || {
        a.said
            .lock()
            .unwrap()
            .iter()
            .filter_map(|s| lag_said(s))
            .any(|age| age >= 0.5)
    });
    c.let_puts_go();
    archived(&o, "acme", None, seq(&acme));
    a.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// The archiver's end, which it reaches by itself: 10 s at most -- one that
/// goes on follows its node until it is stopped.
fn ended(a: Archiver, why: &str) -> std::io::Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    while !a.done.is_finished() {
        if Instant::now() > end {
            a.stop.store(true, Ordering::SeqCst);
            let _ = a.done.join();
            panic!("{why}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    a.done.join().unwrap()
}

/// A root follows one node: each claim's host label names the node's
/// address after the archiver's, and a holder whose predecessor followed
/// another node puts nothing -- no `.start` of the root, no key in any
/// line -- ends its generation and refuses, naming both addresses; so does
/// the next, whose predecessor is still the generation that followed the
/// node. Told the node moved, a holder goes on, and the one after it,
/// whose predecessor then named this node, says nothing. The tenant on
/// the other node is another database, ahead of its line's end: told so of a
/// node that is another, the holder begins it a line of its own, and the
/// first stays the database it was (`Took::judge`), where its image was the
/// line going on, two databases in one line.
/// Mutations: no look at the predecessor's claim (the line goes on with
/// the other node's image); the look at the claim of the generation just
/// before rather than at the chain's head (the third holder goes on); the
/// refusal after the root's `.start` (the third holder goes on).
#[test]
fn a_holder_refuses_another_node_unless_told_it_moved() {
    let d = scratch("other-node");
    let x = node(&d.join("x"), None);
    let y = node(&d.join("y"), None);
    let ax = made(&x, "acme", 3);
    let ay = made(&y, "acme", 6);
    assert!(seq(&ay) > seq(&ax));
    let m = MemObjects::new();
    let o = obj(&m.client());
    let a1 = archiver(Arc::clone(&o), None, &x.url, options(&d));
    archived(&o, "acme", None, seq(&ax));
    a1.finish().unwrap();
    let xs = x.url.trim_start_matches("http://");
    let ys = y.url.trim_start_matches("http://");
    let claim = Claim::parse(&m.bytes(".node/gen/0000000001.claim").unwrap()).unwrap();
    assert_eq!(claim.host, format!("test+{xs}"));
    let acme_before: Vec<String> = m
        .keys()
        .into_iter()
        .filter(|k| k.starts_with("acme"))
        .collect();
    for gen in [2, 3] {
        let a = archiver(Arc::clone(&o), None, &y.url, options(&d));
        let e = ended(a, "the archiver followed another node into the root").unwrap_err();
        assert!(bucket::is_node_moved(&e), "{e}");
        let said = e.to_string();
        assert!(
            said.contains(&format!(
                "generation 1 of the root followed the node at {xs}"
            )) && said.contains(&format!("generation {gen} was given the node at {ys}"))
                && said.contains("--node-moved"),
            "{said}"
        );
        let started = format!(".node/gen/{gen:010}.start");
        assert!(!has(&m, &started), "{started} put by a refusing holder");
        assert!(has(&m, &format!(".node/gen/{gen:010}.end")));
        let acme_now: Vec<String> = m
            .keys()
            .into_iter()
            .filter(|k| k.starts_with("acme"))
            .collect();
        assert_eq!(acme_now, acme_before, "generation {gen} put into a line");
    }
    assert_eq!(end_of(&o, "acme", None), seq(&ax));
    let mut moved = options(&d);
    moved.node_moved = true;
    let a4 = archiver(Arc::clone(&o), None, &y.url, moved);
    a4.wait_said("holding generation 4");
    assert!(
        a4.said(&format!(
            "generation 1 of the root followed the node at {xs}; generation 4 follows the node \
             at {ys}, told it moved"
        )),
        "{:?}",
        a4.said.lock().unwrap()
    );
    archived(&o, "acme.000002", None, seq(&ay));
    assert_eq!(end_of(&o, "acme", None), seq(&ax));
    a4.finish().unwrap();
    let a5 = archiver(Arc::clone(&o), None, &y.url, options(&d));
    a5.wait_said("holding generation 5");
    assert!(!a5.said("followed the node at"));
    a5.finish().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// The uploads in parts earlier generations left, swept at the takeover
/// and again at `SETTLED`: only a tenant line's of an earlier generation
/// is aborted -- never one of the holder's own generation, nor one under
/// `.node/` or a probe's -- and those the takeover's listing missed, its
/// store failing, are aborted at the settle, each sweep said. No test ran
/// the root's sweep before an outside review (20 December 2026), and a
/// begin landing after the takeover's listing stayed until the next
/// takeover. Mutations: the filter aborting every upload, or none; no
/// sweep at the settle; a sweep's result dropped unsaid.
#[test]
fn earlier_generations_uploads_are_swept_at_the_takeover_and_the_settle() {
    let d = scratch("sweep");
    let n = node(&d.join("node"), None);
    let ts = [made(&n, "t1", 1), made(&n, "t2", 1)];
    let m = MemObjects::new();
    let a1 = archiver(obj(&m.client()), None, &n.url, options(&d));
    until("both lines began", || {
        m.keys().iter().filter(|k| k.ends_with("/began")).count() == 2
    });
    a1.finish().unwrap();
    // A crash's uploads: each tenant's at generations 1 and 2, the root's
    // own and a probe's.
    let image = |gen: u64| {
        Name::Image {
            seq: 9,
            time: 9,
            gen,
        }
        .key()
    };
    let root_own = [
        format!(".node/{}", image(1)),
        ".probe-0123456789abcdef".into(),
    ];
    let next = [format!("t1/{}", image(2)), format!("t2/{}", image(2))];
    for k in ["t1", "t2"]
        .map(|t| format!("{t}/{}", image(1)))
        .iter()
        .chain(&next)
        .chain(&root_own)
    {
        m.left_upload(k);
    }
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let a2 = archiver(obj(&m.client()), None, &n.url, options(&d));
    a2.wait_said("holding generation 2 of the root");
    assert_eq!(
        sorted(m.uploads()),
        sorted(next.iter().chain(&root_own).cloned().collect())
    );
    assert!(a2.said("aborted 2 uploads in parts"));
    a2.finish().unwrap();
    // Generation 3's takeover finds its store failing the listing: the
    // settle's sweep aborts generation 2's.
    let c3 = m.client();
    c3.fail_aborts(1);
    let a3 = archiver(obj(&c3), None, &n.url, options(&d));
    a3.wait_said("were not all aborted");
    a3.until("the settle swept generation 2's uploads", || {
        sorted(m.uploads()) == sorted(root_own.to_vec())
    });
    a3.wait_said("aborted 2 uploads in parts");
    a3.finish().unwrap();
    drop(ts);
    let _ = std::fs::remove_dir_all(&d);
}
