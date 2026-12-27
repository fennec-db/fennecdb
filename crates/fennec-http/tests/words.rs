//! What a refusal says (`docs/design/http.md#a-refusals-words`): that a
//! thing is not there and that it is there already are told apart by the
//! words alone, at every way in, for whoever prints an error's text and no
//! status; and a sentence is told as it is, by no kind that is false of it.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::mcp::Options;
use fennec_http::replication::{Feed, Replication};
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";
const POLICY: &str = "notes  read,insert,delete
log, tally  call
noted, twice  wake
";
const SCHEMA: [&str; 10] = [
    "create collection notes (title text, n int @hash)",
    "insert notes {title: 'a', n: 0}",
    "create collection logs (line text)",
    "create collection seen (n int @unique)",
    "create collection twos (n int)",
    "insert seen {n: 2}",
    "create statement log($line text) public as insert logs {line: $line}",
    "create statement tally() public as get notes select count(*) as n",
    "create statement noted after insert notes as insert seen {n: new.n}",
    "create statement twice after del notes as insert twos {n: old.n}",
];

struct Node {
    port: u16,
    access: Arc<Access>,
    db: Arc<RwLock<Database>>,
}

/// A server with everything on that says a thing is not there: MCP and the
/// change feed beside the routes.
fn start() -> Node {
    fennec_http::audit::set_delay(0);
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let db = Arc::new(RwLock::new(Database::new()));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        access: Some(Arc::clone(&access)),
        mcp: Some(Arc::new(Options {
            write: true,
            ..Options::default()
        })),
        ..Config::default()
    };
    let feed = Feed::new(1 << 20);
    let server = Server::new(Arc::clone(&db), cfg).with_replication(Replication::new(
        None,
        Some(feed),
        None,
    ));
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let node = Node { port, access, db };
    for s in SCHEMA {
        let (status, body) = node.query(ROOT, s);
        assert_eq!(status, 200, "{s}: {body}");
    }
    node
}

impl Node {
    fn send(&self, token: &str, method: &str, target: &str, body: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(
            s,
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (_, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        (out[9..12].parse().unwrap(), body.to_string())
    }

    fn query(&self, token: &str, q: &str) -> (u16, String) {
        self.send(token, "POST", "/query", &line(q))
    }

    /// `drop`s a collection as the server's own writers do, which mark what
    /// depends on it broken where a statement's `drop` is refused.
    fn lose(&self, collection: &str) {
        let s = fennec_ql::parse_one(&format!("drop collection {collection}")).unwrap();
        let mut db = self.db.write().unwrap();
        db.internally(|db| db.execute(&s)).unwrap();
    }
}

fn line(q: &str) -> String {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    body
}

/// The text under `names`, one inside another, in a body.
fn at(body: &str, names: &[&str]) -> String {
    let mut v = fennec_core::json::parse_json(body).unwrap_or_else(|e| panic!("{e}: {body}"));
    for name in names {
        let Value::Object(members) = v else {
            panic!("no `{name}` in {body}")
        };
        let found = members.into_iter().find(|(k, _)| k == name);
        v = found.unwrap_or_else(|| panic!("no `{name}` in {body}")).1;
    }
    match v {
        Value::Text(t) => t,
        other => panic!("{names:?} of {body} is {other:?}"),
    }
}

/// A 404's words were ``collection `note` `` and a 409's ``collection
/// `notes` ``: which of the two it was, whoever printed an error's words
/// alone could not say, and every SDK's error prints those. Each way in says
/// it now, in the words a batch says it in.
#[test]
fn a_refusal_says_whether_it_is_not_there_or_there_already() {
    let node = start();
    let ada = node.access.mint(r#"{"sub":"ada"}"#).unwrap();
    let missing = "not found: collection `note`";
    for (q, status, words) in [
        ("get note", 404, missing),
        ("drop collection note", 404, missing),
        (
            "create collection notes (a int)",
            409,
            "already exists: collection `notes`",
        ),
        ("get notes where nope = 1", 404, "not found: field `nope`"),
        (
            "insert notes {nope: 1}",
            404,
            "not found: field `nope` in collection `notes`",
        ),
        (
            "create index on notes (n) @hash",
            409,
            "already exists: an index on field `n`",
        ),
        ("call pay('x')", 404, "not found: statement `pay`"),
        ("drop statement pay", 404, "not found: statement `pay`"),
    ] {
        let (got, body) = node.query(ROOT, q);
        assert_eq!((got, at(&body, &["error"])), (status, words.into()), "{q}");
        let (got, body) = node.send(ROOT, "POST", "/batch", &line(q));
        assert_eq!((got, at(&body, &["error"])), (status, words.into()), "{q}");
    }
    let twice = r#"{"format":1,"fennecql":"create collection a (x int, y int)
        create index on a (x, y) @sorted  create index on a (x, y) @sorted"}"#
        .replace('\n', " ");
    for (method, target, body, status, words) in [
        ("GET", "/note", "", 404, missing),
        ("POST", "/note", "{\"title\":\"a\"}", 404, missing),
        ("GET", "/note/changes", "", 404, missing),
        (
            "GET",
            "/notes/9",
            "",
            404,
            "not found: row 9 in collection `notes`",
        ),
        (
            "GET",
            "/notes?nope=eq.1",
            "",
            404,
            "not found: field `nope` in collection `notes`",
        ),
        ("POST", "/_call/pay", "", 404, "not found: statement `pay`"),
        ("GET", "/a/b/c", "", 404, "not found: path `/a/b/c`"),
        (
            "GET",
            "/_changes/a/b",
            "",
            404,
            "not found: path `/_changes/a/b`",
        ),
        (
            "POST",
            "/_schema/apply",
            &twice,
            409,
            "already exists: an index on `a` (x, y)",
        ),
    ] {
        let (got, body) = node.send(ROOT, method, target, body);
        let got = (got, at(&body, &["error"]));
        assert_eq!(got, (status, words.into()), "{method} {target}");
    }
    // To a scoped token, one it is granted nothing on is one not there.
    for c in ["note", "logs", "_idempotency"] {
        let (got, body) = node.query(&ada, &format!("get {c}"));
        let words = format!("not found: collection `{c}`");
        assert_eq!((got, at(&body, &["error"])), (404, words), "{c}");
    }
    // An agent reads the tool's text alone.
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query",
        "arguments":{"query":"get note"}}}"#;
    let (got, body) = node.send(ROOT, "POST", "/_mcp", call);
    assert_eq!(got, 200, "{body}");
    assert_eq!(
        at(&body, &["result", "structuredContent", "error"]),
        missing
    );
    let text = format!(r#""content":[{{"type":"text","text":"{missing}"}}]"#);
    assert!(body.contains(&text), "{body}");
}

/// A field named twice in one `create` is no statement, as `(id int, id
/// int)` is none, and nothing it names is there: it was told that something
/// already exists, by a 409 where the schema came whole. The field an
/// `alter` adds and the collection holds is there, and is a 409 still.
#[test]
fn a_field_named_twice_in_a_create_is_no_conflict() {
    let node = start();
    let twice = "create collection a (x int, x int)";
    let whole = r#"{"format":1,"fennecql":"create collection a (x int, x int)"}"#;
    let error = |(status, body): (u16, String)| (status, at(&body, &["error"]));
    for (got, words) in [
        (node.query(ROOT, twice), "query error: duplicate field `x`"),
        (
            node.send(ROOT, "POST", "/batch", &line(twice)),
            "batch line 1: query error: duplicate field `x`",
        ),
        (
            node.send(ROOT, "POST", "/_schema/apply", whole),
            "duplicate field `x`",
        ),
    ] {
        assert_eq!(error(got), (400, words.into()));
    }
    assert_eq!(
        error(node.query(ROOT, "alter collection notes add n int")),
        (409, "already exists: duplicate field `n`".into())
    );
}

/// Three refusals of the two kinds are sentences, whose kind before them
/// says what is not so: "already exists" of a statement that is broken, of a
/// write that would wake one, and of a write a binding refused, which a
/// scoped token is told no more of. They go out as they are.
#[test]
fn a_sentence_takes_no_kind_before_it() {
    let node = start();
    let ada = node.access.mint(r#"{"sub":"ada"}"#).unwrap();
    let told = |token: &str, q: &str| {
        let (status, body) = node.query(token, q);
        (status, at(&body, &["error"]))
    };
    // A binding's own refusal: the server's token is told which, and the
    // engine's words after it.
    assert_eq!(
        told(ROOT, "insert notes {n: 2}"),
        (
            409,
            "bound statement `noted`, after `insert` on `notes`, refused this write: `seen.n` is \
             unique, and document 1 holds 2 already"
                .into()
        )
    );
    assert_eq!(
        told(&ada, "insert notes {n: 2}"),
        (
            409,
            "a write bound to this one refused it: nothing was written".into()
        )
    );
    assert_eq!(node.query(ROOT, "insert notes {n: 1}").0, 200);
    node.lose("logs");
    node.lose("twos");
    let (status, why) = told(ROOT, "call log('x')");
    assert_eq!(status, 409, "{why}");
    assert!(why.starts_with("statement `log` is broken: "), "{why}");
    assert_eq!(
        told(&ada, "call log('x')"),
        (
            409,
            "statement `log` is broken: it runs again once it is defined again".into()
        )
    );
    let (status, why) = told(ROOT, "del notes where n = 1");
    assert_eq!(status, 409, "{why}");
    assert!(
        why.starts_with("the write would wake `twice`, which is broken: "),
        "{why}"
    );
}
