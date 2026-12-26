//! A tenant's answer asked of its lease as it is ready, over HTTP on one
//! keep-alive connection: what a write whose lease lapsed before its answer
//! is told, and that a request is asked of its own writes alone.

use fennec_core::value::Value;
use fennec_http::lease::Lease;
use fennec_http::tenants::{Replicated, Tenants};
use fennec_http::{Config, Server};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

/// `lapse()`: the lease runs out as a statement works it out -- the race a
/// stop, a suspend or a slow durability makes, made certain.
struct Lapse(Arc<Lease>);

impl fennec_core::plugin::ScalarFn for Lapse {
    fn call(&self, _: &[Value]) -> fennec_core::error::Result<Value> {
        self.0.grant(0, "e1", None).ok();
        Ok(Value::Int(1))
    }
}

struct Node {
    port: u16,
    lease: Arc<Lease>,
    tenants: Arc<Tenants>,
    dir: std::path::PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    fn start(tag: &str) -> Node {
        Node::started(tag, false)
    }

    /// A node keeping each tenant's change stream, as `--replication-token`
    /// on a node does, every write on disk before it is answered.
    fn with_changes(tag: &str) -> Node {
        Node::started(tag, true)
    }

    fn started(tag: &str, changes: bool) -> Node {
        let dir =
            std::env::temp_dir().join(format!("fennec-lease-answers-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tenants = Tenants::new(&dir).unwrap().with_lease();
        let tenants = match changes {
            true => tenants.with_replication(Replicated {
                token: "repl".into(),
                buffer: 1 << 20,
                upstream: None,
                sync_on_write: true,
            }),
            false => tenants,
        };
        let lease = Arc::clone(tenants.lease().unwrap());
        let held = Arc::clone(&lease);
        let tenants = Arc::new(tenants.with_setup(move |db| {
            db.registry_mut()
                .register_fn("lapse", Arc::new(Lapse(Arc::clone(&held))))
        }));
        let mut node = Node {
            port: 0,
            lease,
            tenants: Arc::clone(&tenants),
            dir,
        };
        node.grant();
        tenants.create("acme").unwrap();
        let cfg = Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            sync_on_write: changes,
            ..Config::default()
        };
        let server = Server::with_tenants(tenants, cfg);
        let listener = server.bind().unwrap();
        node.port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let _ = server.serve_on(listener);
        });
        node
    }

    fn grant(&self) {
        assert!(self
            .lease
            .grant(60_000, "e1", Some(vec!["acme".into()]))
            .is_ok());
    }
}

/// One keep-alive connection, requests one after another, as a router's
/// pooled connection carries them.
struct Conn {
    reader: BufReader<TcpStream>,
    out: TcpStream,
}

struct Answer {
    status: u16,
    headers: Vec<String>,
    body: String,
}

impl Conn {
    fn open(port: u16) -> Conn {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        Conn {
            out: s.try_clone().unwrap(),
            reader: BufReader::new(s),
        }
    }

    fn send(&mut self, method: &str, target: &str, admin: bool, body: &str) -> Answer {
        let auth = match admin {
            true => "Authorization: Bearer adm\r\n",
            false => "",
        };
        self.send_with(method, target, auth, body)
    }

    /// A request with the header lines `extra`, each ending `\r\n`.
    fn send_with(&mut self, method: &str, target: &str, extra: &str, body: &str) -> Answer {
        let head = format!(
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{extra}Content-Length: {}\r\n\r\n",
            body.len()
        );
        self.out.write_all(head.as_bytes()).unwrap();
        self.out.write_all(body.as_bytes()).unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut headers = Vec::new();
        let mut len = 0;
        loop {
            let mut h = String::new();
            self.reader.read_line(&mut h).unwrap();
            let h = h.trim_end().to_string();
            if h.is_empty() {
                break;
            }
            if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap();
            }
            headers.push(h);
        }
        let mut body = vec![0u8; len];
        self.reader.read_exact(&mut body).unwrap();
        Answer {
            status,
            headers,
            body: String::from_utf8(body).unwrap(),
        }
    }

    fn query(&mut self, q: &str) -> Answer {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, q);
        body.push('}');
        self.send("POST", "/t/acme/query", false, &body)
    }

    fn batch(&mut self, lines: &[&str]) -> Answer {
        let lines: Vec<String> = lines
            .iter()
            .map(|q| {
                let mut line = String::from("{\"query\":");
                fennec_core::json::escape_into(&mut line, q);
                line.push('}');
                line
            })
            .collect();
        self.send("POST", "/t/acme/batch", false, &lines.join("\n"))
    }
}

/// A `/batch` holding a compact runs each statement on its own: a put
/// lands, the read after it lapses the lease, and the put after that is
/// refused by the fence. Told to come back (503, `Retry-After`) as if
/// nothing had landed, and with no `completed` or `at`, a client sent the
/// batch again; it is answered as a write whose outcome is unknown, where
/// it got to with it, and where the write left the database in the body --
/// not in `Fennec-Seq`, which a client takes as its own position.
#[test]
fn a_batch_refused_after_a_write_landed_says_the_outcome_is_unknown() {
    let n = Node::start("batch");
    let mut c = Conn::open(n.port);
    assert_eq!(c.query("create collection notes (title text)").status, 200);
    let late = c.batch(&[
        "compact notes",
        "put notes {title: \"b\"}",
        "get notes select lapse() as l limit 1",
        "put notes {title: \"c\"}",
    ]);
    assert_eq!(late.status, 500, "{}", late.body);
    for part in [
        r#""outcome":"unknown""#,
        r#""completed":3"#,
        r#""at":3"#,
        r#""seq":"#,
        "a lease and a tenth",
    ] {
        assert!(late.body.contains(part), "{part} in {}", late.body);
    }
    assert!(
        !late
            .headers
            .iter()
            .any(|h| h.to_ascii_lowercase().starts_with("fennec-seq")),
        "{:?}",
        late.headers
    );
    // b is in the file, c is not.
    n.grant();
    let b = c.query("get notes where title = \"b\" count");
    assert!(b.body.contains(r#""count":1"#), "{}", b.body);
    let none = c.query("get notes where title = \"c\" count");
    assert!(none.body.contains(r#""count":0"#), "{}", none.body);
}

/// A call by its path is asked of the lease as every write is: one whose
/// lease lapses while its body runs is put back by the engine's fence at
/// its block's landing and told to come back (503, `Retry-After`), nothing
/// of it in the file; and one under a lease still lapsed is told the same.
#[test]
fn a_call_whose_lease_lapses_as_it_runs_is_told_to_come_back() {
    let n = Node::start("call");
    let mut c = Conn::open(n.port);
    for q in [
        "create collection notes (title text @hash)",
        "create statement stamp($t text) public as begin
           insert notes {title: $t};
           get notes select lapse() as l where title = $t limit 1
         end",
    ] {
        let a = c.query(q);
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    let body = r#"{"params":{"t":"a"}}"#;
    for attempt in ["lapsing", "lapsed"] {
        let a = c.send("POST", "/t/acme/_call/stamp", false, body);
        assert_eq!(a.status, 503, "{attempt}: {}", a.body);
        assert!(
            a.headers
                .iter()
                .any(|h| h.to_ascii_lowercase().starts_with("retry-after")),
            "{attempt}: {:?}",
            a.headers
        );
    }
    n.grant();
    let none = c.query("get notes count");
    assert!(none.body.contains(r#""count":0"#), "{}", none.body);
}

/// A call to a frozen tenant, or to one whose lease lapsed, is told to come
/// back (503, `Retry-After`) before it is judged, whichever way it came:
/// judged against this copy's definitions, an old primary after a failover
/// answered 404 for a statement only the new primary holds, or 400 for the
/// arguments its new version takes. A call whose statement this copy holds
/// and reads is a read, answered as a `get` is (slice 5). A marked read
/// passes the freeze and is judged, as a read-only server judges it -- 404,
/// then the 403 of a write -- and once the tenant takes writes again each
/// call is judged as before.
#[test]
fn a_call_to_a_frozen_or_lapsed_tenant_is_told_to_come_back_unjudged() {
    let n = Node::start("call-unjudged");
    let mut c = Conn::open(n.port);
    for q in [
        "create collection notes (title text)",
        "create statement stamp($t text) public as insert notes {title: $t}",
        "create statement titles() as get notes select title",
    ] {
        let a = c.query(q);
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    // `ghost` this copy does not hold; `stamp` with an argument it takes not.
    let calls = [("ghost", "{}"), ("stamp", r#"{"t":"a","at":1}"#)];
    let ask = |c: &mut Conn, why: &str| {
        for (name, params) in calls {
            let body = format!(r#"{{"params":{params}}}"#);
            let path = format!("/t/acme/_call/{name}");
            let a = c.send("POST", &path, false, &body);
            told_to_come_back(&a, &format!("{why}: {path}"));
            let line = format!(r#"{{"query":"call {name} $1","params":[{params}]}}"#);
            for route in ["query", "batch"] {
                let a = c.send("POST", &format!("/t/acme/{route}"), false, &line);
                told_to_come_back(&a, &format!("{why}: /{route} {name}"));
            }
        }
        // A call whose statement this copy holds and reads is a read, which
        // a freeze and a lapsed lease let through as they let a `get`.
        let line = r#"{"query":"call titles"}"#;
        for (path, body) in [("_call/titles", ""), ("query", line), ("batch", line)] {
            let a = c.send("POST", &format!("/t/acme/{path}"), false, body);
            assert_eq!(a.status, 200, "{why}: {path}: {}", a.body);
        }
    };
    n.tenants.freeze("acme").unwrap();
    ask(&mut c, "frozen");
    let marked = "Fennec-Read: replica\r\n";
    let a = c.send_with("POST", "/t/acme/_call/ghost", marked, "");
    assert_eq!(a.status, 404, "{}", a.body);
    let a = c.send_with(
        "POST",
        "/t/acme/_call/stamp",
        marked,
        r#"{"params":{"t":"a"}}"#,
    );
    assert_eq!(a.status, 403, "{}", a.body);
    assert!(
        a.body.contains("Fennec-Read: replica only reads"),
        "{}",
        a.body
    );
    n.tenants.thaw("acme").unwrap();
    assert!(n.lease.grant(0, "e1", None).is_ok());
    ask(&mut c, "lapsed");
    n.grant();
    for ((name, params), want) in calls.into_iter().zip([404, 400]) {
        let body = format!(r#"{{"params":{params}}}"#);
        let a = c.send("POST", &format!("/t/acme/_call/{name}"), false, &body);
        assert_eq!(a.status, want, "{name}: {}", a.body);
    }
    let none = c.query("get notes count");
    assert!(none.body.contains(r#""count":0"#), "{}", none.body);
}

/// A key a writing call kept, sent again once its statement was made to
/// read, is answered the write's kept answer by the read path (`read_call`)
/// -- the write's answer, asked of the lease as every write's is. Under a
/// lapsed lease it is the 500 of an unknown outcome: answered as a read's,
/// the kept 200 told its client the write was made where the tenant may
/// have been failed over without it -- sent marked a read too, which runs
/// read-only with no question of the lease. Under a freeze, the lease holding,
/// it is the kept answer: its block landed before the freeze, so in the
/// export. Once the lease is granted again, the kept answer.
#[test]
fn a_write_replayed_by_a_call_made_to_read_is_asked_of_the_lease() {
    let n = Node::start("replayed-call");
    let mut c = Conn::open(n.port);
    for q in [
        "create collection notes (title text)",
        "create statement stamp() public as insert notes {title: \"a\"}",
    ] {
        let a = c.query(q);
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    let key = "Idempotency-Key: stamp-1\r\n";
    let call = |c: &mut Conn| c.send_with("POST", "/t/acme/_call/stamp", key, "");
    let replayed = |a: &Answer| {
        a.headers
            .iter()
            .any(|h| h.to_ascii_lowercase().starts_with("idempotent-replayed"))
    };
    let made = call(&mut c);
    assert_eq!(made.status, 200, "{}", made.body);
    for q in [
        "drop statement stamp",
        "create statement stamp() public as get notes count",
    ] {
        let a = c.query(q);
        assert_eq!(a.status, 200, "{q}: {}", a.body);
    }
    n.tenants.freeze("acme").unwrap();
    let frozen = call(&mut c);
    assert_eq!(
        (frozen.status, replayed(&frozen), &frozen.body),
        (200, true, &made.body)
    );
    n.tenants.thaw("acme").unwrap();
    assert!(n.lease.grant(0, "e1", None).is_ok());
    let lapsed = call(&mut c);
    assert_eq!(lapsed.status, 500, "{}", lapsed.body);
    assert!(
        lapsed.body.contains(r#""outcome":"unknown""#),
        "{}",
        lapsed.body
    );
    // Marked a read, as an SDK reading near sends a call, it runs
    // read-only past the lease's question -- and is still the write's
    // answer, asked of the lease all the same.
    let marked = format!("{key}Fennec-Read: replica\r\n");
    let marked = c.send_with("POST", "/t/acme/_call/stamp", &marked, "");
    assert_eq!(marked.status, 500, "{}", marked.body);
    assert!(
        marked.body.contains(r#""outcome":"unknown""#),
        "{}",
        marked.body
    );
    n.grant();
    let again = call(&mut c);
    assert_eq!(
        (again.status, replayed(&again), &again.body),
        (200, true, &made.body)
    );
    let one = c.query("get notes count");
    assert!(one.body.contains(r#""count":1"#), "{}", one.body);
}

/// A kept answer given where its body is refused as it is read -- an older
/// release took it -- is the write's too: asked of the lease, the kept 200 is
/// `outcome: unknown` once it lapsed, and the answer again under the next.
#[test]
fn a_write_replayed_before_its_refusal_is_asked_of_the_lease() {
    let n = Node::start("replayed-unread");
    let mut c = Conn::open(n.port);
    let made = c.query("create collection notes (title text)");
    assert_eq!(made.status, 200, "{}", made.body);
    let key = "Idempotency-Key: note-1\r\n";
    let body = r#"{"query":"insert notes {title: 'a'}","params":["spare"]}"#;
    let took = body.replace(r#","params":["spare"]"#, "");
    let made = c.send_with("POST", "/t/acme/query", key, &took);
    assert_eq!(made.status, 200, "{}", made.body);
    // The hash of the request that release was sent.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in ["POST", "/t/acme/query", body] {
        for b in part.bytes().chain([0xff]) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    let its = "set _idempotency {request: $1} require 1";
    let its = fennec_ql::parse_one(its).unwrap();
    let t = n.tenants.get("acme").unwrap();
    let request = [Value::Int(h as i64)];
    t.db.write().unwrap().execute_with(&its, &request).unwrap();
    let mut sent = || c.send_with("POST", "/t/acme/query", key, body);
    assert_eq!((sent().status, sent().body), (200, made.body.clone()));
    assert!(n.lease.grant(0, "e1", None).is_ok());
    let lapsed = sent();
    assert_eq!(lapsed.status, 500, "{}", lapsed.body);
    let unknown = r#""outcome":"unknown""#;
    assert!(lapsed.body.contains(unknown), "{}", lapsed.body);
    n.grant();
    assert_eq!((sent().status, sent().body), (200, made.body));
}

/// A request is asked of its own writes alone: the schema a router applies
/// through the admin route is answered on a path that counts no statement,
/// which cleared what a request wrote, so the read after it on the same
/// connection -- a router's pooled one -- was taken for a write once its
/// lease lapsed under it, and answered 500 as one that landed.
#[test]
fn a_read_after_an_admin_schema_on_one_connection_is_a_read() {
    let n = Node::start("schema");
    let mut c = Conn::open(n.port);
    assert_eq!(c.query("create collection notes (title text)").status, 200);
    assert_eq!(c.query("put notes {title: \"a\"}").status, 200);
    let schema = c.send(
        "POST",
        "/_admin/tenants/acme/schema",
        true,
        r#"{"format":1,"fennecql":"create collection other (x int)"}"#,
    );
    assert_eq!(schema.status, 200, "{}", schema.body);
    let read = c.query("get notes select lapse() as l limit 1");
    assert_eq!(read.status, 200, "{}", read.body);
}

/// `/t/acme/_changes/consumers/<name>` on a connection of its own.
fn consumer(port: u16, method: &str, name: &str, body: &str) -> Answer {
    Conn::open(port).send(
        method,
        &format!("/t/acme/_changes/consumers/{name}"),
        false,
        body,
    )
}

fn told_to_come_back(a: &Answer, what: &str) {
    assert_eq!(a.status, 503, "{what}: {}", a.body);
    assert!(
        a.headers
            .iter()
            .any(|h| h.to_ascii_lowercase().starts_with("retry-after:")),
        "{what}: {:?}",
        a.headers
    );
}

/// What a consumer's writes leave behind: each consumer and its place.
fn consumers(port: u16) -> String {
    let list = Conn::open(port).send("GET", "/t/acme/_changes/consumers", false, "");
    assert_eq!(list.status, 200, "{}", list.body);
    list.body
}

/// A consumer's make, move and let-go are the tenant's writes, held
/// against a move's freeze as every write is: while the tenant is frozen
/// each is told to come back (503), and none lands. Run past the gate, one
/// sent during a move landed on the source after its export and was lost
/// at the flip -- a make lost so was made again later at the last write on
/// disk, past every write in between.
#[test]
fn a_consumer_write_is_told_to_come_back_while_its_tenant_is_moved() {
    let n = Node::with_changes("consumer-frozen");
    let mut c = Conn::open(n.port);
    assert_eq!(c.query("create collection notes (title text)").status, 200);
    assert_eq!(consumer(n.port, "POST", "sink", "").status, 201);
    let before = consumers(n.port);
    n.tenants.freeze("acme").unwrap();
    for (method, name, body) in [
        ("POST", "sink", ""),
        ("POST", "other", ""),
        ("PATCH", "sink", "{\"since\": 0}"),
        ("DELETE", "sink", ""),
    ] {
        told_to_come_back(
            &consumer(n.port, method, name, body),
            &format!("{method} {name}"),
        );
    }
    // A read is a read, frozen or not.
    assert_eq!(consumers(n.port), before);
    n.tenants.thaw("acme").unwrap();
    assert_eq!(consumers(n.port), before, "nothing landed while frozen");
    assert_eq!(consumer(n.port, "POST", "other", "").status, 201);
}

/// Under a lapsed lease a consumer's write is told to come back (503), as
/// every write of the tenant's is: the node may no longer be the tenant's.
/// A make of a consumer that is there writes nothing, and was answered 200
/// by such a node; a move past nothing writes nothing either.
#[test]
fn a_consumer_write_under_a_lapsed_lease_is_told_to_come_back() {
    let n = Node::with_changes("consumer-lapsed");
    let mut c = Conn::open(n.port);
    assert_eq!(c.query("create collection notes (title text)").status, 200);
    let made = consumer(n.port, "POST", "sink", "");
    assert_eq!(made.status, 201, "{}", made.body);
    let before = consumers(n.port);
    assert!(n.lease.grant(0, "e1", None).is_ok());
    for (method, body) in [("POST", ""), ("PATCH", "{\"since\": 1}"), ("DELETE", "")] {
        told_to_come_back(&consumer(n.port, method, "sink", body), method);
    }
    n.grant();
    assert_eq!(consumers(n.port), before, "nothing landed under the lapse");
    let moved = consumer(n.port, "PATCH", "sink", "{\"since\": 0}");
    assert_eq!(moved.status, 200, "{}", moved.body);
}
