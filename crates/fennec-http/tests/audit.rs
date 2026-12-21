//! The audit log and the wait after a refusal, over a server in this
//! process. Apart from the other tests: the log and the count of failures
//! are the process's own.
//!
//! Every request here comes from 127.0.0.1, so the tests take turns
//! ([`turn`]), and which count a request moved is read off the count
//! (`would_wait`), a request's time bounded from below only: the sleep is
//! the system's to stretch.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::audit::{self, would_wait};
use fennec_http::replication::Replication;
use fennec_http::tenants::Tenants;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

const ROOT: &str = "root-token";
const LOCAL: Option<IpAddr> = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
/// A token guessed, sent with every request that must verify nothing.
const GUESSED: &str = "Authorization: Bearer guessed\r\n";
const ORIGIN: &str = "Origin: https://app.example\r\n";
const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";

static TURN: Mutex<()> = Mutex::new(());

/// This test's turn at the count of 127.0.0.1, which starts from nothing.
fn turn() -> MutexGuard<'static, ()> {
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    audit::set_delay(50);
    audit::succeeded(LOCAL);
    turn
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn serve(server: Server) -> u16 {
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    port
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fennec-audit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A request with `headers`: its status and the whole answer.
fn ask(port: u16, method: &str, target: &str, headers: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{headers}Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    (out[9..12].parse().unwrap(), out)
}

/// An image's import with `headers`, its head declaring `declared` bytes
/// of body of which only `sent` goes out: its status and the whole
/// answer, read with the rest of the body never sent -- a node reading it
/// would wait for the rest, and no answer would come.
fn unread_import(port: u16, headers: &str, declared: usize, sent: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "PUT /_admin/tenants/copy/file HTTP/1.1\r\nHost: localhost\r\n{headers}\
         Content-Length: {declared}\r\n\r\n"
    )
    .unwrap();
    // A refusal from the head may end the connection under this write.
    let _ = s.write_all(sent.as_bytes());
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    match out.get(9..12).and_then(|c| c.parse().ok()) {
        Some(status) => (status, out),
        None => panic!("no answer while the body was unsent: {out:?}"),
    }
}

/// A case: a request's method, target, headers and body, and its status.
type Case<'a> = (&'a str, &'a str, &'a str, &'a str, u16);

/// Each request, a guessed token in it, answered as its case says -- and
/// the count of the guesses before them left at `held`. Taken for a good
/// token's, as every answer but 401 to a request carrying `Authorization`
/// once was, any of them started it again.
fn verify_nothing(port: u16, cases: &[Case], held: Duration) {
    for &(method, target, headers, body, status) in cases {
        let (got, out) = ask(port, method, target, &format!("{GUESSED}{headers}"), body);
        assert_eq!(got, status, "{method} {target}: {out}");
        assert_eq!(
            would_wait(LOCAL),
            held,
            "{method} {target}, answered {got}, started the count again"
        );
        let head = out.split("\r\n\r\n").next().unwrap_or("");
        assert!(
            !head.to_ascii_lowercase().contains("fennec-verified"),
            "{out}"
        );
    }
}

/// Each request, a good token in it, answered as its case says -- and the
/// count of its kind, grown first, started again: the token was verified,
/// whatever the answer says of the rest of the request. A JWT starts the
/// count of refused JWTs alone (`audit::Kind`).
fn verify(port: u16, cases: &[Case]) {
    for &(method, target, headers, body, status) in cases {
        let kind = match headers.matches('.').count() {
            2 => audit::Kind::Jwt,
            _ => audit::Kind::Token,
        };
        audit::failed_as(LOCAL, kind);
        audit::failed_as(LOCAL, kind);
        assert!(would_wait(LOCAL) >= ms(200));
        let (got, out) = ask(port, method, target, headers, body);
        assert_eq!(got, status, "{method} {target}: {out}");
        assert_eq!(
            would_wait(LOCAL),
            ms(50),
            "{method} {target}, answered {got}: its token was verified"
        );
    }
}

fn call(port: u16, token: Option<&str>, method: &str, target: &str, body: &str) -> u16 {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out[9..12].parse().unwrap()
}

#[test]
fn refusals_wait_and_schema_changes_and_refusals_are_logged() {
    let _turn = turn();
    let dir = scratch("log");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("audit.log");
    fennec_http::audit::open(&log).unwrap();
    // The log is the process's from here: what a test before wrote was
    // written nowhere, and one after writes once this one has read it.

    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        ..Config::default()
    };
    let server = Server::new(Arc::new(RwLock::new(Database::new())), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });

    // Each refusal waits twice as long as the one before.
    let mut waits = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        assert_eq!(call(port, Some("wrong"), "GET", "/_schema", ""), 401);
        waits.push(t.elapsed());
    }
    assert!(waits[0] >= Duration::from_millis(50), "{waits:?}");
    assert!(waits[1] >= Duration::from_millis(100), "{waits:?}");
    assert!(waits[2] >= Duration::from_millis(200), "{waits:?}");
    // The right token starts the count again: the next refusal waits the
    // first wait, and the one after it twice that. (A clock bound on the
    // request itself fails on a slow runner.)
    let body = r#"{"query":"create collection notes (title text)"}"#;
    assert_eq!(call(port, Some(ROOT), "POST", "/query", body), 200);
    assert_eq!(call(port, None, "GET", "/_schema", ""), 401);
    let local = Some("127.0.0.1".parse().unwrap());
    assert_eq!(
        fennec_http::audit::failed(local),
        Duration::from_millis(100)
    );

    // A write is no event; a schema change is, by its shape.
    let put = r#"{"query":"put notes {title: \"a secret title\"}"}"#;
    assert_eq!(call(port, Some(ROOT), "POST", "/query", put), 200);
    let drop = r#"{"query":"drop collection notes"}"#;
    assert_eq!(call(port, Some(ROOT), "POST", "/query", drop), 200);
    // A definition is one statement, its body's `;`s its own: logged whole,
    // never as far as its first `;`.
    let made = r#"{"query":"create collection ledger (n int)"}"#;
    assert_eq!(call(port, Some(ROOT), "POST", "/query", made), 200);
    // Its body on a line of its own, the break escaped: a raw one in a JSON
    // string is refused (docs/design/http.md#escaped-characters).
    let defined = concat!(
        r#"{"query":"create statement bump() public scans as begin\n"#,
        r#"      set ledger {n: n + 1} where n >= 0; get ledger select n end"}"#
    );
    assert_eq!(call(port, Some(ROOT), "POST", "/query", defined), 200);

    // A scoped token's write waking a statement bound to it that no `wake`
    // line grants: 403, the token told no name, and the line naming it for
    // the operator writing the grant. The token checked out: the refusal
    // is of what it may cause, and grows no count.
    let policy = "orders  read,update  for customer\nguarded  wake  for customer\n";
    let access = Arc::new(Access::new(SECRET, policy).unwrap());
    let scoped = serve(Server::new(
        Arc::new(RwLock::new(Database::new())),
        Config {
            addr: "127.0.0.1:0".into(),
            token: Some(ROOT.into()),
            access: Some(Arc::clone(&access)),
            ..Config::default()
        },
    ));
    for q in [
        r#"{"query":"create collection orders (status text)"}"#,
        r#"{"query":"create statement paid after set orders as insert orders_log {o: new.id}"}"#,
    ] {
        let created = r#"{"query":"create collection orders_log (o int)"}"#;
        if q.contains("statement") {
            assert_eq!(call(scoped, Some(ROOT), "POST", "/query", created), 200);
        }
        assert_eq!(call(scoped, Some(ROOT), "POST", "/query", q), 200);
    }
    let put = r#"{"query":"put orders {status: \"open\"}"}"#;
    assert_eq!(call(scoped, Some(ROOT), "POST", "/query", put), 200);
    let customer = access.mint(r#"{"sub":"c","role":"customer"}"#).unwrap();
    let set = r#"{"query":"set orders {status: \"paid\"} where id = 1"}"#;
    let (status, out) = ask(
        scoped,
        "POST",
        "/query",
        &format!("Authorization: Bearer {customer}\r\n"),
        set,
    );
    assert_eq!(status, 403, "{out}");
    assert!(!out.contains("paid`"), "{out}");
    assert_eq!(would_wait(LOCAL), ms(50), "a 403 grows no count");

    // A bound statement's drop and definition name what it binds, which a
    // drop's text does not say; and a binding refusing a scoped writer's
    // granted write: the writer told its status and `reason` alone, the
    // `bound` line naming the binding and the engine's words.
    let dropped = r#"{"query":"drop statement paid"}"#;
    assert_eq!(call(scoped, Some(ROOT), "POST", "/query", dropped), 200);
    let guarded = r#"{"query":"create statement guarded after set orders where new.status = 'void' scans as begin get orders_log select o where o = new.id limit 1 require 1 else 'no log line'; insert orders_log {o: new.id} end"}"#;
    assert_eq!(call(scoped, Some(ROOT), "POST", "/query", guarded), 200);
    let void = r#"{"query":"set orders {status: \"void\"} where id = 1"}"#;
    let (status, out) = ask(
        scoped,
        "POST",
        "/query",
        &format!("Authorization: Bearer {customer}\r\n"),
        void,
    );
    assert_eq!(status, 412, "{out}");
    assert!(out.contains(r#""reason":"no log line""#), "{out}");
    assert!(
        !out.contains("guarded") && !out.contains("orders_log"),
        "{out}"
    );
    assert_eq!(
        would_wait(LOCAL),
        ms(50),
        "a binding's refusal grows no count"
    );

    // A scheduled statement's definition names its schedule, whose texts
    // its shape made parameters; a mark its scheduler finds ahead of the
    // clock is a `clock` line, once a statement and mark.
    let db = Arc::new(RwLock::new(Database::new()));
    db.write().unwrap().allow_schedules();
    let sched = serve(Server::new(
        Arc::clone(&db),
        Config {
            addr: "127.0.0.1:0".into(),
            token: Some(ROOT.into()),
            ..Config::default()
        },
    ));
    for q in [
        r#"{"query":"create collection jobs (n int)"}"#,
        r#"{"query":"create statement nightly at '0 3 * * mon-fri' in 'Europe/Berlin' scans as del jobs where n = 0"}"#,
    ] {
        assert_eq!(call(sched, Some(ROOT), "POST", "/query", q), 200);
    }
    let now = fennec_core::time::now_ms().unwrap();
    let ahead = fennec_http::schedule::pass(&db, now + 5 * 86_400_000);
    assert_eq!(ahead.runs.len(), 1, "{ahead:?}");
    let look = fennec_http::schedule::pass(&db, now);
    assert_eq!(look.ahead.len(), 1, "{look:?}");
    assert!(
        fennec_http::schedule::pass(&db, now).ahead.is_empty(),
        "once"
    );

    // An agent's write on a tenant node: its `mcp` line names the tenant,
    // which a node's log could not say otherwise.
    let tenants = Arc::new(Tenants::new(dir.join("tenants")).unwrap());
    let made = fennec_ql::parse_one("create collection pads (t text)").unwrap();
    (tenants.create("acme").unwrap().db.write().unwrap())
        .execute(&made)
        .unwrap();
    let node = serve(Server::with_tenants(
        tenants,
        Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            mcp: Some(Arc::new(fennec_http::mcp::Options {
                write: true,
                calls_per_sec: 0,
                ..fennec_http::mcp::Options::default()
            })),
            ..Config::default()
        },
    ));
    let write = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"write","arguments":{"statement":"insert pads {t: $1}","params":["x"]}}}"#;
    let (status, out) = ask(
        node,
        "POST",
        "/t/acme/_mcp",
        "MCP-Protocol-Version: 2025-11-25\r\n",
        write,
    );
    assert_eq!(status, 200, "{out}");
    assert!(out.contains(r#""isError":false"#), "{out}");

    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let events: Vec<&str> = lines
        .iter()
        .map(|l| {
            let at = l.find(r#""event":""#).unwrap() + 9;
            &l[at..at + l[at..].find('"').unwrap()]
        })
        .collect();
    assert_eq!(
        events,
        [
            "refused", "refused", "refused", "schema", "refused", "schema", "schema", "schema",
            "schema", "schema", "schema", "unwoken", "schema", "schema", "bound", "schema",
            "schema", "clock", "mcp"
        ],
        "{text}"
    );
    let agent = lines[18];
    for has in [
        r#""tool":"write""#,
        r#""failed":false"#,
        r#""tenant":"acme""#,
    ] {
        assert!(agent.contains(has), "{agent}");
    }
    let unwoken = lines[11];
    assert!(unwoken.contains(r#""binding":"paid""#), "{unwoken}");
    assert!(
        unwoken.contains(r#""reason":"no `wake` line grants it to the token""#),
        "{unwoken}"
    );
    assert!(unwoken.contains(r#""http_status":403"#), "{unwoken}");
    assert!(unwoken.contains(r#""path":"/query""#), "{unwoken}");
    for at in [10, 12, 13] {
        let l = lines[at];
        assert!(l.contains(r#""bound_collection":"orders""#), "{l}");
        assert!(l.contains(r#""bound_events":"set""#), "{l}");
    }
    assert!(
        lines[12].contains(r#""statement":"drop statement paid""#),
        "{}",
        lines[12]
    );
    assert!(!lines[9].contains("bound_collection"), "{}", lines[9]);
    let bound = lines[14];
    assert!(bound.contains(r#""binding":"guarded""#), "{bound}");
    assert!(bound.contains("no log line"), "{bound}");
    assert!(bound.contains(r#""http_status":412"#), "{bound}");
    assert!(bound.contains(r#""path":"/query""#), "{bound}");
    let defined = lines[16];
    assert!(
        defined.contains(r#""schedule":"at '0 3 * * mon-fri' in 'Europe/Berlin'""#),
        "{defined}"
    );
    assert!(defined.contains(r#""statement":"create statement nightly at $1 in $2"#));
    let clock = lines[17];
    assert!(clock.contains(r#""statement":"nightly""#), "{clock}");
    assert!(clock.contains(r#""waits":false"#), "{clock}");
    assert!(clock.contains(r#""level":"warn""#), "{clock}");
    // The scheduler's line is no request's: the rest came over HTTP.
    for l in &lines[..17] {
        let doc = fennec_core::json::parse_object(l).unwrap();
        let field = |k: &str| doc.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert!(
            matches!(field("at"), Some(Value::Text(t)) if t.ends_with('Z')),
            "{l}"
        );
        assert_eq!(field("proto"), Some(Value::Text("http".into())), "{l}");
        assert!(matches!(field("peer"), Some(Value::Text(p)) if p.starts_with("127.0.0.1:")));
    }
    assert!(lines[0].contains(r#""path":"/_schema""#), "{}", lines[0]);
    // A refusal names the check that failed, in the server's words.
    assert!(
        lines[0].contains(r#""reason":"invalid or missing token""#),
        "{}",
        lines[0]
    );
    assert!(lines[3].contains(r#""statement":"create collection notes (title text)""#));
    assert!(lines[5].contains(r#""statement":"drop collection notes""#));
    assert!(
        lines[7].contains(
            r#""statement":"create statement bump() public scans as begin set ledger {n: n + $1} where n >= $2; get ledger select n end""#
        ),
        "{}",
        lines[7]
    );
    assert!(!text.contains("a secret title"), "no write, no literal");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_answer_that_verified_no_token_starts_no_count_again() {
    let _turn = turn();
    let db = Arc::new(RwLock::new(Database::new()));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        cors: Some("*".into()),
        ..Config::default()
    };
    let port = serve(Server::new(Arc::clone(&db), cfg.clone()));
    let scrape = serve(Server::metrics_only(Arc::clone(&db), None, cfg));

    for _ in 0..2 {
        assert_eq!(ask(port, "GET", "/_schema", GUESSED, "").0, 401);
    }
    let held = would_wait(LOCAL);
    assert_eq!(held, ms(200));
    verify_nothing(
        port,
        &[
            ("GET", "/_health", "", "", 200),
            ("OPTIONS", "/query", ORIGIN, "", 204),
            ("GET", "/_studio/", "", "", 404),
            // Its method is refused before its token is looked at.
            ("POST", "/_whoami", "", "", 405),
        ],
        held,
    );
    // A listener of `/_metrics` alone answers the rest 404, unasked.
    verify_nothing(scrape, &[("GET", "/query", "", "", 404)], held);
    // A read waiting for a write is refused for its token before it
    // waits, and counted as any refusal: held first, it was answered 504
    // by the wait's end and counted nothing.
    let after = format!("{GUESSED}Fennec-After: 99\r\nFennec-Wait: 30000\r\n");
    let (got, out) = ask(port, "GET", "/notes", &after, "");
    assert_eq!(got, 401, "{out}");
    assert_eq!(would_wait(LOCAL), held * 2);
    let root = format!("Authorization: Bearer {ROOT}\r\n");
    verify(scrape, &[("GET", "/_metrics", &root, "", 200)]);

    // The server's token is verified whatever the statement then meets.
    let create = r#"{"query":"create collection notes (title text)"}"#;
    assert_eq!(ask(port, "POST", "/query", &root, create).0, 200);
    let insert = r#"{"query":"insert notes {id: 1, title: \"a\"}"}"#;
    assert_eq!(ask(port, "POST", "/query", &root, insert).0, 200);
    verify(
        port,
        &[
            ("POST", "/query", &root, r#"{"query":"get nothere"}"#, 404),
            ("POST", "/query", &root, insert, 409),
            (
                "POST",
                "/query",
                &root,
                r#"{"query":"set notes {title: \"b\"} where id = 99 require 1"}"#,
                412,
            ),
            (
                "POST",
                "/query",
                &root,
                r#"{"query":"get notes where"}"#,
                400,
            ),
            ("GET", "/_whoami", &root, "", 200),
        ],
    );
}

#[test]
fn a_server_that_asks_for_no_token_verifies_none() {
    let _turn = turn();
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        ..Config::default()
    };
    // Open to everyone, but for its replication token: that one guessed,
    // the answers to everything else verified nothing of it.
    let port = serve(
        Server::new(Arc::new(RwLock::new(Database::new())), cfg)
            .with_replication(Replication::new(Some("repl".into()), None, None)),
    );
    for _ in 0..2 {
        assert_eq!(ask(port, "GET", "/_replication/status", GUESSED, "").0, 401);
    }
    let held = would_wait(LOCAL);
    assert_eq!(held, ms(200));
    verify_nothing(
        port,
        &[
            (
                "POST",
                "/query",
                "",
                r#"{"query":"create collection notes (title text)"}"#,
                200,
            ),
            ("GET", "/notes", "", "", 200),
            ("GET", "/_schema", "", "", 200),
            ("GET", "/_whoami", "", "", 200),
            ("GET", "/_metrics", "", "", 200),
            ("GET", "/_stats/statements", "", "", 200),
            ("GET", "/_changes", "", "", 409),
        ],
        held,
    );
    verify(
        port,
        &[(
            "GET",
            "/_replication/status",
            "Authorization: Bearer repl\r\n",
            "",
            200,
        )],
    );
}

#[test]
fn a_tenant_node_starts_a_count_again_on_a_token_it_verified_alone() {
    let _turn = turn();
    let dir = scratch("node");
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    tenants.create("acme").unwrap();
    let access = Arc::new(Access::new(SECRET, "notes  read  where owner = $jwt.sub\n").unwrap());
    let port = serve(Server::with_tenants(
        tenants,
        Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            token: Some("data".into()),
            access: Some(Arc::clone(&access)),
            cors: Some("*".into()),
            // A body past this is refused (413) from its head, before its
            // token is looked at: only an image's import carrying the
            // admin token is read to the import's ceiling, and one
            // carrying a guess is refused (401) from its head.
            max_body: 1024,
            max_import: 1 << 20,
            ..Config::default()
        },
    ));
    // A node with no admin token: `/_admin/` is off, and says so unasked.
    let bare_dir = scratch("bare");
    let bare = serve(Server::with_tenants(
        Arc::new(Tenants::new(&bare_dir).unwrap()),
        Config {
            addr: "127.0.0.1:0".into(),
            token: Some("data".into()),
            ..Config::default()
        },
    ));
    let data = "Authorization: Bearer data\r\n";
    let create = r#"{"query":"create collection notes (owner text, title text)"}"#;
    assert_eq!(ask(port, "POST", "/t/acme/query", data, create).0, 200);

    for _ in 0..2 {
        assert_eq!(ask(port, "GET", "/t/acme/notes", GUESSED, "").0, 401);
    }
    let held = would_wait(LOCAL);
    assert_eq!(held, ms(200));
    let big = format!(r#"{{"query":"get notes","pad":"{}"}}"#, "x".repeat(2048));
    verify_nothing(
        port,
        &[
            ("GET", "/_health", "", "", 200),
            ("OPTIONS", "/t/acme/notes", ORIGIN, "", 204),
            ("GET", "/nosuch", "", "", 404),
            ("GET", "/_studio/", "", "", 404),
            ("POST", "/_whoami", "", "", 405),
            ("POST", "/t/acme/query", "", &big, 413),
        ],
        held,
    );
    verify_nothing(bare, &[("GET", "/_admin/stats", "", "", 404)], held);
    let vera = access.mint(r#"{"sub":"vera","tenant":"acme"}"#).unwrap();
    let elsewhere = access.mint(r#"{"sub":"vera","tenant":"beta"}"#).unwrap();
    let (vera, elsewhere) = (
        format!("Authorization: Bearer {vera}\r\n"),
        format!("Authorization: Bearer {elsewhere}\r\n"),
    );
    // An import carrying anything but the admin token -- a guess, the
    // node's data token, a tenant's JWT, the last two good where they
    // belong -- is a refusal of its token as every other: answered from
    // its head, its body unread, waited out, and counted, each next
    // refusal waiting twice as long. Its head declares the import's
    // ceiling and `big` of it is sent: a node reading the body would wait
    // for the rest, and no answer would come.
    let mut wait = held;
    for auth in [GUESSED, data, vera.as_str()] {
        let (got, out) = unread_import(port, auth, 1 << 20, &big);
        assert_eq!(got, 401, "{auth}{out}");
        wait *= 2;
        assert_eq!(would_wait(LOCAL), wait, "{auth}");
    }
    let adm = "Authorization: Bearer adm\r\n";
    verify(
        port,
        &[
            ("GET", "/t/acme/nothere", data, "", 404),
            ("GET", "/t/nobody/notes", data, "", 404),
            ("GET", "/t/acme/notes", &vera, "", 200),
            // Verified, and bound to another tenant.
            ("GET", "/t/acme/notes", &elsewhere, "", 403),
            ("GET", "/_admin/stats", adm, "", 200),
            ("GET", "/_metrics", adm, "", 200),
            // Carrying the admin token, an import is read past
            // `max_body`, and refused as no image.
            ("PUT", "/_admin/tenants/copy/file", adm, &big, 400),
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&bare_dir);
}

/// A token a key signed, for another audience or issuer, is a refusal
/// like a guessed one -- it waits, and it starts no count again -- on a
/// tenant node's routes too: `/t/<t>/query`, REST, `/_changes`,
/// `/_whoami`, a held write (`Fennec-Wait`) and a read waiting for a write
/// (`Fennec-After`). Only a token for this server starts the count again.
#[test]
fn a_signed_token_for_another_audience_clears_no_wait() {
    use fennec_http::access::Demands;
    let _turn = turn();
    let dir = scratch("whom");
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    tenants.create("acme").unwrap();
    let access = Arc::new(
        Access::new(SECRET, "notes  read,write  where owner = $jwt.sub\n")
            .unwrap()
            .demanding(Demands {
                issuers: vec!["https://idp.example/".into()],
                audiences: vec!["notes-api".into()],
                unbound_tenants: true,
                ..Demands::default()
            }),
    );
    let port = serve(Server::with_tenants(
        tenants,
        Config {
            addr: "127.0.0.1:0".into(),
            token: Some("data".into()),
            access: Some(Arc::clone(&access)),
            ..Config::default()
        },
    ));
    let data = "Authorization: Bearer data\r\n";
    let create = r#"{"query":"create collection notes (owner text, title text)"}"#;
    assert_eq!(ask(port, "POST", "/t/acme/query", data, create).0, 200);

    // Signed by the key, issued for another app of the same provider:
    // minted with its own `iss` and `aud`, which `mint` keeps.
    let other = access
        .mint(r#"{"sub":"vera","tenant":"acme","iss":"https://idp.example/","aud":"billing-api"}"#)
        .unwrap();
    let foreign = access
        .mint(r#"{"sub":"vera","tenant":"acme","iss":"https://evil.example/","aud":"notes-api"}"#)
        .unwrap();
    let mine = access.mint(r#"{"sub":"vera","tenant":"acme"}"#).unwrap();
    let get = r#"{"query":"get notes"}"#;
    let set = r#"{"query":"set notes {title: \"x\"} where owner = \"vera\" require 1"}"#;
    for t in [&other, &foreign] {
        let auth = format!("Authorization: Bearer {t}\r\n");
        let held = format!("{auth}Fennec-Wait: 30000\r\n");
        let after = format!("{auth}Fennec-After: 99\r\nFennec-Wait: 30000\r\n");
        // Each token's count from nothing: six refusals stay below the
        // ceiling (`MOST`), so each one grows it.
        audit::succeeded(LOCAL);
        let mut want = would_wait(LOCAL);
        for (method, target, headers, body) in [
            ("POST", "/t/acme/query", auth.as_str(), get),
            ("GET", "/t/acme/notes", auth.as_str(), ""),
            ("GET", "/t/acme/_changes", auth.as_str(), ""),
            ("GET", "/t/acme/_whoami", auth.as_str(), ""),
            ("POST", "/t/acme/query", held.as_str(), set),
            ("GET", "/t/acme/notes", after.as_str(), ""),
        ] {
            let (got, out) = ask(port, method, target, headers, body);
            assert_eq!(got, 401, "{method} {target}: {out}");
            assert!(
                out.contains("this server takes")
                    && !out.contains("billing")
                    && !out.contains("evil"),
                "{method} {target}: {out}"
            );
            // Counted as a refusal: the wait grew, and was not started
            // again by a token the key signed.
            assert!(
                would_wait(LOCAL) > want,
                "{method} {target}: a signed token for another app cleared the wait"
            );
            want = would_wait(LOCAL);
        }
    }
    let auth = format!("Authorization: Bearer {mine}\r\n");
    verify(port, &[("POST", "/t/acme/query", &auth, get, 200)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ipv6_refusals_count_by_their_64() {
    // Every address of a /64 is its host's to send from: refusals from any
    // of them are one count, and a token verified from any of them starts
    // it again. The next /64 counts apart, as an IPv4 address does.
    let _turn = turn();
    let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
    let (a, b, next) = (
        ip("2001:db8:1:2::1"),
        ip("2001:db8:1:2:ffff:ffff:ffff:fffe"),
        ip("2001:db8:1:3::1"),
    );
    audit::succeeded(a);
    audit::succeeded(next);
    assert_eq!(audit::failed(a), ms(50));
    assert_eq!(audit::failed(b), ms(100), "another address of the /64");
    assert_eq!(would_wait(ip("2001:db8:1:2:1234:5678:9abc:def0")), ms(200));
    assert_eq!(would_wait(next), ms(50), "the next /64 counts apart");
    assert_eq!(would_wait(LOCAL), ms(50));
    audit::succeeded(b);
    assert_eq!(would_wait(a), ms(50), "a token verified in the /64");

    // Through a server, where this machine has IPv6: a refusal from ::1 is
    // counted as its /64's, which ::2 is in too.
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    audit::succeeded(ip("::1"));
    let db = Arc::new(RwLock::new(Database::new()));
    let port = serve(Server::new(
        db,
        Config {
            addr: "[::1]:0".into(),
            token: Some(ROOT.into()),
            ..Config::default()
        },
    ));
    let mut s = TcpStream::connect(("::1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "GET /_schema HTTP/1.1\r\nHost: localhost\r\n{GUESSED}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 401"), "{out}");
    assert_eq!(would_wait(ip("::2")), ms(100), "{out}");
    audit::succeeded(ip("::1"));
}

#[test]
fn a_full_failure_table_keeps_its_counts() {
    // A table holding as many counts as it keeps lets the one refused
    // longest ago go as each new address comes, never every count: an
    // address guessing while ten thousand others are refused keeps its
    // count, where a table cleared whole at 10 000 forgave it.
    let _turn = turn();
    let guessing = Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)));
    let other = |i: usize| Some(IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i as u32)));
    audit::succeeded(guessing);
    assert_eq!(audit::failed(guessing), ms(50));
    for i in 0..audit::ADDRESSES {
        assert_eq!(audit::failed(other(i)), ms(50), "{i}");
        if i % 2_500 == 2_499 {
            audit::failed(guessing);
        }
    }
    // Its five refusals counted: the sixth would wait 50 ms doubled five
    // times.
    assert_eq!(would_wait(guessing), ms(1_600));
    // The table let the address refused longest ago go, and it alone.
    assert_eq!(would_wait(other(0)), ms(50), "the oldest count went");
    assert_eq!(would_wait(other(1)), ms(100), "the next one stayed");
    // One more new address lets the next go.
    audit::failed(other(audit::ADDRESSES));
    assert_eq!(would_wait(other(1)), ms(50));
    assert_eq!(would_wait(other(2)), ms(100));
    assert_eq!(would_wait(guessing), ms(1_600));
    // The test's counts let go, for the tests after it.
    for i in 0..=audit::ADDRESSES {
        audit::succeeded(other(i));
    }
    audit::succeeded(guessing);
}

/// A good JSON Web Token starts again the count of refused tokens of its
/// own kind alone. It started every count of its address again, so the
/// holder of a scoped token guessing the server's or the admin's token
/// sent one request with its own token after each guess, and every guess
/// waited the first wait, never the doubled ones. The server's or the
/// admin's token starts its kind's count again, and a refused JWT's count
/// is started again by a good one, as before.
#[test]
fn a_good_jwt_clears_no_count_of_guesses_at_a_servers_token() {
    let _turn = turn();
    let dir = scratch("kinds");
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    tenants.create("acme").unwrap();
    let access = Arc::new(Access::new(SECRET, "notes  read  where owner = $jwt.sub\n").unwrap());
    let port = serve(Server::with_tenants(
        tenants,
        Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            token: Some("data".into()),
            access: Some(Arc::clone(&access)),
            ..Config::default()
        },
    ));
    let data = "Authorization: Bearer data\r\n";
    let create = r#"{"query":"create collection notes (owner text, title text)"}"#;
    assert_eq!(ask(port, "POST", "/t/acme/query", data, create).0, 200);
    let vera = access.mint(r#"{"sub":"vera","tenant":"acme"}"#).unwrap();
    let good = format!("Authorization: Bearer {vera}\r\n");

    // A guess at the data token, then at the admin's, each followed by a
    // request with the guesser's own good token: the guesses' count grows.
    let mut want = ms(50);
    for target in [
        "/t/acme/notes",
        "/_admin/stats",
        "/t/acme/notes",
        "/_admin/stats",
    ] {
        let (got, out) = ask(port, "GET", target, GUESSED, "");
        assert_eq!(got, 401, "{target}: {out}");
        want *= 2;
        assert_eq!(would_wait(LOCAL), want, "{target}");
        let (got, out) = ask(port, "GET", "/t/acme/notes", &good, "");
        assert_eq!(got, 200, "{out}");
        assert_eq!(
            would_wait(LOCAL),
            want,
            "after {target}: a good JWT started the count of guesses at a token again"
        );
    }
    // The admin's token, verified, starts its kind's count again.
    let adm = "Authorization: Bearer adm\r\n";
    assert_eq!(ask(port, "GET", "/_admin/stats", adm, "").0, 200);
    assert_eq!(would_wait(LOCAL), ms(50));

    // On a server whose one credential is a JWT, a refused one is counted
    // as a JWT's, and a good one starts that count again, as before.
    let jwt_only = serve(Server::new(
        Arc::new(RwLock::new(Database::new())),
        Config {
            addr: "127.0.0.1:0".into(),
            access: Some(Arc::clone(&access)),
            ..Config::default()
        },
    ));
    let mine = format!(
        "Authorization: Bearer {}\r\n",
        access.mint(r#"{"sub":"vera"}"#).unwrap()
    );
    for _ in 0..2 {
        assert_eq!(ask(jwt_only, "GET", "/notes", GUESSED, "").0, 401);
    }
    assert_eq!(would_wait(LOCAL), ms(200));
    let get = r#"{"query":"get notes"}"#;
    let (got, out) = ask(jwt_only, "POST", "/query", &mine, get);
    assert!(got != 401, "{out}");
    assert_eq!(would_wait(LOCAL), ms(50));
    let _ = std::fs::remove_dir_all(&dir);
}
