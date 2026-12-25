//! A claim held until it can claim (`Fennec-Wait`): woken by a job enqueued,
//! by a delayed job's time and by a lease lapsing, with no write at all for
//! those two; one job to many held workers goes to one, the one held
//! longest, and the rest stay held; the wait ends on time with what the
//! claim answered; a held claim under a key is replayed with its rows; a
//! worker's token is woken for its own queue's jobs only; a held client
//! that went away hands its job on; and many workers and producers at once
//! claim every job exactly once, a delayed one never before its time.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::{Config, Server};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";

const CLAIM: &str = "set jobs {owner: $1, run_at: now() + 60000, attempts: attempts + 1} \
                     where run_at <= now() order run_at limit 1 returning id, kind, run_at";
const ACK: &str = "del jobs where id = $1 and owner = $2 require 1";

struct Node {
    port: u16,
    server: Arc<Server>,
    access: Option<Arc<Access>>,
}

fn start() -> Node {
    start_with(None)
}

fn start_with(policy: Option<&str>) -> Node {
    start_on(Database::new(), policy)
}

/// [`start_with`] over `db`, its hooks registered.
fn start_on(mut db: Database, policy: Option<&str>) -> Node {
    fennec_http::audit::set_delay(0);
    db.execute(
        &fennec_ql::parse_one(
            "create collection jobs (kind text, run_at timestamp @sorted, owner text, \
             attempts int, claimed_at timestamp)",
        )
        .unwrap(),
    )
    .unwrap();
    let access = policy.map(|p| Arc::new(Access::new(SECRET, p).unwrap()));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        max_connections: 0,
        access: access.clone(),
        token: access.as_ref().map(|_| "root".to_string()),
        ..Config::default()
    };
    let db = Arc::new(RwLock::new(db));
    let server = Arc::new(Server::new(db, cfg));
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = Arc::clone(&server);
    std::thread::spawn(move || {
        let _ = s.serve_on(listener);
    });
    Node {
        port,
        server,
        access,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// A keep-alive connection, a worker's.
struct Conn {
    r: BufReader<TcpStream>,
    w: TcpStream,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl Conn {
    fn open(port: u16) -> Conn {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        s.set_nodelay(true).unwrap();
        Conn {
            r: BufReader::new(s.try_clone().unwrap()),
            w: s,
        }
    }

    fn send(&mut self, path: &str, body: &str, headers: &[(&str, &str)]) {
        let mut head = format!("POST {path} HTTP/1.1\r\nHost: localhost\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        self.w.write_all(head.as_bytes()).unwrap();
    }

    fn read(&mut self) -> Answer {
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        let status = line
            .split_whitespace()
            .nth(1)
            .unwrap_or_else(|| panic!("no status line: {line:?}"))
            .parse()
            .unwrap();
        let mut headers = Vec::new();
        let mut len = 0;
        loop {
            let mut h = String::new();
            self.r.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
                headers.push((k.to_string(), v.trim().to_string()));
            }
        }
        let mut body = vec![0; len];
        self.r.read_exact(&mut body).unwrap();
        Answer {
            status,
            headers,
            body: String::from_utf8(body).unwrap(),
        }
    }

    fn post(&mut self, path: &str, body: &str, headers: &[(&str, &str)]) -> Answer {
        self.send(path, body, headers);
        self.read()
    }

    fn query(&mut self, q: &str, params: &str) -> Answer {
        self.post("/query", &line(q, params), &[])
    }

    /// A claim held up to `ms`.
    fn claim(&mut self, owner: &str, ms: u64) -> Answer {
        self.post(
            "/query",
            &line(CLAIM, &format!("[\"{owner}\"]")),
            &[("Fennec-Wait", &ms.to_string())],
        )
    }
}

fn line(q: &str, params: &str) -> String {
    let mut out = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut out, q);
    out.push_str(",\"params\":");
    out.push_str(params);
    out.push('}');
    out
}

/// The rows of a `/query` answer: each row's members by name.
fn rows(body: &str) -> Vec<HashMap<String, Value>> {
    let v = fennec_core::json::parse_json(body).unwrap_or_else(|e| panic!("{body}: {e}"));
    let rows = match v {
        Value::List(rows) => rows,
        Value::Object(m) => match m.into_iter().find(|(k, _)| k == "results") {
            Some((_, Value::List(results))) => match results.into_iter().next() {
                Some(Value::Object(r)) => match r.into_iter().find(|(k, _)| k == "rows") {
                    Some((_, Value::List(rows))) => rows,
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            },
            other => panic!("{body}: {other:?}"),
        },
        other => panic!("{other:?}"),
    };
    rows.into_iter()
        .map(|r| match r {
            Value::Object(m) => m.into_iter().collect(),
            other => panic!("{other:?}"),
        })
        .collect()
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        other => panic!("{other:?}"),
    }
}

fn put(port: u16, kind: &str, run_at: i64) -> i64 {
    let a = Conn::open(port).query(
        "put jobs {kind: $1, run_at: $2, attempts: 0}",
        &format!("[\"{kind}\", {run_at}]"),
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let ids = rows(
        &Conn::open(port)
            .query("get jobs select id order id desc limit 1", "[]")
            .body,
    );
    int(&ids[0]["id"])
}

/// Waits for `n` requests held on `node`, the way a test waits for an
/// event rather than for a time.
fn until_held(node: &Node, n: usize) {
    let t = Instant::now();
    while node.server.waits().held < n {
        assert!(t.elapsed() < Duration::from_secs(20), "{n} never held");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_held_claim_takes_the_job_enqueued() {
    let node = start();
    let port = node.port;
    let held = std::thread::spawn(move || {
        let a = Conn::open(port).claim("w1", 10_000);
        (a, now_ms())
    });
    until_held(&node, 1);
    let at = now_ms();
    let id = put(port, "mail", at - 1);
    let (a, answered) = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    let got = rows(&a.body);
    assert_eq!(got.len(), 1, "{}", a.body);
    assert_eq!(int(&got[0]["id"]), id);
    assert!(a.header("Fennec-Seq").is_some(), "a write's seq: {a:?}");
    // Woken by the put: a claim the put did not wake would have been
    // answered at its wait's end with what it took last, nothing. How soon
    // is the machine's, and printed, not asserted.
    eprintln!("enqueued to answered: {} ms", answered - at);
}

/// The named statements [`a_call_is_held_as_its_body_would_be`] calls.
const STATEMENTS: [&str; 4] = [
    "create statement claim($owner text) public as
       set jobs {owner: $owner, run_at: now() + 60000, attempts: attempts + 1}
       where run_at <= now() order run_at limit 1 returning id, kind, run_at",
    "create statement enqueue($kind text) public as
       insert jobs {kind: $kind, run_at: now(), attempts: 0} returning id",
    "create statement peek() as get jobs select id where run_at <= now() order run_at limit 1",
    "create statement bump($id int, $owner text) public as begin
       set jobs {attempts: attempts + 1} where id = $id;
       set jobs {owner: $owner} where kind = 'never' and run_at <= now()
         order run_at limit 1 returning id
     end",
];

/// A call is held as its body's `set` would be (`Fennec-Wait`), over
/// `POST /_call/<name>` and `/query` alike: its group planned from the body
/// with its argument bound in, woken by the job enqueued. A body that
/// inserts is refused; a call that only reads is answered as it ran; and
/// one whose first `set` wrote and whose last answered no row wrote all
/// the same -- answered at once, its write made once, never run again for
/// the empty answer its last statement gave.
#[test]
fn a_call_is_held_as_its_body_would_be() {
    let node = start();
    let port = node.port;
    let mut c = Conn::open(port);
    for def in STATEMENTS {
        let a = c.query(def, "[]");
        assert_eq!(a.status, 200, "{def}: {}", a.body);
    }
    let mut taken = 0;
    for (path, body) in [
        ("/_call/claim", r#"{"params":{"owner":"w1"}}"#.to_string()),
        ("/query", line("call claim $1", r#"[{"owner":"w2"}]"#)),
    ] {
        let held = std::thread::spawn(move || {
            Conn::open(port).post(path, &body, &[("Fennec-Wait", "10000")])
        });
        until_held(&node, 1);
        let id = put(port, "mail", now_ms() - 1);
        let a = held.join().unwrap();
        assert_eq!(a.status, 200, "{path}: {}", a.body);
        let got = rows(&a.body);
        assert_eq!(got.len(), 1, "{path}: {}", a.body);
        assert_eq!(int(&got[0]["id"]), id, "{path}");
        taken = id;
    }
    let wait = [("Fennec-Wait", "10000")];
    let a = c.post("/_call/enqueue", r#"{"params":{"kind":"x"}}"#, &wait);
    assert_eq!(a.status, 400, "{}", a.body);
    assert!(a.body.contains("`enqueue` inserts"), "{}", a.body);
    let before = node.server.waits();
    let t = Instant::now();
    let a = c.post("/_call/peek", "", &wait);
    assert_eq!(a.status, 200, "{}", a.body);
    let bump = format!(r#"{{"params":{{"id":{taken},"owner":"w3"}}}}"#);
    let a = c.post("/_call/bump", &bump, &wait);
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(rows(&a.body).len(), 0, "{}", a.body);
    // Held, each would have been answered at its wait's end, seconds
    // past this, and the bump run again at every look finding its row.
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let after = node.server.waits();
    assert_eq!((after.looks, after.runs), (before.looks, before.runs));
    let a = c.query(
        "get jobs select attempts where id = $1",
        &format!("[{taken}]"),
    );
    assert_eq!(int(&rows(&a.body)[0]["attempts"]), 2, "{}", a.body);
}

/// A held call is judged before it is asked whether a look can hold it,
/// as its run would judge it: a scoped token granted a call whose body
/// inserts and deletes in an `append-only` collection is told
/// `append-only`'s 403 -- never the 400 naming what the body inserts, which
/// tells a token something of a body it may not read -- and the server's
/// token, which `append-only` does not bind, is told that 400.
#[test]
fn a_held_call_is_judged_before_its_body_is_asked() {
    let node = start_with(Some(
        "jobs  read\njobs  append-only\nrequeue  call  for worker\n",
    ));
    let root = [("Authorization", "Bearer root")];
    let mut c = Conn::open(node.port);
    let def = "create statement requeue($kind text) public scans as begin
                 insert jobs {kind: $kind, run_at: now(), attempts: 0};
                 del jobs where run_at <= now() and kind = $kind
               end";
    let a = c.post("/query", &line(def, "[]"), &root);
    assert_eq!(a.status, 200, "{}", a.body);
    let token = node
        .access
        .as_ref()
        .unwrap()
        .mint(r#"{"sub":"w1","role":"worker"}"#)
        .unwrap();
    let worker = format!("Bearer {token}");
    let body = r#"{"params":{"kind":"mail"}}"#;
    for wait in [None, Some("10000")] {
        let mut headers = vec![("Authorization", worker.as_str())];
        headers.extend(wait.map(|w| ("Fennec-Wait", w)));
        let a = c.post("/_call/requeue", body, &headers);
        assert_eq!(a.status, 403, "{wait:?}: {}", a.body);
        assert!(a.body.contains("append-only"), "{wait:?}: {}", a.body);
        assert!(!a.body.contains("inserts"), "{wait:?}: {}", a.body);
    }
    let a = c.post(
        "/_call/requeue",
        body,
        &[("Authorization", "Bearer root"), ("Fennec-Wait", "10000")],
    );
    assert_eq!(a.status, 400, "{}", a.body);
    assert!(a.body.contains("`requeue` inserts"), "{}", a.body);
    let a = c.post("/query", &line("get jobs count", "[]"), &root);
    assert!(a.body.contains("\"count\":0"), "{}", a.body);
}

/// Time passing with no write wakes it: a delayed job is claimed at its
/// time and not before, and a lease that lapses hands its job on.
///
/// Its time is asserted from below; from above, the job in the answer is
/// the bound: a claim that slept through its time would have been answered
/// at its wait's end with what it took last, nothing. How late it was is
/// printed, from when the claim could first take the job. Bounded at a
/// second from the job's time, it measured the requests before the claim
/// as much as the wake, and at half the wait a run starved at background
/// QoS beside a dozen other tests' loops was answered 9.3 s after the
/// lease lapsed, with the job.
#[test]
fn a_delayed_job_and_a_lapsed_lease_are_claimed_at_their_time() {
    const WAIT: i64 = 10_000;
    let node = start();
    let port = node.port;
    let ready = now_ms() + 300;
    let id = put(port, "mail", ready);
    let mut c = Conn::open(port);
    let sent = now_ms();
    let a = c.claim("w1", WAIT as u64);
    let answered = now_ms();
    let got = rows(&a.body);
    assert_eq!(got.len(), 1, "not woken at its time: {}", a.body);
    assert_eq!(int(&got[0]["id"]), id, "{}", a.body);
    assert!(answered >= ready, "claimed {} ms early", ready - answered);
    let late = answered - ready.max(sent);
    eprintln!("delayed job claimed {late} ms after it could be");

    // w1's lease ends in 250 ms and it never acks: w2 takes the job then.
    let lease = "set jobs {owner: \"w1\", run_at: now() + 250} where id = $1 returning run_at";
    let a = c.query(lease, &format!("[{id}]"));
    assert_eq!(a.status, 200, "{}", a.body);
    let lapses = match &rows(&a.body)[0]["run_at"] {
        Value::Text(t) => fennec_core::time::parse(t).unwrap(),
        Value::Int(n) => *n,
        other => panic!("{other:?}"),
    };
    let sent = now_ms();
    let a = c.claim("w2", WAIT as u64);
    let answered = now_ms();
    let got = rows(&a.body);
    assert_eq!(got.len(), 1, "not woken as the lease lapsed: {}", a.body);
    assert_eq!(int(&got[0]["id"]), id, "{}", a.body);
    assert!(answered >= lapses);
    let late = answered - lapses.max(sent);
    eprintln!("lapsed lease claimed {late} ms after it could be");
    let a = c.query(ACK, &format!("[{id}, \"w2\"]"));
    assert_eq!(a.status, 200, "{}", a.body);
}

/// The wait ends on time, answered as the claim was: no row. Nothing ran
/// meanwhile -- no write, no row's time -- so it slept throughout.
///
/// On time is from below exactly, and from above within seconds, half the
/// longest wait a request may ask: a wait that did not end would hold the
/// claim for good. In a container of three cores beside busy loops 300
/// waits ended 300 to 451 ms after they began, and one beside fifteen
/// other tests' loops 10.7 s after; a canary sleeping 100 ms in such a
/// container overslept by 2.7 s.
#[test]
fn the_wait_ends_on_time_with_no_row_having_run_nothing() {
    let node = start();
    let mut c = Conn::open(node.port);
    let t = Instant::now();
    let a = c.claim("w1", 300);
    let took = t.elapsed();
    eprintln!("a wait of 300 ms answered after {took:?}");
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(a.body, "[]");
    assert!(took >= Duration::from_millis(300), "{took:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");
    let s = node.server.waits();
    assert_eq!((s.held, s.runs), (0, 0), "{s:?}");
    assert!(s.looks <= 1, "{s:?}");
    // A `require` unmet is answered as it was: 412.
    let a = c.post(
        "/query",
        &line(&format!("{CLAIM} require 1"), "[\"w1\"]"),
        &[("Fennec-Wait", "200")],
    );
    assert_eq!(a.status, 412, "{}", a.body);
}

/// A wait that runs out after a write landed since its last run runs once
/// more, so its answer is the database as the wait ended: a held batch
/// reading the round beside its claim answered the round it read when it
/// was held, a wait old, with nothing to say so (the Wickfen spike's
/// loser read `phase: 'play'` after the game was over). One with no write
/// since is not run again: what keeps the end cheap. Mutations: the wait's
/// end answering its last run's always; running again always.
#[test]
fn a_wait_that_runs_out_answers_the_database_as_it_ends() {
    let node = start();
    let port = node.port;
    let mut c = Conn::open(port);
    for q in [
        "create collection rounds (phase text)",
        "put rounds {phase: \"play\"}",
    ] {
        let a = c.query(q, "[]");
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    let batch = format!(
        "{}\n{}\n",
        line(CLAIM, "[\"w\"]"),
        line("get rounds select phase", "[]")
    );
    // The write below must land inside this wait: seconds to spare past a
    // stalled runner, where 300 ms raced it.
    let b = batch.clone();
    let held =
        std::thread::spawn(move || Conn::open(port).post("/batch", &b, &[("Fennec-Wait", "5000")]));
    until_held(&node, 1);
    let before = node.server.waits();
    // A write its claim does not read: no look, no run, until its end.
    let a = c.query("set rounds {phase: \"over\"} where phase = \"play\"", "[]");
    assert_eq!(a.status, 200, "{}", a.body);
    let a = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(
        a.body.contains("\"phase\":\"over\"") && !a.body.contains("play"),
        "{}",
        a.body
    );
    let after = node.server.waits();
    assert_eq!(after.held, 0);
    assert_eq!(after.runs - before.runs, 1, "{before:?} -> {after:?}");
    // Nothing written since: answered as it ran, the same round, and run
    // no more than its first time. Nothing races this wait, so it is short.
    let a = Conn::open(port).post("/batch", &batch, &[("Fennec-Wait", "300")]);
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(a.body.contains("\"phase\":\"over\""), "{}", a.body);
    let s = node.server.waits();
    assert_eq!((s.held, s.runs), (0, after.runs), "{after:?} -> {s:?}");
}

/// A `require` unmet by a statement bound to the write is the binding's
/// refusal, never the writer's: its guard reads what no write to the
/// writer's collection wakes a look for, so it is answered at once, its
/// `reason` the binding's, nothing landed -- never held for the wait.
#[test]
fn a_binding_s_unmet_require_is_answered_at_once() {
    let node = start();
    let mut c = Conn::open(node.port);
    for q in [
        "create collection gate (n int)",
        "create statement gated after set jobs where new.attempts > 2 as \
         get gate select id where n = 1 limit 1 require 1 else 'the gate is shut'",
        "put jobs {kind: 'a', owner: 'w1', attempts: 0}",
    ] {
        let a = c.query(q, "[]");
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    let t = Instant::now();
    let a = c.post(
        "/query",
        &line("set jobs {attempts: 3} where owner = 'w1'", "[]"),
        &[("Fennec-Wait", "30000")],
    );
    let took = t.elapsed();
    assert_eq!(a.status, 412, "{}", a.body);
    assert!(a.body.contains("the gate is shut"), "{}", a.body);
    // Held, it would have answered once the 30 s it asked for had passed.
    assert!(took < Duration::from_secs(15), "{took:?}");
    let s = node.server.waits();
    assert_eq!((s.held, s.runs), (0, 0), "{s:?}");
    let a = c.query("get jobs select attempts", "[]");
    let got: Vec<i64> = rows(&a.body).iter().map(|r| int(&r["attempts"])).collect();
    assert_eq!(got, [0], "{}", a.body);
}

/// Twenty held workers and one job: one gets it, the one held longest, and
/// the job costs one look and one run, not twenty. The rest stay held and
/// take the next jobs, one each, the longest held first.
#[test]
fn one_job_to_many_held_workers_goes_to_one_and_wakes_no_others() {
    let node = start();
    let port = node.port;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut workers = Vec::new();
    for w in 0..20 {
        let tx = tx.clone();
        workers.push(std::thread::spawn(move || {
            let mut c = Conn::open(port);
            let a = c.claim(&format!("w{w}"), 20_000);
            let ids: Vec<i64> = rows(&a.body).iter().map(|r| int(&r["id"])).collect();
            tx.send((w, ids)).unwrap();
        }));
        // In order, so the longest held is known.
        until_held(&node, w + 1);
    }
    let before = node.server.waits();
    let id = put(port, "mail", now_ms() - 1);
    let (w, ids) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!((w, ids), (0, vec![id]), "the longest held takes it");
    // The others stay held: none answers.
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    let after = node.server.waits();
    assert_eq!(after.held, 19);
    assert_eq!(after.runs - before.runs, 1, "{before:?} -> {after:?}");
    // The put woke the group's head, which looked once; its claim woke the
    // next, whose look found nothing.
    assert!(after.looks - before.looks <= 3, "{before:?} -> {after:?}");
    for n in 1..20 {
        let id = put(port, "mail", now_ms() - 1);
        let (w, ids) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!((w, ids), (n, vec![id]));
    }
    for w in workers {
        w.join().unwrap();
    }
    let s = node.server.waits();
    assert_eq!(s.held, 0);
    assert_eq!(s.runs - before.runs, 20, "{s:?}");
}

/// A held claim under an `Idempotency-Key` keeps no key while it writes
/// nothing, and the key with the rows it took once it does: sent again, it
/// is answered those rows and takes none.
#[test]
fn a_held_claim_under_a_key_is_replayed_with_its_rows() {
    let node = start();
    let port = node.port;
    for path in ["/query", "/batch"] {
        let key = format!("claim-{path}");
        let k = key.clone();
        let held = std::thread::spawn(move || {
            Conn::open(port).post(
                path,
                &line(CLAIM, "[\"w1\"]"),
                &[("Fennec-Wait", "10000"), ("Idempotency-Key", &k)],
            )
        });
        until_held(&node, 1);
        let id = put(port, "mail", now_ms() - 1);
        put(port, "mail", now_ms() - 1);
        let a = held.join().unwrap();
        assert_eq!(a.status, 200, "{}", a.body);
        assert_eq!(int(&rows(&a.body)[0]["id"]), id);
        let again = Conn::open(port).post(
            path,
            &line(CLAIM, "[\"w1\"]"),
            &[("Fennec-Wait", "10000"), ("Idempotency-Key", &key)],
        );
        assert_eq!(
            again.header("Idempotent-Replayed"),
            Some("true"),
            "{again:?}"
        );
        assert_eq!(again.body, a.body);
        // The other job is still there to take.
        let a = Conn::open(port).claim("w2", 1000);
        assert_eq!(rows(&a.body).len(), 1, "{}", a.body);
        Conn::open(port).query("del jobs", "[]");
    }
}

/// A held batch: its `set`s and `del`s wrote nothing, so it waits, and
/// runs whole once a look finds a row; a `put` in a held request is
/// refused, as is a time the server cannot place, and a bad header.
#[test]
fn what_may_be_held() {
    let node = start();
    let port = node.port;
    let mut c = Conn::open(port);
    let wait = [("Fennec-Wait", "5000")];
    for (q, why) in [
        ("put jobs {kind: \"x\"}", "writes otherwise"),
        (
            "set jobs {owner: \"w\"} where bucket(run_at, 60000) <= now()",
            "time only",
        ),
        ("set jobs {owner: \"w\"} where run_at = now()", "time only"),
        ("create collection other (x int)", "writes otherwise"),
    ] {
        let a = c.post("/query", &line(q, "[]"), &wait);
        assert_eq!(a.status, 400, "{q}: {}", a.body);
        assert!(a.body.contains(why), "{q}: {}", a.body);
    }
    let a = c.post(
        "/query",
        &line(CLAIM, "[\"w\"]"),
        &[("Fennec-Wait", "soon")],
    );
    assert_eq!(a.status, 400, "{}", a.body);
    // A read is answered at once, as is a claim with `Fennec-After`, whose
    // wait the header is.
    let t = Instant::now();
    let a = c.post("/query", &line("get jobs", "[]"), &wait);
    assert_eq!((a.status, a.body.as_str()), (200, "[]"));
    let a = c.post(
        "/query",
        &line(CLAIM, "[\"w\"]"),
        &[("Fennec-Wait", "5000"), ("Fennec-After", "0")],
    );
    assert_eq!((a.status, a.body.as_str()), (200, "[]"));
    assert!(t.elapsed() < Duration::from_secs(2));

    let batch = format!(
        "{}\n{}\n",
        line("get jobs count", "[]"),
        line(CLAIM, "[\"w\"]")
    );
    let held = std::thread::spawn(move || Conn::open(port).post("/batch", &batch, &wait));
    until_held(&node, 1);
    let id = put(port, "mail", now_ms() - 1);
    let a = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(a.body.contains(&format!("\"id\":{id}")), "{}", a.body);
    assert!(
        a.body.contains("\"count\":1"),
        "run whole, after the put: {}",
        a.body
    );
}

/// A REST write is not held: sent with `Fennec-Wait` it was made at once,
/// and a worker claiming its jobs by `PATCH` span, believing it waited.
/// Refused, but beside `Fennec-After`, whose wait the header is, and for a
/// wait of 0, which asks for none. What is no number of milliseconds is
/// refused wherever it is read: beside `Fennec-After` it was the default 5
/// seconds.
#[test]
fn a_rest_write_is_not_held() {
    let node = start();
    let port = node.port;
    let send = |method: &str, target: &str, body: &str, headers: &[(&str, &str)]| {
        let mut c = Conn::open(port);
        let mut head = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        c.w.write_all(head.as_bytes()).unwrap();
        c.read()
    };
    let id = put(port, "mail", now_ms() - 1);
    let row = format!("/jobs/{id}");
    let set = r#"{"owner":"w"}"#;
    for (method, target, body) in [
        ("PATCH", "/jobs?kind=eq.mail", set),
        ("PATCH", "/jobs/all", set),
        ("PATCH", row.as_str(), set),
        ("DELETE", "/jobs?kind=eq.mail", ""),
        ("POST", "/jobs", r#"{"kind":"x"}"#),
    ] {
        let a = send(method, target, body, &[("Fennec-Wait", "5000")]);
        let words = format!(
            "{{\"error\":\"Fennec-Wait holds a `set` or a `del` sent to /query, /batch or /_call, \
             never a {method} of rows\"}}"
        );
        assert_eq!((a.status, a.body), (400, words), "{method} {target}");
        for wait in ["soon", "-5", "1.5", ""] {
            for after in [&[][..], &[("Fennec-After", "0")]] {
                let mut headers = vec![("Fennec-Wait", wait)];
                headers.extend(after);
                let a = send(method, target, body, &headers);
                assert_eq!(
                    (a.status, a.body.as_str()),
                    (400, "{\"error\":\"Fennec-Wait is milliseconds\"}"),
                    "{method} {target} {headers:?}"
                );
            }
        }
    }
    let read = [("Fennec-After", "0"), ("Fennec-Wait", "soon")];
    let a = send("GET", "/jobs", "", &read);
    assert_eq!(a.status, 400, "{}", a.body);
    let a = send("GET", "/jobs?owner=eq.w&count", "", &[]);
    assert_eq!(a.body, "{\"count\":0}", "nothing was written");
    for headers in [
        &[("Fennec-Wait", "0")][..],
        &[("Fennec-After", "0"), ("Fennec-Wait", "5000")],
    ] {
        let a = send("PATCH", &row, set, headers);
        assert_eq!((a.status, a.body.as_str()), (200, "{\"updated\":1}"));
    }
}

/// A worker's token is woken for its own queue's jobs: another queue's,
/// which its rules do not let it update, leave it held, as the look is its
/// claim under its scope.
#[test]
fn a_worker_token_is_woken_for_its_own_queue_alone() {
    let node = start_with(Some(
        "jobs  read                               where kind = $jwt.queue\n\
         jobs  update(owner, run_at, attempts)    where kind = $jwt.queue   for worker\n",
    ));
    let port = node.port;
    let token = node
        .access
        .as_ref()
        .unwrap()
        .mint(r#"{"sub":"w1","role":"worker","queue":"mail"}"#)
        .unwrap();
    let bearer = format!("Bearer {token}");
    let held = std::thread::spawn(move || {
        Conn::open(port).post(
            "/query",
            &line(CLAIM, "[\"w1\"]"),
            &[("Fennec-Wait", "10000"), ("Authorization", &bearer)],
        )
    });
    until_held(&node, 1);
    let root = [("Authorization", "Bearer root")];
    let enqueue = |kind: &str| {
        let a = Conn::open(port).post(
            "/query",
            &line(
                "put jobs {kind: $1, run_at: $2, attempts: 0}",
                &format!("[\"{kind}\", {}]", now_ms() - 1),
            ),
            &root,
        );
        assert_eq!(a.status, 200, "{}", a.body);
    };
    let before = node.server.waits();
    enqueue("sms");
    enqueue("sms");
    std::thread::sleep(Duration::from_millis(150));
    let s = node.server.waits();
    assert_eq!(s.held, 1, "still held");
    assert_eq!(
        s.runs, before.runs,
        "no run for another queue's jobs: {s:?}"
    );
    enqueue("mail");
    let a = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    let got = rows(&a.body);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["kind"], Value::Text("mail".into()));
}

/// A held worker whose connection closed hands the job on: the next held
/// takes it at once, rather than it leased to no one for a minute.
#[test]
fn a_held_worker_gone_hands_its_job_on() {
    let node = start();
    let port = node.port;
    let mut gone = Conn::open(port);
    gone.send(
        "/query",
        &line(CLAIM, "[\"gone\"]"),
        &[("Fennec-Wait", "20000")],
    );
    until_held(&node, 1);
    let next = std::thread::spawn(move || Conn::open(port).claim("next", 20_000));
    until_held(&node, 2);
    drop(gone);
    let id = put(port, "mail", now_ms() - 1);
    let a = next.join().unwrap();
    assert_eq!(int(&rows(&a.body)[0]["id"]), id, "{}", a.body);
    let a = Conn::open(port).query("get jobs select owner", "[]");
    assert!(a.body.contains("\"next\""), "{}", a.body);
}

/// Panics as the worker `w1` claims a job: a held run's thread unwound, as
/// `fennec-server`'s profile lets a connection's unwind alone.
struct Boom;

impl fennec_core::plugin::Hook for Boom {
    fn name(&self) -> &str {
        "boom"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(
        &self,
        _schema: &fennec_core::schema::Schema,
        _op: fennec_core::plugin::WriteOp,
        doc: &mut Document,
    ) -> Result<()> {
        if doc.get("owner") == Some(&Value::Text("w1".into())) {
            panic!("a held claim's run panicking, as the test means it to");
        }
        Ok(())
    }
}

/// A held claim whose run panics leaves its group as one answered with
/// nothing written, its connection closed unanswered: the server's held
/// count comes back to none, and a claim held after it, of the same shape,
/// takes the next job. Kept, its group waited behind a head that would
/// never run, and every claim of its shape held its whole wait for nothing.
#[test]
fn a_held_claim_whose_run_panics_leaves_its_group() {
    let mut db = Database::new();
    db.registry_mut().register_hook(Arc::new(Boom));
    let node = start_on(db, None);
    let port = node.port;
    let mut panicking = Conn::open(port);
    panicking.send(
        "/query",
        &line(CLAIM, "[\"w1\"]"),
        &[("Fennec-Wait", "60000")],
    );
    until_held(&node, 1);
    let boom = put(port, "mail", now_ms() - 1);
    let mut line_read = String::new();
    let read = panicking.r.read_line(&mut line_read);
    assert!(
        matches!(read, Ok(0)),
        "closed unanswered: {read:?} {line_read:?}"
    );
    // Left as it unwound: none held, which a ticket kept never was.
    let t = Instant::now();
    while node.server.waits().held > 0 {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the panicked claim is held still"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let gone = Conn::open(port).query("del jobs where id = $1", &format!("[{boom}]"));
    assert_eq!(gone.status, 200, "{}", gone.body);
    let next = std::thread::spawn(move || Conn::open(port).claim("w2", 60_000));
    until_held(&node, 1);
    let id = put(port, "mail", now_ms() - 1);
    let a = next.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    let got = rows(&a.body);
    assert_eq!(got.len(), 1, "{}", a.body);
    assert_eq!(int(&got[0]["id"]), id);
}

/// The claim held behind one whose run panics takes the job that run put
/// back, at once: the row is there again, so its group looks without
/// waiting for the next write.
#[test]
fn a_claim_behind_a_panicked_run_takes_the_job_it_put_back() {
    let mut db = Database::new();
    db.registry_mut().register_hook(Arc::new(Boom));
    let node = start_on(db, None);
    let port = node.port;
    let mut panicking = Conn::open(port);
    panicking.send(
        "/query",
        &line(CLAIM, "[\"w1\"]"),
        &[("Fennec-Wait", "60000")],
    );
    until_held(&node, 1);
    // Held after w1, of its shape: second in its group. Its wait is the
    // bound on what must happen; a later write would wake it anyway, so
    // none is made.
    let behind = std::thread::spawn(move || Conn::open(port).claim("w2", 20_000));
    until_held(&node, 2);
    let id = put(port, "mail", now_ms() - 1);
    let mut line_read = String::new();
    let read = panicking.r.read_line(&mut line_read);
    assert!(
        matches!(read, Ok(0)),
        "closed unanswered: {read:?} {line_read:?}"
    );
    let a = behind.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    let got = rows(&a.body);
    assert_eq!(
        got.len(),
        1,
        "the put-back job, not the end of the wait: {}",
        a.body
    );
    assert_eq!(int(&got[0]["id"]), id);
}

/// Many held workers, producers enqueueing ready and delayed jobs, and
/// workers that die holding a job: every job is acked exactly once, a
/// delayed one claimed no earlier than its time, a dead worker's job again
/// after its lease -- in rounds, beside whatever else the machine runs.
#[test]
fn under_load_every_job_is_claimed_once_and_none_before_its_time() {
    const WORKERS: usize = 12;
    const PRODUCERS: usize = 3;
    const PER_PRODUCER: i64 = 150;
    let node = start();
    let port = node.port;
    let claim = "set jobs {owner: $1, run_at: now() + $2, attempts: attempts + 1, \
                 claimed_at: now()} where run_at <= now() order run_at limit 3 \
                 returning id, kind, claimed_at";
    let done = Arc::new(Mutex::new(Vec::<(String, i64)>::new()));
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let workers: Vec<_> = (0..WORKERS)
        .map(|w| {
            let done = Arc::clone(&done);
            let finished = Arc::clone(&finished);
            std::thread::spawn(move || {
                let mut c = Conn::open(port);
                let mut n = 0;
                while !finished.load(std::sync::atomic::Ordering::Acquire) {
                    n += 1;
                    let owner = format!("w{w}:{n}");
                    // One worker in four dies on every fifth claim: its
                    // lease is short, so its jobs come back soon.
                    let dies = w % 4 == 0 && n % 5 == 0;
                    let lease = if dies { 150 } else { 30_000 };
                    let a = c.post(
                        "/query",
                        &line(claim, &format!("[\"{owner}\", {lease}]")),
                        &[("Fennec-Wait", "500")],
                    );
                    assert_eq!(a.status, 200, "{}", a.body);
                    for r in rows(&a.body) {
                        if dies {
                            continue;
                        }
                        let id = int(&r["id"]);
                        let a = c.query(ACK, &format!("[{id}, \"{owner}\"]"));
                        assert_eq!(a.status, 200, "{}", a.body);
                        let claimed = match &r["claimed_at"] {
                            Value::Text(t) => fennec_core::time::parse(t).unwrap(),
                            other => panic!("{other:?}"),
                        };
                        let Value::Text(kind) = &r["kind"] else {
                            panic!("{r:?}")
                        };
                        done.lock().unwrap().push((kind.clone(), claimed));
                    }
                }
            })
        })
        .collect();
    let due = Arc::new(Mutex::new(HashMap::<String, i64>::new()));
    let producers: Vec<_> = (0..PRODUCERS)
        .map(|p| {
            let due = Arc::clone(&due);
            std::thread::spawn(move || {
                let mut c = Conn::open(port);
                for i in 0..PER_PRODUCER {
                    // A third delayed up to 400 ms.
                    let delay = if i % 3 == 0 {
                        (i * 37 + p as i64 * 11) % 400
                    } else {
                        0
                    };
                    let at = now_ms() + delay;
                    let kind = format!("p{p}-{i}");
                    due.lock().unwrap().insert(kind.clone(), at);
                    let a = c.query(
                        "put jobs {kind: $1, run_at: $2, attempts: 0}",
                        &format!("[\"{kind}\", {at}]"),
                    );
                    assert_eq!(a.status, 200, "{}", a.body);
                    if i % 10 == 0 {
                        std::thread::sleep(Duration::from_millis(7));
                    }
                }
            })
        })
        .collect();
    for p in producers {
        p.join().unwrap();
    }
    let total = PRODUCERS as i64 * PER_PRODUCER;
    let t = Instant::now();
    while (done.lock().unwrap().len() as i64) < total {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "{} of {total} acked",
            done.lock().unwrap().len()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    finished.store(true, std::sync::atomic::Ordering::Release);
    for w in workers {
        w.join().unwrap();
    }
    let done = done.lock().unwrap();
    let due = due.lock().unwrap();
    let mut seen = std::collections::HashSet::new();
    let mut late = Vec::new();
    for (kind, claimed) in done.iter() {
        assert!(seen.insert(kind.clone()), "job {kind} acked twice");
        let at = due[kind];
        assert!(
            *claimed >= at,
            "job {kind} claimed {} ms before its time",
            at - claimed
        );
        late.push(claimed - at);
    }
    assert_eq!(seen.len() as i64, total);
    late.sort_unstable();
    eprintln!(
        "claimed after their time: p50 {} ms, p99 {} ms, max {} ms",
        late[late.len() / 2],
        late[late.len() * 99 / 100],
        late[late.len() - 1]
    );
    let left = Conn::open(port).query("get jobs count", "[]");
    assert_eq!(left.body, "[{\"count\":0}]");
    assert_eq!(node.server.waits().held, 0);
}

/// A tenant's held claim holds no gate between its runs: a freeze -- a
/// move's first step -- goes through at once, and the claim stays held and
/// takes the job enqueued after the thaw.
#[test]
fn a_held_claim_holds_no_tenant_against_a_freeze() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-held-tenant-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Arc::new(fennec_http::tenants::Tenants::new(&dir).unwrap());
    tenants.create("acme").unwrap();
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let mut c = Conn::open(port);
    let made = c.post(
        "/t/acme/query",
        &line("create collection jobs (kind text, run_at timestamp @sorted, owner text, attempts int)", "[]"),
        &[],
    );
    assert_eq!(made.status, 200, "{}", made.body);
    let held = std::thread::spawn(move || {
        Conn::open(port).post(
            "/t/acme/query",
            &line(CLAIM, "[\"w1\"]"),
            &[("Fennec-Wait", "10000")],
        )
    });
    let t = Instant::now();
    while tenants.get("acme").unwrap().hub.waits().stats().held == 0 {
        assert!(t.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }
    // The freeze is through while the claim is still held: one that waited
    // for the claim's gate would return only once its wait had ended it.
    // Timed instead (500 ms), it measured how soon the system ran it.
    tenants.freeze("acme").unwrap();
    assert_eq!(tenants.get("acme").unwrap().hub.waits().stats().held, 1);
    tenants.thaw("acme").unwrap();
    let a = c.post(
        "/t/acme/query",
        &line(
            "put jobs {kind: \"mail\", run_at: $1, attempts: 0}",
            &format!("[{}]", now_ms() - 1),
        ),
        &[],
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let a = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(rows(&a.body).len(), 1, "{}", a.body);
    let _ = std::fs::remove_dir_all(dir);
}

/// A write wakes the held claims that read what it wrote, and no others:
/// claims held on `jobs`, each a group of its own as a courier's is, are
/// not looked at by a hundred writes of another collection -- woken by
/// every write, 150 of them took a put beside them from 0.16 to 0.29 ms
/// p50 -- and a write of `jobs` has each look and the one it is for take
/// it.
#[test]
fn a_write_wakes_only_the_claims_reading_what_it_wrote() {
    const N: usize = 8;
    let node = start();
    let port = node.port;
    let a = Conn::open(port).query("create collection positions (x int)", "[]");
    assert_eq!(a.status, 200, "{}", a.body);
    let claim = "set jobs {owner: $1, run_at: now() + 60000} where run_at <= now() and \
                 kind = $2 order run_at limit 1 returning id, kind";
    let held: Vec<_> = (0..N)
        .map(|w| {
            std::thread::spawn(move || {
                Conn::open(port).post(
                    "/query",
                    &line(claim, &format!("[\"w{w}\", \"k{w}\"]")),
                    &[("Fennec-Wait", "20000")],
                )
            })
        })
        .collect();
    until_held(&node, N);
    // Each group's first look, made at once as it is held.
    let t = Instant::now();
    while node.server.waits().looks < N as u64 {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{:?}",
            node.server.waits()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let before = node.server.waits();
    let mut c = Conn::open(port);
    for i in 0..100 {
        let a = c.query("put positions {x: $1}", &format!("[{i}]"));
        assert_eq!(a.status, 200, "{}", a.body);
    }
    let after = node.server.waits();
    assert_eq!(
        (after.looks, after.runs),
        (before.looks, before.runs),
        "a write of another collection woke a held claim"
    );
    for w in 0..N {
        put(port, &format!("k{w}"), now_ms() - 1);
    }
    for (w, h) in held.into_iter().enumerate() {
        let a = h.join().unwrap();
        assert_eq!(a.status, 200, "{}", a.body);
        let got = rows(&a.body);
        assert_eq!(got.len(), 1, "{}", a.body);
        assert_eq!(got[0]["kind"], Value::Text(format!("k{w}")));
    }
    assert!(node.server.waits().looks > after.looks);
}

/// A claim every job matches, a group of each worker's own: its third
/// parameter, a bound every job's `attempts` is under, differs worker by
/// worker as a courier's point does.
const OWN: &str = "set jobs {owner: $1, run_at: now() + 60000, attempts: attempts + 1} \
                   where run_at <= now() and attempts < $2 order run_at limit 1 \
                   returning id, owner";

fn own_claim(port: u16, w: usize) -> std::thread::JoinHandle<Answer> {
    std::thread::spawn(move || {
        Conn::open(port).post(
            "/query",
            &line(OWN, &format!("[\"w{w}\", {}]", 1000 + w)),
            &[("Fennec-Wait", "20000")],
        )
    })
}

/// A job every held claim would take goes to the claim held longest, each
/// a group of its own -- as couriers' claims are -- and is run for once:
/// raced, whichever head ran first took it, and every head that found it
/// ran the request under the write lock for nothing.
#[test]
fn a_job_many_groups_would_take_goes_to_the_one_held_longest() {
    const N: usize = 12;
    let node = start();
    let port = node.port;
    let mut held = Vec::new();
    for w in 0..N {
        held.push(own_claim(port, w));
        // In order, so the longest held is known.
        until_held(&node, w + 1);
    }
    let before = node.server.waits();
    for (w, h) in held.into_iter().enumerate() {
        let id = put(port, "mail", now_ms() - 1);
        let a = h.join().unwrap();
        assert_eq!(a.status, 200, "{}", a.body);
        let got = rows(&a.body);
        assert_eq!(got.len(), 1, "{}", a.body);
        assert_eq!(int(&got[0]["id"]), id, "the claim held longest takes it");
        until_held(&node, N - w - 1);
    }
    let s = node.server.waits();
    assert_eq!(
        s.runs - before.runs,
        N as u64,
        "one run a job: {before:?} -> {s:?}"
    );
    assert_eq!(s.held, 0);
}

/// A burst of jobs to as many claims, each a group of its own, all of
/// which would take the oldest: each is served in the order it came, the
/// oldest job to the claim held longest, and the burst costs a look and a
/// run a claim or so, not a round of every claim's looks a job.
#[test]
fn a_burst_goes_to_held_claims_in_the_order_they_came() {
    const N: usize = 16;
    let node = start();
    let port = node.port;
    let mut held = Vec::new();
    for w in 0..N {
        held.push(own_claim(port, w));
        until_held(&node, w + 1);
    }
    let before = node.server.waits();
    let at = now_ms() - 1000;
    let docs: Vec<String> = (0..N)
        .map(|i| format!("{{kind: \"mail\", run_at: {}, attempts: 0}}", at + i as i64))
        .collect();
    let a = Conn::open(port).query(&format!("put jobs [{}]", docs.join(", ")), "[]");
    assert_eq!(a.status, 200, "{}", a.body);
    let mut ids = Vec::new();
    for h in held {
        let a = h.join().unwrap();
        let got = rows(&a.body);
        assert_eq!(got.len(), 1, "{}", a.body);
        ids.push(int(&got[0]["id"]));
    }
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(
        ids, sorted,
        "the oldest job to the claim held longest, and on"
    );
    let s = node.server.waits();
    assert_eq!(s.runs - before.runs, N as u64, "{before:?} -> {s:?}");
    // Each claim looks for its first bid, and then once as its turn in the
    // line comes; a round of every claim's looks a job would be N * N.
    assert!(
        s.looks - before.looks <= 3 * N as u64,
        "{before:?} -> {s:?}"
    );
}

/// A claim that looked and found nothing does not look again for
/// `LOOK_GAP` however many writes of its queue land, a round of bids
/// waiting for it apart: 300 jobs it cannot take cost it a look a
/// millisecond at most, where ending its gap at every look had it look
/// at every write.
#[test]
fn a_held_claim_looks_once_a_gap_beside_writes_it_cannot_take() {
    let node = start();
    let port = node.port;
    let held = own_claim(port, 0);
    until_held(&node, 1);
    let t = Instant::now();
    while node.server.waits().looks < 1 {
        assert!(t.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
    let before = node.server.waits().looks;
    let began = Instant::now();
    // Eight writers at once, so writes land while it looks.
    let writers: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(move || {
                let mut c = Conn::open(port);
                for _ in 0..100 {
                    let a = c.query(
                        "put jobs {kind: \"other\", run_at: 0, attempts: 99999}",
                        "[]",
                    );
                    assert_eq!(a.status, 200, "{}", a.body);
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    let ms = began.elapsed().as_millis() as u64;
    let looks = node.server.waits().looks - before;
    assert!(looks <= ms + 2, "{looks} looks in {ms} ms");
    put(port, "mail", now_ms() - 1);
    let a = held.join().unwrap();
    assert_eq!(rows(&a.body).len(), 1, "{}", a.body);
}

/// Couriers' claims ordered by distance from their own points, held 3, 1
/// and 2 km from where an order is placed, in that order: the order goes to
/// the nearest, though it was not held longest, and is run for once; the
/// next two orders go to the other two. Raced, whichever ran first took it,
/// the nearest of ten one time in ten.
#[test]
fn an_order_goes_to_the_nearest_claim_held_for_it() {
    let node = start();
    let port = node.port;
    let a = Conn::open(port).query(
        "create collection orders (pickup geo @geo, run_at timestamp @sorted, courier text)",
        "[]",
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let claim = "set orders {courier: $1, run_at: now() + 60000} where run_at <= now() \
                 order distance(pickup, $2) limit 1 returning id, courier";
    let mut held = Vec::new();
    for (w, km) in [3.0, 1.0, 2.0].into_iter().enumerate() {
        let point = format!("[{}, 41.0]", 29.0 + km / 84.0);
        held.push(std::thread::spawn(move || {
            Conn::open(port).post(
                "/query",
                &line(claim, &format!("[\"c{w}\", {point}]")),
                &[("Fennec-Wait", "20000")],
            )
        }));
        until_held(&node, w + 1);
    }
    let before = node.server.waits();
    let place = || {
        let a = Conn::open(port).query(
            "put orders {pickup: [29.0, 41.0], run_at: $1}",
            &format!("[{}]", now_ms() - 1),
        );
        assert_eq!(a.status, 200, "{}", a.body);
    };
    place();
    let nearest = held.remove(1).join().unwrap();
    let got = rows(&nearest.body);
    assert_eq!(got.len(), 1, "{}", nearest.body);
    assert_eq!(got[0]["courier"], Value::Text("c1".into()));
    assert_eq!(node.server.waits().runs - before.runs, 1, "run for once");
    place();
    place();
    for h in held {
        let a = h.join().unwrap();
        assert_eq!(rows(&a.body).len(), 1, "{}", a.body);
    }
}

/// A held `del` whose `in $1` is handed no list, or one past the bound, is
/// refused as it comes -- never held its wait by a test of it that every
/// look answered with an error, finding no row to refuse it over.
#[test]
fn a_held_write_whose_list_is_none_is_refused_at_once() {
    let node = start();
    let mut c = Conn::open(node.port);
    let long: Vec<String> = (0..=100_000).map(|i| format!("\"w{i}\"")).collect();
    let long = format!("[[{}]]", long.join(","));
    for (params, says) in [
        ("[7]", "`in $1` takes a list, and $1 is of type int"),
        (long.as_str(), "more than 100000"),
    ] {
        let a = c.post(
            "/query",
            &line("del jobs where owner in $1", params),
            &[("Fennec-Wait", "30000")],
        );
        assert_eq!(a.status, 400, "{}", a.body);
        assert!(a.body.contains(says), "{}", a.body);
    }
    let s = node.server.waits();
    assert_eq!((s.held, s.runs), (0, 0), "{s:?}");
}
