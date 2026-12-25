//! `fennec-server --archive-to s3://…` and `--restore-from`: a server
//! whose home is a bucket, against the stand-in S3 server
//! (`fennec_server::bucket_home`; docs/design/durability.md#a-server-whose-home-is-a-bucket).
//!
//! The tests that need no fault of the stand-in's take [`store`], which is
//! a real store where `FENNEC_BUCKET_URL` names one, as fennec-bucket's
//! `tests/store.rs` is pointed at one: `tools/s3_compat.py`, the weekly
//! `s3-compat.yml` against SeaweedFS, runs them there by name. The rest
//! take [`stand_in`] whatever the environment says: a real store cannot be
//! told to hang or to ignore `If-None-Match`.
//!
//! Each test runs the binary at the server's own timings -- a 10 s
//! renewal, a 30 s lease, a candidate's 33 s wait, a 30 s lag bound -- so a
//! test that waits out a lease takes that long; each waits for an event,
//! bounded, and reads the clock from below where the time is the property.
//! Two servers of one line take the stand-in's two key pairs, so a fault
//! falls on one server's requests alone.

use crate::support::{column, command_env, ended, start_env, tmp, Http, Server, SIGKILL};
use fennec_bucket::stand_in::{Act, Fault, Gate, Key, StandIn, When};
use fennec_http::crypto::Secret;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUCKET: &str = "fennec";
const LINE: &str = "s3://fennec/app";

/// The lease a holder's writes end with, and the wait a candidate takes
/// past its holder's last renewal: the server's own.
const LEASE: Duration = Duration::from_secs(30);
const TAKE: Duration = Duration::from_secs(33);

/// A bound on what must happen past a wait of the protocol's, with seconds
/// to spare under a loaded runner.
const SPARE: Duration = Duration::from_secs(30);

fn key(access: &str) -> Key {
    Key {
        access: access.into(),
        secret: Secret::from(format!("{access}-secret-key")),
        token: None,
    }
}

/// The stand-in, taking the two servers' key pairs.
fn stand_in() -> StandIn {
    StandIn::start(&[BUCKET], vec![key("AKIDA"), key("AKIDB")]).unwrap()
}

/// Where a test's servers find their line: the store's endpoint, the line,
/// and what a server started as `access` signs with.
trait Reach {
    fn endpoint(&self) -> Option<String>;
    fn line(&self) -> String;
    fn env(&self, access: &str) -> Vec<(String, String)>;
}

impl Reach for StandIn {
    fn endpoint(&self) -> Option<String> {
        Some(self.url())
    }

    fn line(&self) -> String {
        LINE.into()
    }

    /// Its own key pair for each server, so a fault falls on one's
    /// requests alone.
    fn env(&self, access: &str) -> Vec<(String, String)> {
        env_of(access).to_vec()
    }
}

/// A real store, named as `tests/store.rs` names one: `FENNEC_BUCKET_URL`
/// (`s3://bucket/prefix`), `FENNEC_BUCKET_ENDPOINT` for a store other than
/// AWS, and the `AWS_*` key pair, which each server inherits -- one for
/// both of a test's servers. Each test takes a line of its own under the
/// prefix, the process and a count in its name, and deletes nothing: the
/// weekly job's store goes with its runner, and a run by hand names a
/// bucket of its own.
struct Named {
    endpoint: Option<String>,
    line: String,
}

impl Reach for Named {
    fn endpoint(&self) -> Option<String> {
        self.endpoint.clone()
    }

    fn line(&self) -> String {
        self.line.clone()
    }

    fn env(&self, _: &str) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// The store of a test that needs no fault: the one `FENNEC_BUCKET_URL`
/// names, or the stand-in.
enum Store {
    StandIn(StandIn),
    Named(Named),
}

impl Reach for Store {
    fn endpoint(&self) -> Option<String> {
        match self {
            Store::StandIn(s) => s.endpoint(),
            Store::Named(n) => n.endpoint(),
        }
    }

    fn line(&self) -> String {
        match self {
            Store::StandIn(s) => s.line(),
            Store::Named(n) => n.line(),
        }
    }

    fn env(&self, access: &str) -> Vec<(String, String)> {
        match self {
            Store::StandIn(s) => s.env(access),
            Store::Named(n) => n.env(access),
        }
    }
}

fn store() -> Store {
    let set = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let Some(url) = set("FENNEC_BUCKET_URL") else {
        return Store::StandIn(stand_in());
    };
    static LINES: AtomicU64 = AtomicU64::new(0);
    let n = LINES.fetch_add(1, Ordering::SeqCst);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    Store::Named(Named {
        endpoint: set("FENNEC_BUCKET_ENDPOINT"),
        line: format!(
            "{}/home-{at}-{}-{n}",
            url.trim_end_matches('/'),
            std::process::id()
        ),
    })
}

/// A server's file in a directory of its own, missing.
fn file(tag: &str, name: &str) -> String {
    let dir = tmp(tag, name);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("data.fennec").display().to_string()
}

fn env_of(access: &str) -> [(String, String); 2] {
    [
        ("AWS_ACCESS_KEY_ID".into(), access.into()),
        (
            "AWS_SECRET_ACCESS_KEY".into(),
            format!("{access}-secret-key"),
        ),
    ]
}

fn args_of(s: &dyn Reach, file: &str) -> Vec<String> {
    let line = s.line();
    let mut args = vec!["--file".to_string(), file.to_string()];
    if let Some(e) = s.endpoint() {
        args.extend(["--s3-endpoint".to_string(), e]);
    }
    for flag in ["--restore-from", "--archive-to"] {
        args.extend([flag.to_string(), line.clone()]);
    }
    args
}

/// A server whose home is the store's line, as `access`, once it
/// listens.
fn home(s: &dyn Reach, file: &str, access: &str) -> Server {
    home_with(s, file, access, &[])
}

/// The same, with flags of its own.
fn home_with(s: &dyn Reach, file: &str, access: &str, more: &[&str]) -> Server {
    let mut args = args_of(s, file);
    args.extend(more.iter().map(|a| a.to_string()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env = s.env(access);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    start_env(&args, &env)
}

/// The same, as a process whose start may never listen.
fn home_child(s: &dyn Reach, file: &str, access: &str, more: &[&str]) -> Child {
    let mut args = args_of(s, file);
    args.extend(more.iter().map(|a| a.to_string()));
    args.extend(["--http".to_string(), "127.0.0.1:0".to_string()]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env = s.env(access);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    command_env(&args, &env)
}

/// A client of a server that opens its connection again where one was
/// closed.
struct Client(u16, Option<Http>);

impl Client {
    fn of(s: &Server) -> Client {
        Client(s.port, None)
    }

    fn ask(
        &mut self,
        method: &str,
        target: &str,
        body: &str,
        headers: &[(&str, &str)],
    ) -> (u16, String) {
        for _ in 0..3 {
            let h = self.1.get_or_insert_with(|| Http::open(self.0));
            match h.try_ask(method, target, body, headers) {
                Some(a) => return (a.status, a.body),
                None => self.1 = None,
            }
        }
        (0, String::new())
    }

    fn query(&mut self, q: &str, headers: &[(&str, &str)]) -> (u16, String) {
        let body = format!("{{\"query\": {}}}", crate::support::json_string(q));
        self.ask("POST", "/query", &body, headers)
    }

    fn insert(&mut self, id: u64) -> u16 {
        self.insert_answer(id).0
    }

    /// An insert's status and body.
    fn insert_answer(&mut self, id: u64) -> (u16, String) {
        self.query(&format!("insert t {{id: {id}, n: {id}}}"), &[])
    }

    /// An insert answered, and the change it landed at.
    fn insert_seq(&mut self, id: u64) -> u64 {
        let body = format!("{{\"query\": \"insert t {{id: {id}, n: {id}}}\"}}");
        let h = self.1.get_or_insert_with(|| Http::open(self.0));
        let a = h.ask("POST", "/query", &body);
        assert_eq!(a.status, 200, "{}", a.body);
        a.header("fennec-seq")
            .and_then(|s| s.parse().ok())
            .expect("a write's Fennec-Seq")
    }

    /// The ids of `t` an unmarked read answers, or its refusal.
    fn ids(&mut self, headers: &[(&str, &str)]) -> Result<Vec<u64>, (u16, String)> {
        match self.query("get t order by id", headers) {
            (200, body) => Ok(column(&body, "id")
                .iter()
                .filter_map(|i| i.parse().ok())
                .collect()),
            refused => Err(refused),
        }
    }

    fn ready(&mut self) -> (u16, String) {
        self.ask("GET", "/_ready", "", &[])
    }

    /// A gauge or counter of `/_metrics`.
    fn metric(&mut self, name: &str) -> Option<u64> {
        let (_, body) = self.ask("GET", "/_metrics", "", &[]);
        body.lines()
            .find(|l| l.starts_with(name) && l[name.len()..].starts_with([' ', '{']))
            .and_then(|l| l.rsplit(' ').next())
            .and_then(|v| v.parse().ok())
    }
}

/// A subscription read on a thread of its own: what came of it, and
/// whether the server ended it.
struct Stream {
    text: Arc<Mutex<String>>,
    ended: Arc<AtomicBool>,
}

impl Stream {
    fn open(port: u16, target: &str) -> Stream {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(SPARE * 4)).unwrap();
        write!(s, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let text = Arc::new(Mutex::new(String::new()));
        let ended = Arc::new(AtomicBool::new(false));
        let (t, e) = (Arc::clone(&text), Arc::clone(&ended));
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = s.read(&mut buf) {
                t.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            e.store(true, Ordering::SeqCst);
        });
        Stream { text, ended }
    }

    fn text(&self) -> String {
        self.text.lock().unwrap().clone()
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
}

/// Waits until `done` says yes, `within` at most: how long it took.
fn until(within: Duration, what: &str, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < within, "{what}: not within {within:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    start.elapsed()
}

/// The collection the tests write.
fn made(c: &mut Client) {
    let (status, body) = c.query("create collection t (n int, s text)", &[]);
    assert_eq!(status, 200, "{body}");
}

/// What a [`Writer`] saw of each write: its id, its answer's status, when
/// the answer came, and whether it said the write's outcome is unknown
/// (`"outcome": "unknown"`, a 500 that is no storage error's).
type Seen = (u64, u16, Instant, bool);

/// Writes one at a time on a thread of their own, each id with its answer
/// and when it came, until stopped.
struct Writer {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<Seen>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Writer {
    fn start(s: &Server, from: u64) -> Writer {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut c = Client::of(s);
        let (st, sn) = (Arc::clone(&stop), Arc::clone(&seen));
        let thread = std::thread::spawn(move || {
            let mut id = from;
            while !st.load(Ordering::SeqCst) {
                let (status, body) = c.insert_answer(id);
                let unknown = status == 500 && body.contains(r#""outcome":"unknown""#);
                sn.lock()
                    .unwrap()
                    .push((id, status, Instant::now(), unknown));
                id += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Writer {
            stop,
            seen,
            thread: Some(thread),
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn stop(mut self) -> Vec<Seen> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
        self.seen()
    }
}

/// A server killed with no word: its lease lapses, and the next server --
/// in a directory of its own, the file missing -- waits it out, restores
/// the line and holds every write the first answered more than
/// `--archive-every` and a put before the kill. Mutations: the restore
/// left out at start (the file opens empty), the segments never put.
#[test]
fn restore_after_kill() {
    let s = store();
    let a = home(&s, &file("bh-kill", "a"), "AKIDA");
    made(&mut Client::of(&a));
    let w = Writer::start(&a, 1);
    until(SPARE, "writes answered", || {
        w.seen().iter().filter(|x| x.1 == 200).count() >= 200
    });
    let seen = w.stop();
    let killed = Instant::now();
    let _ = a.signal(SIGKILL);
    let b = home(&s, &file("bh-kill", "b"), "AKIDB");
    let took = killed.elapsed();
    assert!(
        took >= TAKE,
        "the next server took the line {took:?} after the kill"
    );
    let held = Client::of(&b).ids(&[]).expect("the restored rows");
    // A second and a put's time to spare.
    let bound = Duration::from_secs(1) + Duration::from_secs(5);
    let answered: Vec<u64> = seen.iter().filter(|x| x.1 == 200).map(|x| x.0).collect();
    for (id, status, at, _) in &seen {
        if *status == 200 && killed.duration_since(*at) > bound {
            assert!(
                held.contains(id),
                "write {id}, answered {:?} before the kill, is not there",
                killed.duration_since(*at)
            );
        }
    }
    for id in &held {
        assert!(
            answered.contains(id) || seen.iter().any(|x| x.0 == *id),
            "{id} was never written"
        );
    }
    assert!(b.logged("its holder silent 1.1 leases", Duration::from_secs(5)));
}

/// A second server asks the holder to hand over; the holder closes its
/// fence, puts its last segment and ends its generation; every write it
/// answered is in the second server, and it answers writes 503 after. A
/// third, on a missing file too, restores what the second -- itself a
/// restored file's fork -- wrote. Mutations: the end record put before the
/// last segment (no wait for the bucket to hold the writes) loses the
/// writes answered last; a restored file held to the newest generation's
/// history refuses the third (the recipe's third start, run against
/// SeaweedFS).
#[test]
fn handover_loses_nothing() {
    let s = store();
    let a = home(&s, &file("bh-handover", "a"), "AKIDA");
    made(&mut Client::of(&a));
    let w = Writer::start(&a, 1);
    until(SPARE, "writes answered", || w.seen().len() >= 50);
    let b = home(&s, &file("bh-handover", "b"), "AKIDB");
    until(SPARE, "the holder refusing writes", || {
        w.seen().last().is_some_and(|x| x.1 == 503)
    });
    let seen = w.stop();
    let held = Client::of(&b).ids(&[]).expect("the second server's rows");
    let answered: Vec<u64> = seen.iter().filter(|x| x.1 == 200).map(|x| x.0).collect();
    assert!(answered.len() >= 50);
    for id in &answered {
        assert!(
            held.contains(id),
            "write {id}, answered by the holder, is not in the next"
        );
    }
    // Every write after the first refusal refused.
    let first = seen.iter().position(|x| x.1 != 200).unwrap();
    assert!(
        seen[first..].iter().all(|x| x.1 == 503),
        "{:?}",
        &seen[first..]
    );
    assert_eq!(Client::of(&a).insert(1_000_000), 503);
    assert!(b.logged("(handed over)", Duration::from_secs(5)));
    assert!(a.logged("handed generation 1 over", Duration::from_secs(5)));
    assert_eq!(Client::of(&b).insert(2_000_000), 200);
    let c = home(&s, &file("bh-handover", "c"), "AKIDA");
    let third = Client::of(&c).ids(&[]).expect("the third server's rows");
    for id in held.iter().chain([&2_000_000]) {
        assert!(third.contains(id), "write {id} is not in the third server");
    }
}

/// Two servers behind one address: the line handed over, a write through
/// the new holder, a read through the old one is 503 -- never the row
/// missing -- while a read marked `Fennec-Read: replica` is answered from
/// its file, and its `/_ready` is 503. Mutation: unmarked reads answered
/// whatever the lease.
#[test]
fn lost_line_refuses_reads() {
    let s = store();
    let a = home(&s, &file("bh-lost", "a"), "AKIDA");
    let mut ca = Client::of(&a);
    made(&mut ca);
    assert_eq!(ca.insert(1), 200);
    assert_eq!(ca.ready().0, 200);
    let b = home(&s, &file("bh-lost", "b"), "AKIDB");
    let mut cb = Client::of(&b);
    assert_eq!(cb.insert(2), 200);
    assert_eq!(cb.ids(&[]).unwrap(), vec![1, 2]);
    let (status, body) = ca.ids(&[]).unwrap_err();
    assert_eq!(status, 503, "{body}");
    let marked = ca
        .ids(&[("Fennec-Read", "replica")])
        .expect("a marked read");
    assert_eq!(marked, vec![1]);
    let (status, body) = ca.ready();
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("\"generation\":1"), "{body}");
    let (status, body) = cb.ready();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"state\":\"holding\""), "{body}");
}

/// Past a handover, what was let in under the lease is asked again as it
/// goes out: a write held by `Fennec-Wait` before it, whose run wrote
/// nothing, is answered 503 as its wait ends -- never `affected 0` while
/// the new holder holds the row it waits for -- so is a `/_changes` page
/// that waited for writes, and a live query opened under the lease ends
/// with an `error` event at its next turn. Mutations: the held answer sent
/// as its run left it (`held_answered` not asking the home); the page
/// asked only as it was let in; the stream asking the home only as it is
/// seeded again.
#[test]
fn past_a_handover_held_writes_and_streams_are_refused() {
    let s = store();
    let a = home_with(
        &s,
        &file("bh-held", "a"),
        "AKIDA",
        &["--http-keepalive", "1", "--cdc"],
    );
    let mut ca = Client::of(&a);
    made(&mut ca);
    assert_eq!(ca.insert(1), 200);
    let stream = Stream::open(a.port, "/t/changes");
    until(SPARE, "the stream seeded", || {
        stream.text().contains("event: seed")
    });
    // Each answered at its wait's end, 20 s on -- no write reaches the old
    // holder -- within the test client's 30 s, and asked once: sent again,
    // a request let in past the handover is refused as it comes in.
    let port = a.port;
    type Headers = &'static [(&'static str, &'static str)];
    let once = move |method: &'static str, target: String, body: String, headers: Headers| {
        std::thread::spawn(move || {
            let a = Http::open(port).try_ask(method, &target, &body, headers);
            a.map(|a| (a.status, a.body))
        })
    };
    let held = once(
        "POST",
        "/query".into(),
        r#"{"query": "del t where n = 100"}"#.into(),
        &[("Fennec-Wait", "20000")],
    );
    let seq = ca.metric("fennec_change_sequence").unwrap();
    let page = once(
        "GET",
        format!("/_changes?since={seq}&wait=20000"),
        String::new(),
        &[],
    );
    until(SPARE, "the del held", || {
        ca.metric("fennec_held_requests") == Some(1)
    });
    let b = home(&s, &file("bh-held", "b"), "AKIDB");
    assert_eq!(Client::of(&b).insert(100), 200);
    let (status, body) = ca.ready();
    assert_eq!(status, 503, "{body}");
    for (what, t) in [("held write", &held), ("page", &page)] {
        assert!(!t.is_finished(), "the {what} came back before the handover");
    }
    until(SPARE, "the old holder's stream ended", || stream.ended());
    let text = stream.text();
    assert!(text.contains("event: error"), "{text}");
    let (status, body) = page.join().unwrap().expect("the page's answer");
    assert_eq!(status, 503, "{body}");
    let (status, body) = held.join().unwrap().expect("the held answer");
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("generation 2"), "{body}");
}

/// The holder cut off from the bucket: its writes are refused once its
/// lease runs out, before a candidate may take the line -- 30 s after its
/// last renewal against the candidate's 33 s after it first saw it -- and
/// it answers no write after. The write in flight as writes close -- at
/// the lease's end, or at the lag bound where that comes first, the puts
/// cut off too -- may have landed before, the engine's fence asked as its
/// block landed, and be answered after: that one says its outcome is
/// unknown, 500 with `"outcome": "unknown"` (`answered_at_home`), and is in
/// the file -- never 200, a write said made while another generation may
/// take the line without it, nor 503, which says it was not made where it
/// is in the file and reaches the line if the bucket is reached again in
/// time. It fails nothing: every answer after it is the fence's 503. CI
/// met it once (`test (ubuntu-24.04-arm)`, 14 December 2026), the request
/// starved between its landing and its answer, and the first version of
/// this test, holding every answer after the first refusal to 503, failed
/// on it.
/// Mutation: the fence's end not held (writes answered past the lease).
/// The in-flight write's answer is held by fennec-http's
/// `a_bucket_homes_answers_are_asked_again`, since a run here meets it only
/// where the fence's closing falls between the two.
#[test]
fn holder_cut_off_stops_writing() {
    let s = stand_in();
    let a = home(&s, &file("bh-cut", "a"), "AKIDA");
    made(&mut Client::of(&a));
    let w = Writer::start(&a, 1);
    until(SPARE, "writes answered", || w.seen().len() >= 20);
    let cut = Gate::new();
    s.fault(Fault {
        when: When::any().access("AKIDA"),
        act: Act::Hang(cut.clone()),
        times: None,
    });
    let b = std::thread::spawn({
        let (url, f) = (s.url(), file("bh-cut", "b"));
        move || {
            let args = [
                "--file",
                &f,
                "--s3-endpoint",
                &url,
                "--restore-from",
                LINE,
                "--archive-to",
                LINE,
            ];
            let env = env_of("AKIDB");
            let env: Vec<(&str, &str)> =
                env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let b = start_env(&args, &env);
            (b, Instant::now())
        }
    });
    let refused = until(LEASE + SPARE, "the holder refusing writes", || {
        w.seen().last().is_some_and(|x| x.1 == 503)
    });
    let refused_at = Instant::now();
    let (b, listened_at) = b.join().unwrap();
    let seen = w.stop();
    assert!(
        refused <= LEASE + Duration::from_secs(15),
        "refused {refused:?} after the cut"
    );
    assert!(
        refused_at < listened_at,
        "the candidate listened before the holder stopped writing"
    );
    assert!(b.logged("its holder silent 1.1 leases", Duration::from_secs(5)));
    let first = seen.iter().position(|x| x.1 != 200).unwrap();
    let after = match seen[first] {
        (id, 500, _, true) => {
            eprintln!("write {id} landed before writes closed and was answered after");
            assert!(Client::of(&a)
                .ids(&[("Fennec-Read", "replica")])
                .unwrap()
                .contains(&id));
            first + 1
        }
        _ => first,
    };
    assert!(
        seen[after..].iter().all(|x| x.1 == 503),
        "{:?}",
        &seen[first..]
    );
    assert_eq!(Client::of(&a).insert(1_000_000), 503);
    cut.open();
}

/// The archive falls behind: segment puts hang while the lease's slots
/// land; writes are refused once the oldest the bucket does not hold is
/// 30 s old, reads answered under the lease; answered again as the puts
/// catch up. Mutation: the lag bound ignored.
#[test]
fn lag_closes_the_fence() {
    let s = stand_in();
    let a = home(&s, &file("bh-lag", "a"), "AKIDA");
    let mut c = Client::of(&a);
    made(&mut c);
    let first = c.insert_seq(1);
    until(SPARE, "the first write in the bucket", || {
        c.metric("fennec_archive_change")
            .is_some_and(|at| at >= first)
    });
    let held = Gate::new();
    s.fault(Fault {
        when: When::method("PUT").key("app/writes-"),
        act: Act::Hang(held.clone()),
        times: None,
    });
    let wrote = Instant::now();
    assert_eq!(c.insert(2), 200);
    let mut id = 3;
    let took = until(LEASE + SPARE, "writes refused", || {
        id += 1;
        std::thread::sleep(Duration::from_millis(100));
        c.insert(id) == 503
    });
    assert!(wrote.elapsed() >= LEASE, "refused {took:?} after the write");
    assert!(c.ids(&[]).is_ok(), "a read under the lease");
    assert_eq!(c.ready().0, 200);
    assert!(c.metric("fennec_archive_behind_seconds").unwrap() >= 29);
    s.clear();
    held.open();
    until(SPARE, "writes answered again", || {
        id += 1;
        std::thread::sleep(Duration::from_millis(100));
        c.insert(id) == 200
    });
}

/// An image of the live database uploading -- its put held -- holds no
/// segment up: writes after it reach the bucket. Mutation: the image
/// taken on the segments' thread.
#[test]
fn an_image_uploading_holds_no_segment() {
    let s = stand_in();
    let a = home(&s, &file("bh-image", "a"), "AKIDA");
    let mut c = Client::of(&a);
    made(&mut c);
    let image = Gate::new();
    s.fault(Fault {
        when: When::method("PUT").key("app/image-"),
        act: Act::Hold(image.clone()),
        times: None,
    });
    // Past an image's floor of writes: one is due.
    let text = "x".repeat(64 << 10);
    for id in 1..25 {
        let (status, body) = c.query(&format!("insert t {{id: {id}, n: {id}, s: '{text}'}}"), &[]);
        assert_eq!(status, 200, "{body}");
    }
    assert!(image.reached(1, SPARE), "no image was begun");
    let before = c.metric("fennec_archive_change").unwrap();
    for id in 100..110 {
        assert_eq!(c.insert(id), 200);
    }
    until(SPARE, "segments put while the image uploads", || {
        c.metric("fennec_archive_change").unwrap() >= before + 10
    });
    s.clear();
    image.open();
}

/// The flags of a server whose writes [`outrun`] the bucket: a ring of one
/// mebibyte, and each write on disk as it is answered, so an image of them
/// goes out at once.
const OUTRUN: [&str; 4] = ["--replication-buffer", "1", "--sync", "always"];

/// Writes four times the ring's mebibyte past the change the bucket ends
/// at, while it refuses the segment's put: the stream asked again once the
/// put goes through is asked from a change the ring let go of, and is sent
/// the database in its place. A refused put cuts the stream, and the
/// writer, keeping the segment, lets none be asked again until it is put,
/// so no stream takes a write meanwhile. The put is refused, not held: a
/// stream behind a held put falls behind the ring only once the held put,
/// the put's worth waiting and the loopback pair between them are full,
/// which the writer's pace and each system's sizes for the pair settle (on
/// Windows the 40 MiB written fit, and the stream kept its place). Four
/// rows written over and over, so the image is of four rows.
/// The last write's `n`, which row 1 holds; the refusal is left to lift.
fn outrun(s: &StandIn, c: &mut Client) -> u64 {
    // Not retried by the client, as a 5xx is: the writer's own put fails.
    s.fault(Fault {
        when: When::method("PUT").key("app/writes-"),
        act: Act::Status(403, "AccessDenied"),
        times: None,
    });
    let text = "x".repeat(64 << 10);
    let last = 64;
    for n in 1..=last {
        let q = format!("put t {{id: {}, n: {n}, s: '{text}'}}", n % 4 + 1);
        let (status, body) = c.query(&q, &[]);
        assert_eq!(status, 200, "{body}");
        if n == 1 {
            until(SPARE, "a segment's put refused", || {
                c.metric("fennec_archive_put_errors_total")
                    .is_some_and(|e| e > 0)
            });
        }
    }
    last
}

/// Writes past the file's ring while the bucket takes none of them
/// ([`outrun`]): the archive's stream, asked again from where the bucket
/// ends, is sent the database whole, put as an image past the bucket's end;
/// the server goes on answering, the bucket reaches every write, and the
/// next server holds them all. Mutation: the stream's image refused as a
/// stream starting past the bucket's end (the server stopped, exit 1).
#[test]
fn writes_outrunning_the_bucket_go_as_an_image() {
    let s = stand_in();
    let a = home_with(&s, &file("bh-outrun", "a"), "AKIDA", &OUTRUN);
    let mut c = Client::of(&a);
    made(&mut c);
    let last = outrun(&s, &mut c);
    s.clear();
    assert!(
        a.logged("the writes outran the bucket", SPARE),
        "the stream behind the ring was not put as an image: {}",
        a.log.lock().unwrap()
    );
    assert_eq!(c.insert(10), 200);
    let want = c.metric("fennec_change_sequence").unwrap();
    until(SPARE, "the bucket at the database's change", || {
        c.metric("fennec_archive_change").unwrap() >= want
    });
    let b = home(&s, &file("bh-outrun", "b"), "AKIDB");
    let mut b = Client::of(&b);
    assert_eq!(
        b.ids(&[]).expect("the next server's rows"),
        [1, 2, 3, 4, 10]
    );
    let (status, body) = b.query("get t where id = 1", &[]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(column(&body, "n"), vec![last.to_string()]);
}

/// A stop with the bucket more than its four seconds behind -- an image of
/// writes that outran it still uploading, the segments' thread idle --
/// ends the generation at the change the bucket holds: the next start
/// claims at once, the writes past that change lost to its new disk, and
/// the stop says both changes. Mutation: no end put where the bucket is
/// behind (the next start waits out the lease).
#[test]
fn a_stop_with_the_bucket_behind_ends_at_what_it_holds() {
    let s = stand_in();
    let a = home_with(&s, &file("bh-behind", "a"), "AKIDA", &OUTRUN);
    let mut c = Client::of(&a);
    made(&mut c);
    let image = Gate::new();
    s.fault(Fault {
        when: When::method("PUT").key("app/image-"),
        act: Act::Hang(image.clone()),
        times: None,
    });
    // The stream past the ring is sent an image in its place, which hangs.
    outrun(&s, &mut c);
    s.lift("app/writes-");
    assert!(image.reached(1, SPARE), "no image was begun");
    let target = c.metric("fennec_change_sequence").unwrap();
    let (code, log) = a.terminate();
    assert_eq!(code, 0, "{log}");
    let behind = log
        .lines()
        .find_map(|l| {
            let rest = l.split("the bucket holds change ").nth(1)?;
            let (at, rest) = rest.split_once(" of the database's ")?;
            let (of, _) = rest.split_once(' ')?;
            Some((at.parse::<u64>().ok()?, of.parse::<u64>().ok()?))
        })
        .unwrap_or_else(|| panic!("the stop said nothing of the bucket behind:\n{log}"));
    assert_eq!(behind.1, target, "{log}");
    assert!(behind.0 < target, "{log}");
    assert!(
        log.contains(&format!("generation 1 ended at change {}", behind.0)),
        "{log}"
    );
    let b = home(&s, &file("bh-behind", "b"), "AKIDB");
    assert!(b.logged("(the one before was over)", Duration::from_secs(5)));
    let mut cb = Client::of(&b);
    assert_eq!(cb.metric("fennec_change_sequence"), Some(behind.0));
    image.open();
}

/// The keys of the line's images in the stand-in.
fn images(s: &StandIn) -> Vec<String> {
    let mut keys = s.keys(BUCKET);
    keys.retain(|k| k.starts_with("app/image-"));
    keys
}

/// A server killed with no word while an image of writes that outran the
/// bucket is uploading ([`outrun`]), its PUT held at the store: the next
/// server waits out the lease and restores the line at the change the
/// bucket held at the kill -- every write the bucket took before it fell
/// behind, and nothing the image alone carried, those writes answered
/// within the lag bound and lost with the disk, as a stop loses them
/// ([`a_stop_with_the_bucket_behind_ends_at_what_it_holds`]). The killed
/// generation stays the line's as it ended: its PUT goes through after the
/// next generation began, an image past the change that generation's
/// `.start` ends it at, and a third server restoring the line, claiming
/// nothing, holds the second's rows and change exactly. Mutation: a
/// restore that takes an image past its generation's end
/// (`View::holds_image` unbounded above), the third server holding the
/// killed server's last writes and none of the second's.
#[test]
fn a_kill_with_an_image_uploading_restores_what_the_bucket_held() {
    let s = stand_in();
    let a = home_with(&s, &file("bh-kill-image", "a"), "AKIDA", &OUTRUN);
    let mut c = Client::of(&a);
    made(&mut c);
    let first = 100..105;
    for id in first.clone() {
        assert_eq!(c.insert(id), 200);
    }
    let want = c.metric("fennec_change_sequence").unwrap();
    until(SPARE, "the bucket at the first writes", || {
        c.metric("fennec_archive_change").unwrap() >= want
    });
    let before = images(&s);
    let image = Gate::new();
    s.fault(Fault {
        when: When::method("PUT").key("app/image-"),
        act: Act::Hold(image.clone()),
        times: None,
    });
    outrun(&s, &mut c);
    s.lift("app/writes-");
    // The segment the bucket refused lands once the refusal lifts, the
    // last before the image: the stream asked again after it is behind
    // the ring. An image held may be the periodic one, begun before it.
    until(SPARE, "the refused segment put", || {
        c.metric("fennec_archive_change").unwrap() > want
    });
    assert!(image.reached(1, SPARE), "no image was begun");
    let held = c.metric("fennec_archive_change").unwrap();
    let target = c.metric("fennec_change_sequence").unwrap();
    assert!(held < target, "the bucket at {held} of {target}");
    let killed = Instant::now();
    let _ = a.signal(SIGKILL);
    let b = home(&s, &file("bh-kill-image", "b"), "AKIDB");
    let took = killed.elapsed();
    assert!(
        took >= TAKE,
        "the next server took the line {took:?} after the kill"
    );
    assert!(b.logged("its holder silent 1.1 leases", Duration::from_secs(5)));
    let mut cb = Client::of(&b);
    assert_eq!(cb.metric("fennec_change_sequence"), Some(held));
    let restored = cb.ids(&[]).expect("the restored rows");
    for id in first.clone() {
        assert!(
            restored.contains(&id),
            "write {id} is not there: {restored:?}"
        );
    }
    for id in &restored {
        assert!(
            first.contains(id) || (1..=4).contains(id),
            "{id} was never written"
        );
    }
    // The killed server's image lands, under its own generation.
    image.open();
    until(SPARE, "the killed server's image put", || {
        images(&s).len() > before.len()
    });
    assert_eq!(cb.insert(200), 200);
    let end = cb.metric("fennec_change_sequence").unwrap();
    until(SPARE, "the bucket at the second's write", || {
        cb.metric("fennec_archive_change").unwrap() >= end
    });
    let second = cb.ids(&[]).unwrap();
    let f = file("bh-kill-image", "c");
    let url = s.url();
    let args = ["--file", &f, "--s3-endpoint", &url, "--restore-from", LINE];
    let env = env_of("AKIDA");
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let third = start_env(&args, &env);
    let mut cc = Client::of(&third);
    assert_eq!(cc.ids(&[]).unwrap(), second, "the third server's rows");
    assert_eq!(cc.metric("fennec_change_sequence"), Some(end));
}

/// The candidate dies after the holder handed over -- its claim never
/// lands -- and the old holder, its file at the line's end, takes the line
/// back as the next generation within 1.1 leases, and answers again.
/// Mutation: the line never taken back.
#[test]
fn handed_over_takes_back() {
    let s = stand_in();
    let a = home(&s, &file("bh-back", "a"), "AKIDA");
    let mut c = Client::of(&a);
    made(&mut c);
    assert_eq!(c.insert(1), 200);
    let claim = Gate::new();
    s.fault(Fault {
        when: When::method("PUT")
            .key("app/gen/0000000002.claim")
            .access("AKIDB"),
        act: Act::Hang(claim.clone()),
        times: None,
    });
    let asked = Instant::now();
    let mut b = home_child(&s, &file("bh-back", "b"), "AKIDB", &[]);
    assert!(a.logged("handed generation 1 over", SPARE));
    assert!(claim.reached(1, SPARE), "the candidate never claimed");
    let _ = b.kill();
    let _ = b.wait();
    assert_eq!(c.insert(2), 503);
    until(TAKE + SPARE, "the line taken back", || {
        std::thread::sleep(Duration::from_millis(100));
        c.insert(2) == 200
    });
    assert!(
        asked.elapsed() >= TAKE,
        "taken back {:?} after the ask",
        asked.elapsed()
    );
    assert!(a.logged("took the line back as generation 2", Duration::from_secs(5)));
    assert_eq!(c.ids(&[]).unwrap(), vec![1, 2]);
    claim.open();
}

/// What a start that never listens says, until it said `what` (killed
/// then), `within` at most: its log.
fn said_before_listening(mut child: Child, what: &str, within: Duration) -> String {
    use std::io::Read;
    let mut err = child.stderr.take().unwrap();
    let log = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&log);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = err.read(&mut buf) {
            sink.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    let start = Instant::now();
    let found = loop {
        let found = log.lock().unwrap().contains(what);
        if found || start.elapsed() >= within || child.try_wait().unwrap().is_some() {
            break found;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = child.kill();
    let _ = child.wait();
    let log = log.lock().unwrap().clone();
    assert!(
        found,
        "the start never said `{what}` within {within:?}:\n{log}"
    );
    log
}

/// A start that cannot read the line's generations says why, every 10 s:
/// a line of the first layout -- its claim `gen/<g>`, a key its records
/// begin with -- which the stand-in lists as R2 listed it on 14 December
/// 2026, out of byte order, and the client refuses. The start waits on it
/// and listens on nothing, as the recipe's second start did; its log
/// names the refusal. Mutation: the fence's error not kept (the line says
/// only that it reads the generations).
#[test]
fn a_start_says_why_it_waits() {
    let s = stand_in();
    s.put(BUCKET, "app/gen/0000000001", b"");
    s.put(BUCKET, "app/gen/0000000001.want", b"");
    let child = home_child(&s, &file("bh-why", "a"), "AKIDA", &[]);
    let log = said_before_listening(
        child,
        "the store's listing is out of order",
        Duration::from_secs(10) + SPARE,
    );
    assert!(
        log.contains("s3://fennec/app: reading the line's generations; the last try failed: "),
        "{log}"
    );
    assert!(!log.contains("listening on"), "{log}");
}

/// A store that writes over a key whatever `If-None-Match` says keeps no
/// two writers apart: the start is refused (2) in the store's words before
/// anything of the line is made. Mutation: the probe left out.
#[test]
fn store_ignoring_if_none_match_is_refused() {
    let s = stand_in();
    s.ignore_if_none_match(true);
    let child = home_child(&s, &file("bh-probe", "a"), "AKIDA", &[]);
    let (code, log) = ended(child, SPARE);
    assert_eq!(code, 2, "{log}");
    assert!(log.contains("does not honour If-None-Match"), "{log}");
    assert!(
        !s.keys(BUCKET).iter().any(|k| k.contains("fennec-line")),
        "{:?}",
        s.keys(BUCKET)
    );
}

/// `--restore-from` a line that is not there, or that holds no image, starts
/// no server (1), unless `--archive-to` names the same line, which this
/// server then begins: started empty over an address mistyped, it answered
/// reads with nothing and took writes, `--archive-to` a new home archiving
/// them as its first. The file, and the new home's line, are not made. The
/// two flags name one line whatever `/` ends either.
#[test]
fn a_restore_from_a_line_not_there_starts_no_empty_server() {
    let s = stand_in();
    let endpoint = s.url();
    let env = env_of("AKIDA");
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let started = |name: &str, flags: &[&str]| {
        let f = file("bh-no-line", name);
        let given = ["--file", &f, "--s3-endpoint", &endpoint];
        let args = [&given[..], &["--http", "127.0.0.1:0"], flags].concat();
        let (code, log) = ended(command_env(&args, &env), SPARE);
        assert!(!std::path::Path::new(&f).exists(), "{flags:?}: {log}");
        (code, log)
    };
    let new = ["--archive-to", "s3://fennec/new"];
    for more in [&[][..], &new] {
        let (code, log) = started(
            "none",
            &[&["--restore-from", "s3://fennec/ap"], more].concat(),
        );
        assert_eq!(code, 1, "{log}");
        assert!(
            log.contains("could not restore from s3://fennec/ap: no line there (no fennec-line)"),
            "{log}"
        );
    }
    assert_eq!(s.keys(BUCKET), Vec::<String>::new());
    // A line begun and given no image yet.
    let objects = {
        let var = |n: &str| {
            env.iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| v.to_string())
        };
        fennec_bucket::Bucket::open(LINE, Some(&endpoint), &var).unwrap()
    };
    fennec_archive::bucket_line::Line::open_or_make(Arc::new(objects), None, 1).unwrap();
    let was = s.keys(BUCKET);
    let (code, log) = started("begun", &["--restore-from", LINE]);
    assert_eq!(code, 1, "{log}");
    assert!(
        log.contains(&format!(
            "could not restore from {LINE}: the line holds no image to start from"
        )),
        "{log}"
    );
    assert_eq!(s.keys(BUCKET), was);
    // Both flags naming it, this server begins it.
    let f = file("bh-no-line", "own");
    let mut args = vec!["--file", &f, "--s3-endpoint", &endpoint];
    args.extend(["--restore-from", "s3://fennec/new/"]);
    args.extend(new);
    let own = start_env(&args, &env);
    made(&mut Client::of(&own));
    assert_eq!(Client::of(&own).insert(1), 200);
}

/// The bucket's flags refused where they cannot hold, before anything is
/// opened (2).
#[test]
fn bucket_flags_are_refused_where_they_cannot_hold() {
    let f = file("bh-flags", "a");
    let d = tmp("bh-flags", "dir");
    let d = d.display().to_string();
    for (args, said) in [
        (
            vec!["--file", &f, "--archive-every", "1s"],
            "--archive-every belongs to --archive-to",
        ),
        (
            vec!["--file", &f, "--s3-endpoint", "http://127.0.0.1:1"],
            "--s3-endpoint names the store",
        ),
        (
            vec!["--restore-from", LINE],
            "--restore-from restores a file",
        ),
        (
            vec!["--file", &f, "--restore-from", "/some/dir"],
            "--restore-from takes a bucket's line",
        ),
        (
            vec!["--dir", &d, "--archive-to", LINE],
            "--archive-to archives one file's stream",
        ),
        (
            vec!["--file", &f, "--archive-to", "s3://Bad_Bucket"],
            "a bucket is named by",
        ),
        (
            vec![
                "--file",
                &f,
                "--archive-to",
                "/tmp/x",
                "--archive-every",
                "1s",
            ],
            "--archive-every is a bucket's",
        ),
    ] {
        let (code, log) = ended(command_env(&args, &[]), SPARE);
        assert_eq!(code, 2, "{args:?}: {log}");
        assert!(log.contains(said), "{args:?}: {log}");
    }
}

/// The secret key and the session token are never in a log line, `/_ready`
/// or `/_metrics`, on any error path of the start, the archive or the
/// handover: a start whose signature the store refuses (and whose answer
/// echoes what was signed, as AWS's does), puts refused, an end record's
/// put refused. Mutation: the store's error body logged whole.
#[test]
fn secrets_stay_out_of_logs() {
    const SECRET: &str = "MARKERSECRETxyzzy0123456789";
    const TOKEN: &str = "MARKERTOKENplugh9876543210";
    let s = StandIn::start(
        &[BUCKET],
        vec![Key {
            access: "AKIDMARK".into(),
            secret: Secret::from(SECRET),
            token: Some(Secret::from(TOKEN)),
        }],
    )
    .unwrap();
    let env_with = |secret: &str| {
        [
            ("AWS_ACCESS_KEY_ID", "AKIDMARK".to_string()),
            ("AWS_SECRET_ACCESS_KEY", secret.to_string()),
            ("AWS_SESSION_TOKEN", TOKEN.to_string()),
        ]
    };
    let clean = |what: &str, text: &str| {
        for marker in [SECRET, TOKEN, &SECRET[..12], &TOKEN[..11]] {
            assert!(!text.contains(marker), "{what} holds a secret:\n{text}");
        }
    };
    // A signature the store refuses, its answer echoing the request.
    let f = file("bh-secret", "a");
    let args = args_of(&s, &f);
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    args.extend(["--http", "127.0.0.1:0"]);
    let wrong = env_with("MARKERSECRETwrongwrongwrong");
    let wrong: Vec<(&str, &str)> = wrong.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (code, log) = ended(command_env(&args, &wrong), SPARE);
    assert_ne!(code, 0, "{log}");
    clean("the refused start's log", &log);
    // Puts refused, then an end record's put refused at the stop.
    let right = env_with(SECRET);
    let right: Vec<(&str, &str)> = right.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let a = start_env(&args[..args.len() - 2], &right);
    let mut c = Client::of(&a);
    made(&mut c);
    s.next(
        When::method("PUT").key("app/writes-"),
        Act::Status(403, "AccessDenied"),
        3,
    );
    for id in 1..6 {
        assert_eq!(c.insert(id), 200);
    }
    assert!(a.logged("a segment's put failed", SPARE));
    clean("/_ready", &c.ready().1);
    clean("/_metrics", &c.ask("GET", "/_metrics", "", &[]).1);
    s.next(
        When::method("PUT").key("app/gen/"),
        Act::Status(403, "AccessDenied"),
        50,
    );
    let (_, log) = a.terminate();
    clean("the server's log", &log);
}

/// Each generation the server begins sweeps the uploads in parts earlier
/// ones left again at `SETTLED`, as an archiver's line does: one the
/// begin's sweep could not abort -- here refused, as an earlier
/// generation's create landing after that sweep is missed -- is aborted
/// then, each sweep said. Without it the upload stayed until the line's
/// next generation, billed on AWS without a lifecycle rule for as long as
/// the server held the line (an outside review's second round, 21 December
/// 2026). It waits out `SETTLED` at the server's own timings. Mutations:
/// no sweep at the settle; a begin's failed sweep unsaid.
#[test]
fn earlier_generations_uploads_are_swept_again_at_the_settle() {
    use fennec_archive::bucket_line::names::Name;
    use fennec_archive::bucket_line::root::SETTLED;
    let s = stand_in();
    let f = file("bh-sweep", "a");
    let a = home(&s, &f, "AKIDA");
    made(&mut Client::of(&a));
    let (code, log) = a.terminate();
    assert_eq!(code, 0, "{log}");
    // Generation 1's upload of an image, left as a crash leaves one.
    let image = Name::Image {
        seq: 9,
        time: 9,
        gen: 1,
    };
    s.upload(BUCKET, &format!("app/{}", image.key()));
    s.next(
        When::method("DELETE").query("uploadId"),
        Act::Status(403, "AccessDenied"),
        1,
    );
    let b = home(&s, &f, "AKIDB");
    assert!(b.logged("generation 2 from change", SPARE));
    assert!(b.logged("were not all aborted", SPARE));
    assert_eq!(s.uploads().len(), 1, "the begin's sweep was refused");
    until(SETTLED + SPARE, "the settle's sweep", || {
        s.uploads().is_empty()
    });
    assert!(b.logged("aborted 1 uploads in parts", SPARE));
    let (code, log) = b.terminate();
    assert_eq!(code, 0, "{log}");
}
