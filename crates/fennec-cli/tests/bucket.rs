//! The shell over a bucket, against the stand-in S3 server
//! (`fennec_bucket::stand_in`) and a primary serving in this process:
//! `fennec archive` into a line as a standby generation, `verify`,
//! `restore` and `prune` of it, `backup` into an object and into a line,
//! a store that ignores `If-None-Match` refused, a hostile object refused
//! by name with nothing written, an image beside the stream of another
//! database at the primary's address never put, and every refusal of the
//! line made before a lock is taken
//! (docs/design/replication.md#an-archive-in-a-bucket); and a node of
//! tenants serving in this process archived into a root with `fennec
//! archive --tenants`, every tenant restored, verified and pruned with
//! `--tenants`, one tenant's line alone, a later line of a tenant said,
//! `--archive-every` taken, and a root given another node refused until
//! told it moved (docs/design/replication.md#a-nodes-tenants-in-a-bucket).
//!
//! The tests that need nothing of the stand-in's own take [`store`], which
//! is a real store where `FENNEC_BUCKET_URL` names one, as fennec-bucket's
//! `tests/store.rs` is pointed at one: `tools/s3_compat.py`, the weekly
//! `s3-compat.yml` against SeaweedFS, runs them there by name. The rest --
//! a fault, a listing in R2's order, the stand-in's log of requests -- take
//! [`stand_in`] whatever the environment says.

use fennec_archive::bucket_line::read::{line_end, View};
use fennec_archive::bucket_line::Line;
use fennec_bucket::stand_in::{test_key, StandIn};
use fennec_bucket::{Address, Bucket, Credentials};
use fennec_core::prelude::*;
use fennec_http::crypto::Secret;
use fennec_http::objects::Objects;
use fennec_http::replication::{self, fresh_id, Replication};
use fennec_http::{Config, Server};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const TOKEN: &str = "repl";

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-bucket-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Primary {
    db: Arc<RwLock<Database>>,
    url: String,
}

fn primary(file: &Path) -> Primary {
    primary_keeping(file, 8 << 20)
}

/// [`primary`], keeping `buffer` bytes of writes for an archiver behind.
fn primary_keeping(file: &Path, buffer: usize) -> Primary {
    let (mut db, feed) = replication::open(file.to_str().unwrap(), buffer).unwrap();
    db.fork(fresh_id()).unwrap();
    let db = Arc::new(RwLock::new(db));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        sync_on_write: true,
        ..Config::default()
    };
    let server = Server::new(Arc::clone(&db), cfg).with_replication(Replication::new(
        Some(TOKEN.into()),
        Some(feed),
        None,
    ));
    let listener = server.bind().unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Primary { db, url }
}

impl Primary {
    fn exec(&self, sql: &str) {
        let durable = {
            let mut g = self.db.write().unwrap();
            g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
            g.flush().unwrap()
        };
        if let Some(d) = durable {
            d().unwrap();
        }
    }

    fn seq(&self) -> u64 {
        self.db.read().unwrap().change_seq()
    }
}

fn ns(db: &Database) -> Vec<i64> {
    let r = db
        .query(&fennec_ql::parse_one("get notes").unwrap(), &[])
        .unwrap();
    let mut ns: Vec<i64> = r
        .rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| match &r.values[1] {
            Value::Int(n) => *n,
            v => panic!("{v:?}"),
        })
        .collect();
    ns.sort();
    ns
}

fn restored_ns(file: &Path) -> Vec<i64> {
    let db = fennec_core::fs::open(file).unwrap();
    ns(&db)
}

/// `fennec`, its environment the store's endpoint and key pair and nothing
/// else of AWS's: on Windows in a process group of its own, which
/// Ctrl+Break, its SIGTERM there, goes to.
fn fennec_cmd(s: &dyn Reach) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fennec"));
    for v in [
        "AWS_SESSION_TOKEN",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "AWS_ENDPOINT_URL",
        "AWS_ENDPOINT_URL_S3",
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "AWS_CONTAINER_AUTHORIZATION_TOKEN",
        "FENNEC_KEY_FILE",
        "FENNEC_REPLICATION_TOKEN",
    ] {
        cmd.env_remove(v);
    }
    s.sign(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        console();
        // CREATE_NEW_PROCESS_GROUP: the child heads a group, its id the child's.
        cmd.creation_flags(0x0000_0200);
    }
    cmd
}

/// A console this process shares with the `fennec` it starts, which
/// Ctrl+Break asks (as `tests/node_archive.rs` gives itself one).
#[cfg(windows)]
fn console() {
    use std::ffi::c_void;
    use std::sync::Once;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(pids: *mut u32, len: u32) -> u32;
        fn AllocConsole() -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut pid = [0u32; 1];
        // SAFETY: a buffer of one id; the count answered is all this reads.
        if unsafe { GetConsoleProcessList(pid.as_mut_ptr(), 1) } > 0 {
            return;
        }
        let which = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
        // SAFETY: the process's own standard handles, read and put back.
        unsafe {
            let kept = which.map(|w| GetStdHandle(w));
            assert_ne!(AllocConsole(), 0, "{}", std::io::Error::last_os_error());
            for (w, h) in which.iter().zip(kept) {
                SetStdHandle(*w, h);
            }
        }
    });
}

/// Asks `child` to stop as a supervisor does: SIGTERM, and Ctrl+Break to
/// its group on Windows.
fn ask_to_stop(child: &Child) {
    #[cfg(unix)]
    assert!(Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        }
        // SAFETY: no pointers; CTRL_BREAK_EVENT to the child's own group.
        assert_ne!(unsafe { GenerateConsoleCtrlEvent(1, child.id()) }, 0);
    }
}

/// `fennec <args>` run to its end, two minutes at most: its exit code and
/// what it said. One that does not end -- an archive that should have
/// been refused, following on -- is killed and fails the test.
fn run(s: &dyn Reach, args: &[&str]) -> (i32, String) {
    let mut child = fennec_cmd(s)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let said = |r: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut text);
            }
            text
        })
    };
    let out = said(
        child
            .stdout
            .take()
            .map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
    );
    let err = said(
        child
            .stderr
            .take()
            .map(|e| Box::new(e) as Box<dyn std::io::Read + Send>),
    );
    let end = Instant::now() + Duration::from_secs(120);
    let code = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st.code().unwrap_or(-1);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`fennec {}` did not end within two minutes", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = format!("{}{}", out.join().unwrap(), err.join().unwrap());
    (code, text)
}

/// An archiver running, its lines kept as they come.
struct Archiver {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Archiver {
    fn start(s: &dyn Reach, primary: &str, line: &str, extra: &[&str]) -> Archiver {
        let mut child = fennec_cmd(s)
            .args(["archive", primary, line, "--token", TOKEN])
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = Arc::clone(&lines);
        let err = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for l in BufReader::new(err)
                .lines()
                .map_while(std::result::Result::ok)
            {
                kept.lock().unwrap().push(l);
            }
        });
        Archiver { child, lines }
    }

    /// Waits until it said a line holding `what`, a minute at most.
    fn said(&self, what: &str) {
        let end = Instant::now() + Duration::from_secs(60);
        while !self.lines.lock().unwrap().iter().any(|l| l.contains(what)) {
            assert!(
                Instant::now() < end,
                "the archiver never said `{what}`: {:?}",
                self.lines.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stopped as a supervisor stops it: its exit code.
    fn stop(mut self) -> i32 {
        ask_to_stop(&self.child);
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                return st.code().unwrap_or(-1);
            }
            assert!(Instant::now() < end, "the archiver did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Archiver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How `fennec` reaches a test's store.
trait Reach {
    /// `cmd` given the store's endpoint and the key pair it signs with.
    fn sign(&self, cmd: &mut Command);
}

impl Reach for StandIn {
    fn sign(&self, cmd: &mut Command) {
        let k = test_key(None);
        cmd.env("AWS_ACCESS_KEY_ID", &k.access)
            .env("AWS_SECRET_ACCESS_KEY", k.secret.as_str())
            .env("AWS_ENDPOINT_URL_S3", self.url());
    }
}

/// The store of a test that needs nothing of the stand-in's own: the one
/// `FENNEC_BUCKET_URL` names (`s3://bucket/prefix`), at
/// `FENNEC_BUCKET_ENDPOINT` where it is not AWS, signed with the `AWS_*`
/// variables as `tests/store.rs` is -- each test under a prefix of its own
/// below the named one, deleting nothing: the weekly job's store goes with
/// its runner, and a run by hand names a bucket of its own -- or the
/// stand-in. Its paths and keys are the test's, the prefix left off.
enum Store {
    StandIn(StandIn),
    Named {
        bucket: String,
        base: String,
        endpoint: Option<String>,
    },
}

fn store() -> Store {
    let set = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let Some(url) = set("FENNEC_BUCKET_URL") else {
        return Store::StandIn(stand_in());
    };
    let named = url
        .strip_prefix("s3://")
        .expect("FENNEC_BUCKET_URL is s3://bucket/prefix");
    let (bucket, prefix) = named.split_once('/').unwrap_or((named, ""));
    static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let own = format!("shell-{at}-{}-{n}", std::process::id());
    let prefix = prefix.trim_matches('/');
    Store::Named {
        bucket: bucket.to_string(),
        base: if prefix.is_empty() {
            own
        } else {
            format!("{prefix}/{own}")
        },
        endpoint: set("FENNEC_BUCKET_ENDPOINT"),
    }
}

impl Reach for Store {
    fn sign(&self, cmd: &mut Command) {
        match self {
            Store::StandIn(s) => s.sign(cmd),
            Store::Named { endpoint, .. } => {
                for v in [
                    "AWS_ACCESS_KEY_ID",
                    "AWS_SECRET_ACCESS_KEY",
                    "AWS_SESSION_TOKEN",
                    "AWS_REGION",
                    "AWS_DEFAULT_REGION",
                ] {
                    if let Ok(value) = std::env::var(v) {
                        cmd.env(v, value);
                    }
                }
                if let Some(e) = endpoint {
                    cmd.env("AWS_ENDPOINT_URL_S3", e);
                }
            }
        }
    }
}

impl Store {
    /// The `s3://` address of `path` in the test's bucket.
    fn url(&self, path: &str) -> String {
        match self {
            Store::StandIn(_) => format!("s3://bucket/{path}"),
            Store::Named { bucket, base, .. } => format!("s3://{bucket}/{base}/{path}"),
        }
    }

    /// The bucket under `prefix` as the test reads it.
    fn objects(&self, prefix: &str) -> Arc<dyn Objects> {
        let url = self.url(prefix);
        match self {
            Store::StandIn(s) => {
                let k = test_key(None);
                let creds =
                    Credentials::new(&k.access, Secret::from(k.secret.as_str()), None).unwrap();
                Arc::new(
                    Bucket::with(&Address::parse(&url).unwrap(), Some(&s.url()), None, creds)
                        .unwrap(),
                )
            }
            Store::Named { endpoint, .. } => Arc::new(
                Bucket::open(&url, endpoint.as_deref(), &|n| std::env::var(n).ok()).unwrap(),
            ),
        }
    }

    /// Every key the test made, in order.
    fn keys(&self) -> Vec<String> {
        match self {
            Store::StandIn(s) => s.keys("bucket"),
            Store::Named { .. } => {
                let mut keys = Vec::new();
                self.objects("")
                    .list("", "", &mut |k, _| {
                        keys.push(k.to_string());
                        true
                    })
                    .unwrap();
                keys
            }
        }
    }

    /// `key`'s bytes.
    fn object(&self, key: &str) -> Option<Vec<u8>> {
        match self {
            Store::StandIn(s) => s.object("bucket", key),
            Store::Named { .. } => {
                let mut out = Vec::new();
                self.objects("").get(key, u64::MAX, &mut out).ok()?;
                Some(out)
            }
        }
    }

    /// `key` holding `body`, whatever it held: a real store's by a delete
    /// and a create, as a hostile bucket's owner would.
    fn put(&self, key: &str, body: &[u8]) {
        match self {
            Store::StandIn(s) => s.put("bucket", key, body),
            Store::Named { .. } => {
                let o = self.objects("");
                o.delete(key).unwrap();
                o.create(key, body).unwrap();
            }
        }
    }
}

/// Waits until the line under `prefix` holds every change through `seq`.
fn line_reaches(s: &Store, prefix: &str, seq: u64) {
    let o = s.objects(prefix);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let at = Line::open(Arc::clone(&o), None)
            .ok()
            .flatten()
            .and_then(|l| View::read(&l).ok().and_then(|v| line_end(&l, &v).ok()))
            .map_or(0, |e| e.0);
        if at >= seq {
            return;
        }
        assert!(Instant::now() < end, "the line reached {at}, not {seq}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn stand_in() -> StandIn {
    StandIn::start(&["bucket"], vec![test_key(None)]).unwrap()
}

/// A proxy on port 0 that sends each connection made to it to the address
/// `to` holds as it is made: one made before stays where it went, as a
/// load balancer's does when the name behind it moves.
struct Proxy {
    url: String,
    to: Arc<Mutex<String>>,
}

fn proxy(to: &str) -> Proxy {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let to = Arc::new(Mutex::new(to.trim_start_matches("http://").to_string()));
    let target = Arc::clone(&to);
    std::thread::spawn(move || {
        for c in listener.incoming().map_while(std::result::Result::ok) {
            let addr = target.lock().unwrap().clone();
            let Ok(s) = std::net::TcpStream::connect(&addr) else {
                continue;
            };
            let (Ok(c2), Ok(s2)) = (c.try_clone(), s.try_clone()) else {
                continue;
            };
            for (mut from, mut into) in [(c, s2), (s, c2)] {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut into);
                    let _ = into.shutdown(std::net::Shutdown::Write);
                });
            }
        }
    });
    Proxy { url, to }
}

#[test]
fn archive_verify_restore_prune_over_a_bucket() {
    let d = scratch("round");
    let s = store();
    let p = primary(&d.join("primary.fennec"));
    p.exec("create collection notes (n int)");
    for n in 1..=5 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    let a = Archiver::start(&s, &p.url, &s.url("app"), &[]);
    a.said("holding generation 1");
    line_reaches(&s, "app", p.seq());
    for n in 6..=10 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    let at_ten = p.seq();
    line_reaches(&s, "app", at_ten);
    // A second archiver waits as a standby, asking nothing.
    let b = Archiver::start(&s, &p.url, &s.url("app"), &[]);
    b.said("waiting as a standby, asking nothing");
    assert!(
        !s.keys().iter().any(|k| k.ends_with(".want")),
        "a standby asked"
    );
    // The first stopped ends its generation: the standby holds the line at
    // once, from its end.
    assert_eq!(a.stop(), 0);
    assert!(s.keys().contains(&"app/gen/0000000001.end".to_string()));
    b.said(&format!(
        "holding generation 2 of the line from change {at_ten}"
    ));
    for n in 11..=12 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    line_reaches(&s, "app", p.seq());
    assert_eq!(b.stop(), 0);

    let (code, text) = run(&s, &["verify", &s.url("app")]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains(&format!(" to {}, from ", p.seq())), "{text}");
    let out = d.join("restored.fennec");
    let (code, text) = run(&s, &["restore", &s.url("app"), out.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&out), (1..=12).collect::<Vec<_>>());
    // To a moment between: the tenth write's change.
    let mid = d.join("mid.fennec");
    let to = at_ten.to_string();
    let (code, text) = run(
        &s,
        &[
            "restore",
            &s.url("app"),
            mid.to_str().unwrap(),
            "--to-change",
            &to,
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&mid), (1..=10).collect::<Vec<_>>());
    // Never over a file unasked.
    let (code, _) = run(&s, &["restore", &s.url("app"), out.to_str().unwrap()]);
    assert_eq!(code, 2);
    // Prune: the slots of the generation that is over let go of, and what
    // a restore to the end needs kept.
    let slots = |s: &Store| {
        s.keys()
            .iter()
            .filter(|k| k.contains("/lease/0000000001/"))
            .count()
    };
    let (code, text) = run(&s, &["prune", &s.url("app"), "--keep", "7d"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("let go of"), "{text}");
    assert_eq!(slots(&s), 0, "{text}");
    let again = d.join("again.fennec");
    let (code, text) = run(&s, &["restore", &s.url("app"), again.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&again), (1..=12).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&d);
}

/// An archiver stopped, its primary's writes past what it keeps for one, and
/// the archiver started again: it goes on from an image, and the line it
/// leaves verifies, naming the changes it lacks as a directory's does, and
/// restores to the last change before them. The segment before the gap was
/// refused from then on -- "its writes end at change 3, where the line says
/// 41" -- by every verify, and by every restore to a change it held.
#[test]
fn a_line_whose_archiver_was_away_verifies_and_restores_before_the_gap() {
    let d = scratch("away");
    let s = store();
    let p = primary_keeping(&d.join("p.fennec"), 512);
    let line = s.url("away");
    p.exec("create collection notes (n int)");
    let a = Archiver::start(&s, &p.url, &line, &[]);
    a.said("holding generation 1");
    line_reaches(&s, "away", p.seq());
    for n in 1..=2 {
        p.exec(&format!("put notes {{n: {n}}}"));
        line_reaches(&s, "away", p.seq());
    }
    assert_eq!(a.stop(), 0);
    let before = p.seq();
    for n in 3..=40 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    let image = p.seq();
    let a = Archiver::start(&s, &p.url, &line, &[]);
    line_reaches(&s, "away", image);
    p.exec("put notes {n: 41}");
    line_reaches(&s, "away", p.seq());
    assert_eq!(a.stop(), 0);
    let images = s.keys().iter().filter(|k| k.contains("/image-")).count();
    assert_eq!(images, 2, "{:?}", s.keys());

    let (code, text) = run(&s, &["verify", &line]);
    assert_eq!(code, 0, "{text}");
    let gap = format!(
        "changes {} to {image} are in no segment: no restore to a moment among them",
        before + 1
    );
    assert!(text.contains(&gap), "{text}");
    let restore = |to: u64| {
        let out = d.join(format!("to-{to}.fennec"));
        let to = to.to_string();
        let (code, text) = run(
            &s,
            &["restore", &line, out.to_str().unwrap(), "--to-change", &to],
        );
        (code, text, out)
    };
    for (to, notes) in [(before, 2), (image, 40), (p.seq(), 41)] {
        let (code, text, out) = restore(to);
        assert_eq!(code, 0, "{text}");
        assert_eq!(restored_ns(&out), (1..=notes).collect::<Vec<_>>());
    }
    let (code, text, out) = restore(before + 2);
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains(&format!("the line lacks change {}:", before + 1))
            && text.contains(&format!("with --to-change {before})")),
        "{text}"
    );
    let named = out.file_name().unwrap().to_string_lossy().into_owned();
    let left: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(&named))
        .collect();
    assert!(left.is_empty(), "a refused restore left {left:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The archiver's image beside its stream comes on a connection of its
/// own: where another database answers at the primary's address while the
/// stream stays on the one the line holds, that image is not put, and the
/// line restores the database it followed -- put, it was the newest image,
/// which a restore to the end starts from.
#[test]
fn an_image_beside_the_stream_of_another_database_is_not_put() {
    let d = scratch("beside");
    let s = store();
    let p1 = primary(&d.join("p1.fennec"));
    let p2 = primary(&d.join("p2.fennec"));
    p1.exec("create collection notes (n int)");
    p2.exec("create collection notes (n int)");
    for n in 1..=5 {
        p1.exec(&format!("put notes {{n: {n}}}"));
    }
    for n in 101..=120 {
        p2.exec(&format!("put notes {{n: {n}}}"));
    }
    let px = proxy(&p1.url);
    let a = Archiver::start(&s, &px.url, &s.url("div"), &["--image-every", "1s"]);
    a.said("holding generation 1");
    line_reaches(&s, "div", p1.seq());
    a.said("image at change");
    // Connections made from here on reach the other database.
    *px.to.lock().unwrap() = p2.url.trim_start_matches("http://").to_string();
    a.said("does not lead from the line's change");
    p1.exec("put notes {n: 6}");
    line_reaches(&s, "div", p1.seq());
    assert_eq!(a.stop(), 0);
    let theirs = format!("div/image-{:020}-", p2.seq());
    assert!(
        !s.keys().iter().any(|k| k.starts_with(&theirs)),
        "{:?}",
        s.keys()
    );
    let out = d.join("restored.fennec");
    let (code, text) = run(&s, &["restore", &s.url("div"), out.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&out), (1..=6).collect::<Vec<_>>(), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_backup_goes_into_an_object_or_a_line_and_is_restored_from_either() {
    let d = scratch("backup");
    let s = store();
    let p = primary(&d.join("primary.fennec"));
    p.exec("create collection notes (n int)");
    for n in 1..=3 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    let key = d.join("key");
    let (code, text) = run(&s, &["key", key.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    let k = key.to_str().unwrap();
    // What a restore fetched to disk beside its file: let go of once done
    // or refused.
    let fetched = |d: &Path| {
        std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".fetch-"))
            .collect::<Vec<_>>()
    };
    for (url, sealed) in [
        (&s.url("b/plain.fennec"), false),
        (&s.url("b/sealed.fennec"), true),
    ] {
        let mut args = vec!["backup", &p.url, url, "--token", TOKEN];
        if sealed {
            args.extend(["--key-file", k]);
        }
        let (code, text) = run(&s, &args);
        assert_eq!(code, 0, "{text}");
        // Created once: never written over.
        let (code, text) = run(&s, &args);
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("there already"), "{text}");
        let out = d.join(format!("from-{sealed}.fennec"));
        let mut args = vec!["restore", url, out.to_str().unwrap()];
        if sealed {
            // Without its key: refused, nothing written.
            let (code, text) = run(&s, &args);
            assert_ne!(code, 0, "{text}");
            assert!(!out.exists());
            assert_eq!(fetched(&d), Vec::<String>::new());
            args.extend(["--key-file", k]);
        }
        let (code, text) = run(&s, &args);
        assert_eq!(code, 0, "{text}");
        assert_eq!(restored_ns(&out), vec![1, 2, 3]);
        assert_eq!(fetched(&d), Vec::<String>::new());
        if sealed {
            continue;
        }
        // In the clear, and `--key-file` says it is sealed: refused, where
        // the key was passed over. The variable, a machine's for its
        // archives, says nothing of this object.
        let again = d.join("again.fennec");
        let args = ["restore", url, again.to_str().unwrap()];
        let (code, text) = run(&s, &[&args[..], &["--key-file", k]].concat());
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains(&format!(
                "--key-file opens a sealed file, and {url} is not one"
            )),
            "{text}"
        );
        assert!(!again.exists());
        assert_eq!(fetched(&d), Vec::<String>::new());
        let done = fennec_cmd(&s)
            .env("FENNEC_KEY_FILE", k)
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
        assert_eq!(restored_ns(&again), vec![1, 2, 3]);
    }
    // Into a line that holds nothing: a generation of its own, ended at
    // the image, which a restore starts from and an archiver goes on from.
    let (code, text) = run(&s, &["backup", &p.url, &s.url("line"), "--token", TOKEN]);
    assert_eq!(code, 0, "{text}");
    assert!(s.keys().contains(&"line/gen/0000000001.end".to_string()));
    p.exec("put notes {n: 4}");
    let a = Archiver::start(&s, &p.url, &s.url("line"), &[]);
    a.said("holding generation 2");
    line_reaches(&s, "line", p.seq());
    // A second backup into the line: under the generation that holds it.
    let (code, text) = run(&s, &["backup", &p.url, &s.url("line"), "--token", TOKEN]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("generation 2"), "{text}");
    assert_eq!(a.stop(), 0);
    let out = d.join("line.fennec");
    let (code, text) = run(&s, &["restore", &s.url("line"), out.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&out), vec![1, 2, 3, 4]);
    let _ = std::fs::remove_dir_all(&d);
}

/// An archiver that cannot read the line's generations says why, at once
/// and every 10 s after: a line of the first layout -- its claim
/// `gen/<g>`, a key its records begin with -- which the stand-in lists as
/// R2 listed it on 14 December 2026, out of byte order, and the client
/// refuses. Asked to stop, it stops. Mutation: the fence's error not kept.
#[test]
fn an_archiver_says_why_it_waits() {
    let d = scratch("why");
    let s = stand_in();
    let p = primary(&d.join("primary.fennec"));
    s.put("bucket", "why/gen/0000000001", b"");
    s.put("bucket", "why/gen/0000000001.want", b"");
    let a = Archiver::start(&s, &p.url, "s3://bucket/why", &[]);
    a.said("reading the line's generations; the last try failed: ");
    a.said("the store's listing is out of order");
    assert_eq!(a.stop(), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn store_ignoring_if_none_match_is_refused() {
    let d = scratch("ignoring");
    let s = stand_in();
    s.ignore_if_none_match(true);
    let p = primary(&d.join("primary.fennec"));
    p.exec("create collection notes (n int)");
    for args in [
        vec!["archive", &p.url, "s3://bucket/app", "--token", TOKEN],
        vec!["backup", &p.url, "s3://bucket/app", "--token", TOKEN],
        vec!["backup", &p.url, "s3://bucket/b/x.fennec", "--token", TOKEN],
    ] {
        let (code, text) = run(&s, &args);
        assert_eq!(code, 1, "{args:?}: {text}");
        assert!(text.contains("If-None-Match"), "{text}");
    }
    assert!(
        s.keys("bucket").is_empty(),
        "written to a store that keeps no writers apart: {:?}",
        s.keys("bucket")
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_hostile_object_is_refused_by_name_with_nothing_written() {
    let d = scratch("hostile");
    let s = store();
    let p = primary(&d.join("primary.fennec"));
    p.exec("create collection notes (n int)");
    let a = Archiver::start(&s, &p.url, &s.url("app"), &[]);
    a.said("holding generation 1");
    for n in 1..=4 {
        p.exec(&format!("put notes {{n: {n}}}"));
    }
    line_reaches(&s, "app", p.seq());
    assert_eq!(a.stop(), 0);
    // The newest segment's bytes changed, its size kept: a bucket that
    // lies.
    let seg = s
        .keys()
        .into_iter()
        .filter(|k| k.starts_with("app/writes-"))
        .max()
        .expect("a segment");
    let mut bytes = s.object(&seg).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x5a;
    s.put(&seg, &bytes);
    let name = seg.strip_prefix("app/").unwrap();
    let out = d.join("restored.fennec");
    let (code, text) = run(&s, &["restore", &s.url("app"), out.to_str().unwrap()]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains(name), "refused by its key: {text}");
    assert!(!out.exists(), "a refused restore wrote its file");
    let left: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("restored") && !n.ends_with(".lock"))
        .collect();
    assert!(left.is_empty(), "left beside it: {left:?}");
    let (code, text) = run(&s, &["verify", &s.url("app")]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains(name), "{text}");
    // A key that names nothing of a line.
    s.put("app/image-x.fennec", b"x");
    let (code, text) = run(&s, &["verify", &s.url("app")]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("image-x.fennec"), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_refusal_of_the_line_comes_before_a_lock_or_a_request() {
    let d = scratch("refusals");
    let s = stand_in();
    let out = d.join("out.fennec");
    let o = out.to_str().unwrap();
    for (args, says) in [
        (vec!["restore", "s3://Bad_Bucket", o], "a bucket is named"),
        (vec!["restore", "s3://bucket/a//b", o], "no empty part"),
        (vec!["verify", "s3://bucket/b/x.fennec"], "not one object"),
        (
            vec![
                "archive",
                "http://127.0.0.1:1",
                "s3://bucket/x.fennec",
                "--token",
                "t",
            ],
            "not one object",
        ),
        (
            vec!["verify", "dir", "--s3-endpoint", "http://127.0.0.1:1"],
            "--s3-endpoint",
        ),
        (vec!["restore", "dir", "s3://bucket/out"], "on this machine"),
        // One backup holds one moment, and gave the whole of it for any.
        (
            vec![
                "restore",
                "s3://bucket/b/x.fennec",
                o,
                "--to",
                "2026-01-01T00:00:00Z",
            ],
            "s3://bucket/b/x.fennec is one backup, restored whole",
        ),
        (
            vec!["restore", "s3://bucket/b/x.fennec", o, "--to-change", "2"],
            "s3://bucket/b/x.fennec is one backup, restored whole",
        ),
        (
            vec!["restore", "s3://bucket/x", o, "--s3-endpoint", "ftp://h"],
            "no http:// or https://",
        ),
        (
            vec![
                "backup",
                "http://127.0.0.1:1",
                "s3://bucket/b/x.fennec",
                "--token",
                "t",
                "--force",
            ],
            "never written over",
        ),
        (
            vec![
                "archive",
                "--tenants",
                "http://127.0.0.1:1",
                "s3://bucket/t/x.fennec",
                "--token",
                "t",
            ],
            "not one object",
        ),
        // `--archive-every` is a bucket's: refused with a directory, by name.
        (
            vec![
                "archive",
                "http://127.0.0.1:1",
                "dir",
                "--token",
                "t",
                "--archive-every",
                "5s",
            ],
            "--archive-every is a bucket's",
        ),
        (
            vec![
                "archive",
                "--tenants",
                "http://127.0.0.1:1",
                "dir",
                "--token",
                "t",
                "--archive-every",
                "5s",
            ],
            "--archive-every is a bucket's",
        ),
        (
            vec![
                "archive",
                "http://127.0.0.1:1",
                "s3://bucket/a",
                "--token",
                "t",
                "--archive-every",
                "0s",
            ],
            "--archive-every expects a duration",
        ),
        // Past 36 500 days: refused, not a panic at the first write.
        (
            vec![
                "archive",
                "http://127.0.0.1:1",
                "s3://bucket/a",
                "--token",
                "t",
                "--archive-every",
                "213503982334600d",
            ],
            "--archive-every expects a duration",
        ),
        (
            vec!["verify", "s3://bucket/a", "--archive-every", "1s"],
            "unknown option: --archive-every",
        ),
        // `--node-moved` is a node archive's.
        (
            vec![
                "archive",
                "http://127.0.0.1:1",
                "s3://bucket/a",
                "--token",
                "t",
                "--node-moved",
            ],
            "--node-moved is a node's archive's",
        ),
        (
            vec!["restore", "--tenants", "s3://bucket/r", "--node-moved", o],
            "unknown option: --node-moved",
        ),
    ] {
        let (code, text) = run(&s, &args);
        assert_eq!(code, 2, "{args:?}: {text}");
        assert!(text.contains(says), "{args:?}: {text}");
    }
    // No credentials: refused by the variables' names.
    let out2 = fennec_cmd(&s)
        .env_remove("AWS_ACCESS_KEY_ID")
        .env_remove("AWS_SECRET_ACCESS_KEY")
        .args(["restore", "s3://bucket/x", o])
        .output()
        .unwrap();
    assert_eq!(out2.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out2.stderr).contains("AWS_ACCESS_KEY_ID"));
    assert!(
        s.seen().is_empty(),
        "a refusal asked the store: {:?}",
        s.seen()
    );
    let made: Vec<_> = std::fs::read_dir(&d).unwrap().collect();
    assert!(made.is_empty(), "a refusal made a file: {made:?}");
    // A secret of marker bytes the store does not take: never said.
    let out3 = fennec_cmd(&s)
        .env("AWS_SECRET_ACCESS_KEY", "SECRETMARKER-not-the-stand-ins")
        .args(["restore", "s3://bucket/x", o])
        .output()
        .unwrap();
    assert_eq!(out3.status.code(), Some(1));
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr)
    );
    assert!(said.contains("SignatureDoesNotMatch"), "{said}");
    assert!(!said.contains("SECRETMARKER"), "{said}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A node of tenants serving in this process, as `fennec-server --dir
/// <dir> --replication-token` does, on port 0: its tenants and its address.
fn tenant_node(dir: &Path) -> (Arc<fennec_http::tenants::Tenants>, String) {
    use fennec_http::tenants::{Replicated, Tenants};
    fennec_http::audit::set_delay(0);
    let tenants = Arc::new(Tenants::new(dir).unwrap().with_replication(Replicated {
        token: TOKEN.into(),
        buffer: 8 << 20,
        upstream: None,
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
    (tenants, url)
}

/// Tenant `name` made on the node, its notes `ns`.
fn tenant_with(
    tenants: &fennec_http::tenants::Tenants,
    name: &str,
    ns: impl IntoIterator<Item = i64>,
) -> Arc<fennec_http::tenants::Tenant> {
    let t = tenants.create(name).unwrap();
    tenant_exec(&t, "create collection notes (n int)");
    for n in ns {
        tenant_exec(&t, &format!("put notes {{n: {n}}}"));
    }
    t
}

fn tenant_seq(t: &fennec_http::tenants::Tenant) -> u64 {
    t.db.read().unwrap().change_seq()
}

/// A tenant of a node, written as a client writes: executed, then synced,
/// which sends it on.
fn tenant_exec(t: &fennec_http::tenants::Tenant, sql: &str) {
    let durable = {
        let mut g = t.db.write().unwrap();
        g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        g.flush().unwrap()
    };
    if let Some(d) = durable {
        d().unwrap();
    }
}

/// A node's tenants archived into one root under one fence
/// (`fennec_archive::node_archive::bucket`, through the S3 client), and
/// each tenant's line then verified, restored and pruned by the shell as
/// any line is, with no read of its root: a tenant's line is a line alone.
/// It takes [`store`], so `tools/s3_compat.py` runs it on a real store.
#[test]
fn a_nodes_tenants_lines_read_alone_with_the_shell() {
    use fennec_archive::bucket_line::follow::Archiving;
    use fennec_archive::bucket_line::Timings;
    use fennec_archive::node_archive::bucket::{self, NodeArchiving};
    let d = scratch("node-root");
    let s = store();
    let (tenants, url) = tenant_node(&d.join("node"));
    let made: Vec<_> = ["acme", "beta"]
        .into_iter()
        .map(|name| tenant_with(&tenants, name, 1..=5))
        .collect();
    let mut na = NodeArchiving::new(Archiving {
        timings: Timings {
            renew: Duration::from_secs(1),
            valid: Duration::from_secs(3),
            lag: Duration::from_secs(3),
        },
        put_every: Duration::from_millis(100),
        image_every: Duration::from_secs(3600),
        keep: None,
        settle: fennec_archive::bucket_line::root::SETTLED,
        host: "test".into(),
        version: "0.0.0".into(),
    });
    na.scratch = d.join("scratch");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let objects = s.objects("root");
    let (flag, node_url) = (Arc::clone(&stop), url.clone());
    let archiver = std::thread::spawn(move || {
        let upstream =
            fennec_archive::node_archive::node_upstream(&node_url, TOKEN.into()).unwrap();
        bucket::follow(objects, None, &upstream, &na, &flag, &|_| {})
    });
    for (t, name) in made.iter().zip(["acme", "beta"]) {
        line_reaches(
            &s,
            &format!("root/{name}"),
            t.db.read().unwrap().change_seq(),
        );
    }
    for n in 6..=8 {
        tenant_exec(&made[0], &format!("put notes {{n: {n}}}"));
    }
    let seq = made[0].db.read().unwrap().change_seq();
    line_reaches(&s, "root/acme", seq);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    archiver.join().unwrap().unwrap();

    let line = s.url("root/acme");
    let (code, text) = run(&s, &["verify", &line]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains(&format!(" to {seq}, from ")), "{text}");
    let out = d.join("acme.fennec");
    let (code, text) = run(&s, &["restore", &line, out.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&out), (1..=8).collect::<Vec<_>>());
    let (code, text) = run(&s, &["prune", &line, "--keep", "7d"]);
    assert_eq!(code, 0, "{text}");
    let again = d.join("again.fennec");
    let (code, text) = run(&s, &["restore", &line, again.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&again), (1..=8).collect::<Vec<_>>());
    let beta = d.join("beta.fennec");
    let (code, text) = run(
        &s,
        &["restore", &s.url("root/beta"), beta.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&beta), (1..=5).collect::<Vec<_>>());
    drop(made);
    let _ = std::fs::remove_dir_all(&d);
}

/// The shell's node archive into a bucket, as the docs give it: `fennec
/// archive --tenants <node> s3://…` follows every tenant into the root,
/// a tenant made again under its name beginning its line 2; `verify
/// --tenants` reads every line, `restore --tenants` restores each tenant
/// from its newest line at the end and from the line that began last by
/// a moment before, `restore` of one tenant's line restores it alone and
/// says where a later line of the tenant began, and `prune --tenants`
/// keeps what a restore needs. It takes [`store`], so
/// `tools/s3_compat.py` runs it on a real store. Mutations: the note of a
/// later line never said; `--to` not handed to the root's restore.
#[test]
fn the_shell_archives_a_nodes_tenants_into_a_bucket() {
    let d = scratch("shell-tenants");
    let s = store();
    let (tenants, url) = tenant_node(&d.join("node"));
    let acme = tenant_with(&tenants, "acme", 1..=5);
    let beta = tenant_with(&tenants, "beta", 1..=3);
    let root = s.url("root");
    let a = Archiver::start(&s, &url, &root, &["--tenants", "--archive-every", "1s"]);
    a.said("holding generation 1 of the root");
    line_reaches(&s, "root/acme", tenant_seq(&acme));
    line_reaches(&s, "root/beta", tenant_seq(&beta));
    let before = fennec_core::time::format_iso(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    );
    std::thread::sleep(Duration::from_millis(5));
    for n in 6..=8 {
        tenant_exec(&acme, &format!("put notes {{n: {n}}}"));
    }
    line_reaches(&s, "root/acme", tenant_seq(&acme));
    // Made again under its name: another database, a line of its own.
    drop(acme);
    tenants.delete("acme").unwrap();
    let again = tenant_with(&tenants, "acme", 100..=101);
    line_reaches(&s, "root/acme.000002", tenant_seq(&again));
    assert_eq!(a.stop(), 0);

    let (code, text) = run(&s, &["verify", "--tenants", &root]);
    assert_eq!(code, 0, "{text}");
    for label in ["acme:", "acme.000002:", "beta:"] {
        assert!(text.contains(label), "{text}");
    }
    assert!(text.contains("2 tenants in 3 lines, 0 failed"), "{text}");

    let end = d.join("end");
    let (code, text) = run(&s, &["restore", "--tenants", &root, end.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("from acme.000002"), "{text}");
    assert_eq!(restored_ns(&end.join("acme.fennec")), vec![100, 101]);
    assert_eq!(restored_ns(&end.join("beta.fennec")), vec![1, 2, 3]);
    let then = d.join("then");
    let (code, text) = run(
        &s,
        &[
            "restore",
            "--tenants",
            &root,
            then.to_str().unwrap(),
            "--to",
            &before,
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert_eq!(
        restored_ns(&then.join("acme.fennec")),
        (1..=5).collect::<Vec<_>>()
    );
    // Before the first of them, none is restored: a failure.
    let none = d.join("none");
    let to = ["--to", "2001-01-01T00:00:00Z"];
    let args = ["restore", "--tenants", &root, none.to_str().unwrap()];
    let (code, text) = run(&s, &[&args[..], &to].concat());
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("every tenant was passed over, none restored"),
        "{text}"
    );

    // One tenant's line alone: the first, said not to be its newest.
    let first = d.join("first.fennec");
    let (code, text) = run(
        &s,
        &["restore", &s.url("root/acme"), first.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("tenant `acme`'s line 1; its line 2 (acme.000002) began at"),
        "{text}"
    );
    assert_eq!(restored_ns(&first), (1..=8).collect::<Vec<_>>());
    let newest = d.join("newest.fennec");
    let (code, text) = run(
        &s,
        &[
            "restore",
            &s.url("root/acme.000002"),
            newest.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("began at"), "{text}");
    assert_eq!(restored_ns(&newest), vec![100, 101]);

    let (code, text) = run(&s, &["prune", "--tenants", &root, "--keep", "7d"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("the root's"), "{text}");
    assert!(text.contains("3 lines, 0 failed"), "{text}");
    let kept = d.join("kept");
    let (code, text) = run(&s, &["restore", "--tenants", &root, kept.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(restored_ns(&kept.join("acme.fennec")), vec![100, 101]);
    drop((again, beta));
    let _ = std::fs::remove_dir_all(&d);
}

/// `--archive-every` is taken for a bucket: a write waits that long before
/// its segment is put, read from below -- with the flag ignored, the
/// default second put it sooner. It takes [`store`].
#[test]
fn archive_every_is_taken_for_a_bucket() {
    let d = scratch("archive-every");
    let s = store();
    let p = primary(&d.join("primary.fennec"));
    p.exec("create collection notes (n int)");
    p.exec("put notes {n: 1}");
    let a = Archiver::start(&s, &p.url, &s.url("every"), &["--archive-every", "4s"]);
    a.said("holding generation 1");
    line_reaches(&s, "every", p.seq());
    let wrote = Instant::now();
    p.exec("put notes {n: 2}");
    line_reaches(&s, "every", p.seq());
    assert!(
        wrote.elapsed() >= Duration::from_secs(4),
        "put after {:?}",
        wrote.elapsed()
    );
    assert_eq!(a.stop(), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// A root follows one node. Given another node's address than the one
/// its last archiver followed, `fennec archive --tenants` archives
/// nothing and exits 2 naming both, into a bucket and into a directory;
/// with `--node-moved` it goes on. The tenant on the other node is ahead
/// of its line's end, which it would have gone on as. It takes [`store`].
/// Mutation: the refusal's exit made 1 (a unit's supervisor would start it
/// again and again).
#[test]
fn a_root_given_another_node_is_refused_until_told_it_moved() {
    let d = scratch("moved");
    let s = store();
    let (xt, x) = tenant_node(&d.join("x"));
    let (yt, y) = tenant_node(&d.join("y"));
    let ax = tenant_with(&xt, "acme", 1..=3);
    let ay = tenant_with(&yt, "acme", 1..=6);
    let (xs, ys) = (
        x.trim_start_matches("http://").to_string(),
        y.trim_start_matches("http://").to_string(),
    );
    let root = s.url("moved");
    let a = Archiver::start(&s, &x, &root, &["--tenants"]);
    line_reaches(&s, "moved/acme", tenant_seq(&ax));
    assert_eq!(a.stop(), 0);
    let (code, text) = run(&s, &["archive", "--tenants", &y, &root, "--token", TOKEN]);
    assert_eq!(code, 2, "{text}");
    assert!(
        text.contains(&format!("followed the node at {xs}"))
            && text.contains(&format!("was given the node at {ys}"))
            && text.contains("--node-moved"),
        "{text}"
    );
    let line = Line::open(s.objects("moved/acme"), None).unwrap().unwrap();
    assert_eq!(
        line_end(&line, &View::read(&line).unwrap()).unwrap().0,
        tenant_seq(&ax)
    );
    let a = Archiver::start(&s, &y, &root, &["--tenants", "--node-moved"]);
    a.said("told it moved");
    // Another database under the name, whatever the operator said: a line of
    // its own, the first left as it stood.
    line_reaches(&s, "moved/acme.000002", tenant_seq(&ay));
    assert_eq!(
        line_end(&line, &View::read(&line).unwrap()).unwrap().0,
        tenant_seq(&ax)
    );
    assert_eq!(a.stop(), 0);
    // A directory's root, by its `archiving.node`.
    let dir = d.join("dir-root");
    let dir_s = dir.to_str().unwrap();
    let a = Archiver::start(&s, &x, dir_s, &["--tenants"]);
    a.said("tenant `acme`: image at change");
    assert_eq!(a.stop(), 0);
    let node_file = dir.join("archiving.node");
    assert_eq!(
        std::fs::read_to_string(&node_file).unwrap(),
        format!("{xs}\n")
    );
    let (code, text) = run(&s, &["archive", "--tenants", &y, dir_s, "--token", TOKEN]);
    assert_eq!(code, 2, "{text}");
    assert!(
        text.contains(&format!(
            "followed the node at {xs}, and this archiver was given the node at {ys}"
        )),
        "{text}"
    );
    let a = Archiver::start(&s, &y, dir_s, &["--tenants", "--node-moved"]);
    a.said("told it moved");
    assert_eq!(a.stop(), 0);
    assert_eq!(
        std::fs::read_to_string(&node_file).unwrap(),
        format!("{ys}\n")
    );
    drop((ax, ay));
    let _ = std::fs::remove_dir_all(&d);
}
