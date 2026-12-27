//! A scoped token's rules are asked of a row before any term of its own
//! statement. `and` stops at the first false, so a term that fails -- a
//! division by zero, an int past 64 bits -- never runs over a row the
//! rules hide, and the answer is the one a row the token may not read
//! gives, whatever that row holds. With the caller's `where` first, `get
//! notes where id = 1 and 1 / (case when body >= "m" then 0 else 1 end) =
//! 1` was answered 400 or 200 `[]` by bob's note's body, and a binary
//! search read any field of any row out of the two. An upsert's `else set`
//! read the row holding its value before that row was judged, 400 against
//! 403 the same way. And a scoped `explain` is refused: its plan counted
//! the rows an index chose before the rules held them, and which index it
//! named told whether a row held a value.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";
const POLICY: &str = "\
notes  read,write  where owner = $jwt.sub
board  read
drafts read,write,expired  where owner = $jwt.sub
sealed read(owner, n)  where owner = $jwt.sub
visits read,write  where owner = $jwt.sub
";

struct Node {
    port: u16,
    access: Arc<Access>,
    db: Arc<RwLock<Database>>,
}

/// Bob's note is id 1, its body `"middle"`; alice's is id 2.
fn start() -> Node {
    fennec_http::audit::set_delay(0);
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let mut db = Database::new();
    for sql in [
        "create collection board (msg text)",
        "create collection drafts (owner text @hash, n int)",
        "create collection sealed (owner text @hash, n int, secret text)",
        "create collection visits (owner text @hash, at timestamp, ms int)",
        "put board {msg: \"hello\"}",
        "create collection notes (owner text @hash, body text, board int @hash, n int, \
         email text @unique)",
        "put notes {owner: \"bob\", body: \"middle\", board: 1, n: 5, email: \"bob@x\"}",
        "put notes {owner: \"alice\", body: \"mine\", board: 1, n: 1, email: \"alice@x\"}",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap())
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let db = Arc::new(RwLock::new(db));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        access: Some(Arc::clone(&access)),
        ..Config::default()
    };
    let server = Server::new(Arc::clone(&db), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, access, db }
}

impl Node {
    fn token(&self, claims: &str) -> String {
        self.access.mint(claims).unwrap()
    }

    fn call(&self, token: &str, method: &str, target: &str, body: &str) -> (u16, String) {
        self.with(token, method, target, "", body)
    }

    /// [`Self::call`] with `head` among its headers, each line ended.
    fn with(
        &self,
        token: &str,
        method: &str,
        target: &str,
        head: &str,
        body: &str,
    ) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "{method} {target} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n\
             {head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let body = out
            .split_once("\r\n\r\n")
            .map_or("", |(_, b)| b)
            .to_string();
        (out[9..12].parse().unwrap(), body)
    }

    fn post(&self, token: &str, path: &str, sql: &str) -> (u16, String) {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, sql);
        body.push('}');
        self.call(token, "POST", path, &body)
    }

    fn query(&self, token: &str, sql: &str) -> (u16, String) {
        self.post(token, "/query", sql)
    }

    /// What a stream says up to its rows as they are.
    fn seed(&self, token: &str, target: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(
            s,
            "GET {target} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
        .unwrap();
        let (mut heard, mut buf) = (String::new(), [0u8; 4096]);
        while heard
            .split_once("event: seed")
            .is_none_or(|(_, of)| !of.contains("\n\n"))
        {
            match s.read(&mut buf) {
                Ok(k @ 1..) => heard.push_str(&String::from_utf8_lossy(&buf[..k])),
                said => panic!("{target}: {said:?} after {heard}"),
            }
        }
        heard
    }

    /// Bob's note as the server's token reads it.
    fn bobs(&self) -> String {
        self.query(ROOT, "get notes select body, n where id = 1").1
    }
}

/// `sql` with `PIVOT` read as `"m"`, which bob's `"middle"` is past, and
/// as `"z"`, which it is not, answered alike: one answer whatever the row
/// the token may not read holds. Returned for the caller to hold to what a
/// row that is not there gives.
fn alike(n: &Node, token: &str, sql: &str) -> (u16, String) {
    let past = n.query(token, &sql.replace("PIVOT", "\"m\""));
    let short = n.query(token, &sql.replace("PIVOT", "\"z\""));
    assert_eq!(past, short, "{sql}: told bob's body apart");
    past
}

#[test]
fn a_failing_term_over_a_row_the_rules_hide_answers_as_no_row() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let divides = "1 / (case when body >= PIVOT then 0 else 1 end) = 1";
    let before = n.bobs();
    // A `get`, found by the id index or a scan, and an int past 64 bits.
    for sql in [
        format!("get notes where id = 1 and {divides}"),
        format!("get notes where owner = \"bob\" and {divides}"),
        "get notes where id = 1 and \
         9223372036854775807 + (case when body >= PIVOT then 1 else 0 end) > 0"
            .to_string(),
        format!("get notes where id = 1 and {divides} count"),
        // A `lookup` level, held to its own rules.
        format!("get board where id = 1 lookup notes on board required where id = 1 and {divides}"),
        // An inner `get`, answered before the query.
        format!("get board where id in (get notes select board where id = 1 and {divides})"),
    ] {
        let (status, body) = alike(&n, &alice, &sql);
        assert_eq!(status, 200, "{sql}: {body}");
        let want = if sql.ends_with("count") {
            r#"[{"count":0}]"#
        } else {
            "[]"
        };
        assert_eq!(body.trim(), want, "{sql}");
    }
    // A `set` and a `del`, picked, answering their rows, or neither.
    for sql in [
        format!("set notes {{n: 0}} where id = 1 and {divides}"),
        format!("set notes {{n: 0}} where id = 1 and {divides} order n limit 1 returning *"),
        format!("del notes where id = 1 and {divides}"),
        format!("del notes where owner = \"bob\" and {divides} returning id"),
    ] {
        let (status, body) = alike(&n, &alice, &sql);
        assert_eq!(status, 200, "{sql}: {body}");
        assert!(
            body.contains("\"affected\":0") || body.trim() == "[]",
            "{sql}: {body}"
        );
    }
    assert_eq!(n.bobs(), before, "nothing of bob's was written");
}

/// An upsert's `else set` reads the row holding its value, which may be
/// anyone's: that row is judged by the token's update rules first, so a
/// row it may not update is refused before an expression reads it.
#[test]
fn an_upserts_else_set_reads_no_row_the_token_may_not_update() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let before = n.bobs();
    let sql = "put notes {email: \"bob@x\"} if absent \
               else set {n: 1 / (case when body >= PIVOT then 0 else 1 end)}";
    let (status, body) = alike(&n, &alice, sql);
    assert_eq!(status, 403, "{body}");
    assert!(
        body.contains("outside what this token may update"),
        "{body}"
    );
    assert_eq!(n.bobs(), before);
    // Her own row, which she may update, is set as before.
    let (status, body) = n.query(
        &alice,
        "put notes {email: \"alice@x\"} if absent else set {n: n + 1}",
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        n.query(ROOT, "get notes select n where id = 2").1.trim(),
        r#"[{"n":2}]"#
    );
}

/// REST's `?where=` and a subscription's shape are held to the same
/// order: the rules, then the caller's terms.
#[test]
fn rest_and_a_subscription_ask_the_rules_first() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let shape = |pivot: &str| {
        format!("id+%3D+1+and+1+%2F+(case+when+body+%3E%3D+%22{pivot}%22+then+0+else+1+end)+%3D+1")
    };
    for pivot in ["m", "z"] {
        let (status, body) = n.call(&alice, "GET", &format!("/notes?where={}", shape(pivot)), "");
        assert_eq!((status, body.trim()), (200, "[]"), "{pivot}");
    }
    for pivot in ["m", "z"] {
        let mut s = TcpStream::connect(("127.0.0.1", n.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        write!(
            s,
            "GET /notes/changes?where={} HTTP/1.1\r\nHost: x\r\n\
             Authorization: Bearer {alice}\r\n\r\n",
            shape(pivot)
        )
        .unwrap();
        let mut heard = String::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline
            && !heard.contains("event: seed")
            && !heard.contains("\"error\"")
        {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(k) => heard.push_str(&String::from_utf8_lossy(&buf[..k])),
                Err(_) => {}
            }
        }
        assert!(heard.starts_with("HTTP/1.1 200"), "{pivot}: {heard}");
        assert!(
            heard.contains("event: seed") && !heard.contains("\"error\""),
            "{pivot}: {heard}"
        );
        assert!(!heard.contains("middle"), "{heard}");
    }
}

/// A typed field compared with a value of another kind is a 400 on every
/// route a statement comes in by, the server's token's and a scoped one's,
/// with nothing read or written: `del notes where n < $1` and `n != $1`
/// handed `"5"`, as a form sends it, took every row the token could write,
/// and `n = $1` answered that there is none. The statement is asked as it was
/// sent, once the token's rules have let it through: their own comparisons are
/// none of the caller's, and a collection it holds no rule of is missing, as
/// ever.
#[test]
fn a_field_beside_another_kind_is_refused_on_every_route() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let rows = |n: &Node| n.query(ROOT, "get notes order id").1;
    let before = rows(&n);
    let line = |sql: &str| format!(r#"{{"query":"{sql}","params":["5"]}}"#);
    for (op, sent) in [("<", "%3C"), ("=", "%3D"), ("!=", "!%3D")] {
        let why = format!(
            "`n` is int, and $1 is text: `{op}` between them holds for every row or for none"
        );
        let refused = |(status, body): (u16, String), what: &str| {
            assert_eq!(status, 400, "{what}: {body}");
            assert!(body.contains(&why), "{what}: {body}");
        };
        for token in [ROOT, &alice] {
            for sql in [
                "get notes where n < $1",
                "get notes where n < $1 count",
                "del notes where n < $1",
                "set notes {body: 'x'} where n < $1",
                "get board lookup notes on board where n < $1",
            ] {
                let sql = sql.replace('<', op);
                // Asked anew and by what was kept of its text.
                for _ in 0..2 {
                    refused(n.call(token, "POST", "/query", &line(&sql)), &sql);
                }
            }
            for (i, sql) in ["del notes where n < $1", "get notes where n < $1"]
                .iter()
                .enumerate()
            {
                let sql = &sql.replace('<', op);
                let key = format!("Idempotency-Key: kinds-{sent}-{i}-{}\r\n", token.len());
                refused(n.with(token, "POST", "/query", &key, &line(sql)), sql);
                // A held write is refused at once, not once its wait is over.
                let wait = "Fennec-Wait: 30\r\n";
                refused(n.with(token, "POST", "/query", wait, &line(sql)), sql);
                // A line of a batch, none of a batch that only reads run.
                let lines = format!("{}\n{}", line("get notes where body < $1"), line(sql));
                let (status, body) = n.call(token, "POST", "/batch", &lines);
                assert!(body.contains(r#""at":1"#), "{sql}: {body}");
                refused((status, body), sql);
            }
            for (method, target, body) in [
                ("GET", "/notes?where=n+%3C+$1", ""),
                ("GET", "/notes?where=n+%3C+$1&count=true", ""),
                (
                    "GET",
                    "/board?lookup=notes&notes.on=board&notes.where=n+%3C+$1",
                    "",
                ),
                ("DELETE", "/notes?where=n+%3C+$1", ""),
                ("PATCH", "/notes?where=n+%3C+$1", r#"{"body":"x"}"#),
                ("GET", "/notes/changes?where=n+%3C+$1", ""),
            ] {
                let target = target.replace("%3C", sent).replace("$1", "%275%27");
                let (status, body) = n.call(token, method, &target, body);
                assert_eq!(status, 400, "{method} {target}: {body}");
                assert!(
                    body.contains(&why.replace("$1", "'5'")),
                    "{method} {target}: {body}"
                );
            }
        }
    }
    for token in [ROOT, &alice] {
        // Read from its kept statement as from its text, one too long to
        // keep, and however its comparison is spelled.
        let long = format!("get notes where n = $1 and body != '{}'", "x".repeat(1100));
        for sql in [
            long.as_str(),
            "get notes where n BETWEEN $1 and 5",
            "SELECT * FROM notes WHERE n <> $1",
            "get notes where not n in [5, $1]",
        ] {
            for _ in 0..2 {
                let (status, body) = n.call(token, "POST", "/query", &line(sql));
                assert_eq!(status, 400, "{sql}: {body}");
                assert!(
                    body.contains("`n` is int, and $1 is text: `"),
                    "{sql}: {body}"
                );
            }
        }
        // One text over values of its own kind, of another, and of its own
        // again: what was let through is kept by the kinds it was handed.
        let sql = "get notes where n = $1 select id";
        for (value, status) in [("2", 200), (r#""2""#, 400), ("9", 200), (r#""9""#, 400)] {
            for _ in 0..2 {
                let body = format!(r#"{{"query":"{sql}","params":[{value}]}}"#);
                let (said, body) = n.call(token, "POST", "/query", &body);
                assert_eq!(said, status, "{value}: {body}");
            }
        }
        // Beside another in an `or` it finds nothing, and the other goes on.
        let either = "get notes where n = $1 or body = $1 count";
        let (status, body) = n.call(token, "POST", "/query", &line(either));
        assert_eq!((status, body.trim()), (200, r#"[{"count":0}]"#), "{token}");
        // Its own kind is asked nothing, and the token's rules stay its own.
        let (status, body) = n.query(token, "get notes where n < 5 and body < 'z' select id");
        assert_eq!((status, body.trim()), (200, r#"[{"id":2}]"#), "{token}");
    }
    assert_eq!(rows(&n), before, "nothing was written");
    let (status, body) = n.query(&n.token(r#"{"sub":"alice"}"#), "get _x where id = 'x'");
    assert_eq!(status, 404, "{body}");
}

/// What is a number in one row and a text in the next is refused beside
/// anything, as a key and where `least` chooses, on every route and with nothing
/// written: a cap handed `"10"`, as a form sends it, was applied to no row. So is
/// a list of another kind under whatever name.
#[test]
fn one_of_several_values_is_asked_on_every_route() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let before = n.query(ROOT, "get notes order id").1;
    let either = "`n` is int, and $1 is text: `coalesce(...)` is the one or the other, and ";
    let write = " goes by their kinds, not by what they hold; write a number in place of $1";
    let either = |by: &str| format!("{either}`{by}`{write}");
    let least = "`n + 5` is a number, and $1 is text: `least` between them goes by their kinds, \
                 not by what they hold";
    let list =
        "`id` is int, and `notes.body` is text: `=` between them holds for every row or for \
                none";
    for token in [ROOT, &alice] {
        for (sql, why) in [
            ("get notes where coalesce(n, $1) = 5", either("=")),
            ("get notes where coalesce(n, $1) != 5 count", either("!=")),
            ("del notes where coalesce(n, $1) != 5", either("!=")),
            (
                "get notes order coalesce(n, $1) desc limit 1",
                either("order"),
            ),
            ("del notes order coalesce(n, $1) limit 1", either("order")),
            ("get notes select max(coalesce(n, $1)) as m", either("max")),
            (
                "get board lookup notes on board where coalesce(n, $1) = 5",
                either("="),
            ),
            ("set notes {n: least(n + 5, $1)}", least.into()),
            ("get notes select least(n + 5, $1) as v", least.into()),
        ] {
            let line = format!(r#"{{"query":"{sql}","params":["10"]}}"#);
            let first = r#"{"query":"get notes where n = 1"}"#;
            for (path, body) in [("/query", &line), ("/batch", &format!("{first}\n{line}"))] {
                for _ in 0..2 {
                    let (status, body) = n.call(token, "POST", path, body);
                    assert_eq!(status, 400, "{path} {sql}: {body}");
                    assert!(body.contains(&why), "{path} {sql}: {body}");
                }
            }
        }
        for sql in [
            "del notes where not id in (get notes select body group body)",
            "delete from notes where id not in (select max(body) from notes)",
            "update notes set n = 0 where id not in (select body as b from notes)",
        ] {
            let (status, body) = n.query(token, sql);
            assert_eq!(status, 400, "{sql}: {body}");
            let why = match sql.contains("max(") {
                true => list.replace("`notes.body` is", "`notes.max(body)` is a"),
                false => list.into(),
            };
            assert!(body.contains(&why), "{sql}: {body}");
        }
        for target in [
            "/notes?where=coalesce(n,'10')=5",
            "/notes?select=max(coalesce(n,'10'))%20as%20m",
            "/notes?select=least(n,'10')%20as%20m",
            "/notes?group=v&select=coalesce(n,'10')%20as%20v,count(*)&order=v",
            "/notes/changes?where=coalesce(n,'10')=5",
        ] {
            let (status, body) = n.call(token, "GET", target, "");
            assert_eq!(status, 400, "{target}: {body}");
            assert!(
                body.contains("`n` is int, and '10' is text: `"),
                "{target}: {body}"
            );
        }
        // Its own kind handed over, and a list that shows what each row has.
        for (sql, given, status) in [
            ("get notes where coalesce(n, $1) = 5 count", "0", 200),
            ("get notes select least(n + 5, $1) as v", "10", 200),
            ("get notes select coalesce(n, $1) as v", r#""none""#, 200),
            ("get notes order coalesce(n, $1)", "0", 200),
        ] {
            let line = format!(r#"{{"query":"{sql}","params":[{given}]}}"#);
            let (said, body) = n.call(token, "POST", "/query", &line);
            assert_eq!(said, status, "{sql}: {body}");
        }
    }
    let after = n.query(ROOT, "get notes order id").1;
    assert_eq!(after, before, "nothing was written");
}

/// A sync asks for what came after its cursor, and its first is the epoch, which
/// the row never seen is after by neither reading of what stands for its time: an
/// answer on every route, by a stream and a statement stored for it too, whichever
/// cursor was asked before it. By `>=` the row is found or not by how that is read,
/// and refused.
#[test]
fn a_sync_s_first_cursor_is_answered_on_every_route() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    for sql in [
        r#"put visits [{owner: "alice", at: "2026-01-05T10:00:00Z"}, {owner: "alice"}, {owner: "bob"}]"#,
        "create statement since($since text) as get visits select id where coalesce(at, 0) > $since",
        "create statement upto($since text) as get visits select id where coalesce(at, 0) >= $since",
    ] {
        let (status, body) = n.query(ROOT, sql);
        assert_eq!(status, 200, "{sql}: {body}");
    }
    let (epoch, next) = ("1970-01-01T00:00:00.000Z", "1970-01-01T00:00:00.001Z");
    let why = "write `timestamp(0)`";
    for token in [ROOT, &alice] {
        for cursor in [next, epoch, "2026-01-04", epoch, "2026-01-06"] {
            let found = if cursor == "2026-01-06" {
                "[]"
            } else {
                r#"[{"id":1}]"#
            };
            let of = |op: &str| {
                let sql = format!("get visits select id where coalesce(at, 0) {op} $1");
                format!(r#"{{"query":"{sql}","params":["{cursor}"]}}"#)
            };
            for path in ["/query", "/batch"] {
                let (status, body) = n.call(token, "POST", path, &of(">"));
                assert_eq!(status, 200, "{path} {cursor}: {body}");
                assert!(body.contains(found), "{path} {cursor}: {body}");
                let (status, body) = n.call(token, "POST", path, &of(">="));
                assert_eq!(status == 200, cursor != epoch, "{path} {cursor}: {body}");
                assert_eq!(
                    body.contains(why),
                    cursor == epoch,
                    "{path} {cursor}: {body}"
                );
            }
            for stand in ["0", "'1970-01-01'"] {
                let cond = format!("coalesce(at,{stand})%20%3E%20'{cursor}'");
                let (status, body) =
                    n.call(token, "GET", &format!("/visits?select=id&where={cond}"), "");
                assert_eq!((status, body.trim()), (200, found), "{cond}");
                let heard = n.seed(token, &format!("/visits/changes?select=id&where={cond}"));
                assert_eq!(
                    heard.contains(r#""id":1"#),
                    found != "[]",
                    "{cond}: {heard}"
                );
                let cond = cond.replace("%3E", "%3C");
                for path in ["/visits?where=", "/visits/changes?where="] {
                    if cursor == epoch {
                        let (status, body) = n.call(token, "GET", &format!("{path}{cond}"), "");
                        assert_eq!(status, 400, "{path}{cond}: {body}");
                        let why = format!("write `timestamp({stand})`");
                        assert!(body.contains(&why), "{path}{cond}: {body}");
                    }
                }
            }
        }
    }
    for cursor in [next, epoch, "2026-01-04", epoch] {
        let call = |name: &str| {
            let sql = format!(r#"{{"query":"call {name}($1)","params":["{cursor}"]}}"#);
            [
                n.call(ROOT, "POST", "/query", &sql),
                n.call(
                    ROOT,
                    "POST",
                    &format!("/_call/{name}"),
                    &format!(r#"{{"params":{{"since":"{cursor}"}}}}"#),
                ),
            ]
        };
        for (status, body) in call("since") {
            assert_eq!((status, body.trim()), (200, r#"[{"id":1}]"#), "{cursor}");
        }
        for (status, body) in call("upto") {
            assert_eq!(status == 200, cursor != epoch, "{cursor}: {body}");
            assert_eq!(body.contains(why), cursor == epoch, "{cursor}: {body}");
        }
    }
}

/// What any row refuses is refused over none, on every route a statement comes
/// in by, in the words a full collection's first row gives: a name a `where`
/// compares that no field has (404), a function nobody knows, and `expired()`
/// where no row expires (400). A page's first run is over an empty collection.
/// What a token's rules hold is told first, and nothing of what stands behind.
#[test]
fn what_any_row_refuses_is_refused_over_none_on_every_route() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    for (cond, status, why) in [
        ("nope = 5", 404, "field `nope`"),
        (
            "n = 5 and nope.x != 'a'",
            404,
            "field `nope`: `nope.x` reads",
        ),
        ("nofn(n) = 1", 400, "unknown function `nofn`"),
        ("n > 0 or expired()", 400, "this collection has no `@ttl`"),
    ] {
        // Its words over a row, which each route then gives over none.
        let sql = format!("get notes where {}", cond.replace("n = 5", "n > 0"));
        let (said, body) = n.query(ROOT, &sql);
        assert_eq!(said, status, "{sql}: {body}");
        assert!(body.contains(why), "{sql}: {body}");
        let sent: String = (cond.bytes())
            .map(|b| match b {
                b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
                b => format!("%{b:02X}"),
            })
            .collect();
        for token in [ROOT, &alice] {
            for sql in [
                format!("get drafts select n where {cond}"),
                format!("get drafts where {cond} count"),
                format!("del drafts where {cond}"),
                format!("set drafts {{n: 1}} where {cond}"),
                format!("get board where msg in (get drafts select owner where {cond})"),
            ] {
                // Asked anew: what is refused is never kept.
                for _ in 0..2 {
                    let (said, body) = n.query(token, &sql);
                    assert_eq!(said, status, "{sql}: {body}");
                    assert!(body.contains(why), "{sql}: {body}");
                }
                let (said, body) = n.post(token, "/batch", &sql);
                assert_eq!(said, status, "{sql}: {body}");
                assert!(body.contains(why), "{sql}: {body}");
            }
            for (method, target) in [
                ("GET", "/drafts?select=n&where="),
                ("GET", "/drafts?count=true&where="),
                ("DELETE", "/drafts?where="),
                ("GET", "/drafts/changes?select=n&where="),
            ] {
                let (said, body) = n.call(token, method, &format!("{target}{sent}"), "");
                assert_eq!(said, status, "{method} {target}{cond}: {body}");
                assert!(body.contains(why), "{method} {target}{cond}: {body}");
            }
        }
    }
    // A field its rules withhold is told as one that is not there, whatever else
    // the statement holds, and so is a collection they hold nothing of.
    let told = |name: &str, cond: &str| {
        let sql = format!("get sealed select n where {name} {cond}");
        let (status, body) = n.query(&alice, &sql);
        (status, body.replace(name, "X"))
    };
    for cond in ["= 'x'", "= 5", "!= 5", "like 'x'", "= 'x' and nofn(n)"] {
        let (status, body) = told("secret", cond);
        assert_eq!(status, 403, "{cond}: {body}");
        assert_eq!(told("nope", cond), (status, body), "{cond}");
    }
    let none = n.query(&alice, "get nowhere where n = 5");
    assert_eq!(none.0, 404, "{}", none.1);
    let made = fennec_ql::parse_one("create collection nowhere (n int)").unwrap();
    for made in [None, Some(made)] {
        if let Some(made) = made {
            n.db.write().unwrap().execute(&made).unwrap();
        }
        for cond in ["nope = 5", "nofn(n)", "n = 'x'", "expired()"] {
            let sql = format!("get nowhere where {cond}");
            assert_eq!(n.query(&alice, &sql), none, "{sql}");
        }
    }
}

/// An inner `get` that stands where none is answered -- an item of a list, a
/// group's key, a `having`, what a `set` writes -- is held to the token's rules
/// as one in a `where` is: a collection it is granted nothing on is missing
/// there too, and a field withheld is refused as one nobody has. The engine
/// asks its kinds before a row comes to it, and refused `msg in (get pay select
/// n)` naming an int where `(get nowhere select n)` was told as any there is.
#[test]
fn an_inner_get_in_no_filter_is_held_to_the_rules() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    let made = fennec_ql::parse_one("create collection pay (n int, t text)").unwrap();
    n.db.write().unwrap().execute(&made).unwrap();
    for sql in [
        "get board select msg, msg in INNER as c",
        "get board select count(*) as c group msg in INNER",
        "get board select msg, count(*) as c group msg having msg in INNER",
        "select msg, count(*) as c from board group by msg having max(msg) in INNER",
        "get notes select body lookup board on id = board \
         select msg, count(*) as c group msg having msg in INNER",
        "get board where msg in (get board select case when msg in INNER then msg end as c)",
        "set notes {body: case when body in INNER then 'x' else body end} where n = 1",
        "put notes {body: 'x', email: 'alice@x'} if absent \
         else set {body: case when body in INNER then 'y' else body end}",
    ] {
        let told = |inner: &str, name: &str| {
            let sql = sql.replace("INNER", inner);
            let answer = n.query(&alice, &sql);
            let (status, line) = n.post(&alice, "/batch", &sql);
            assert_eq!(status, answer.0, "{sql}: {line}");
            (answer.0, answer.1.replace(&format!("`{name}`"), "`X`"))
        };
        let none = told("(get nowhere select n)", "nowhere");
        assert_eq!(none.0, 404, "{sql}: {}", none.1);
        for inner in ["(get pay select n)", "(get pay select t)"] {
            assert_eq!(told(inner, "pay"), none, "{sql}");
        }
        let missing = told("(get sealed select nope)", "nope");
        assert_eq!(missing.0, 403, "{sql}: {}", missing.1);
        assert_eq!(
            told("(get sealed select secret)", "secret"),
            missing,
            "{sql}"
        );
        // One the token may read is the engine's to refuse, as ever.
        let (status, body) = told("(get board select msg)", "board");
        assert_eq!(status, 400, "{sql}: {body}");
        assert!(
            body.contains("is answered before a query runs"),
            "{sql}: {body}"
        );
    }
}

/// A plan counts the rows an index chose before the rules held them, and
/// which index it names is a comparison of their counts: refused to a
/// scoped token on every route, the server's token's as before.
#[test]
fn a_scoped_explain_is_refused() {
    let n = start();
    let alice = n.token(r#"{"sub":"alice"}"#);
    for sql in [
        "explain get notes",
        "explain get notes where email = \"bob@x\"",
        "explain get board",
    ] {
        let (status, body) = n.query(&alice, sql);
        assert_eq!(status, 403, "{sql}: {body}");
        assert!(body.contains("`explain` is the server token's"), "{body}");
        // A `/batch`, a line a statement.
        let line = |q: &str| {
            let mut l = String::from("{\"query\":");
            fennec_core::json::escape_into(&mut l, q);
            l.push('}');
            l
        };
        let lines = format!("{}\n{}", line("get board"), line(sql));
        let (status, body) = n.call(&alice, "POST", "/batch", &lines);
        assert_eq!(status, 403, "{sql}: {body}");
        assert!(body.contains("`explain` is the server token's"), "{body}");
    }
    // As for a `get`, a collection it is granted nothing on is not there.
    let (status, body) = n.query(&alice, "explain get nosuch");
    assert_eq!(status, 404, "{body}");
    let (status, plan) = n.query(ROOT, "explain get notes where email = \"bob@x\"");
    assert_eq!(status, 200, "{plan}");
    assert!(plan.contains("filter:"), "{plan}");
}

/// What the rewrite plans is still the engine's to say: the statement as
/// the scope rewrites it, explained in process, takes the rule's index
/// where the rule's set is the smaller, and the caller's where its own is.
#[test]
fn a_scoped_statement_plans_by_the_smaller_set_its_rules_leave() {
    let n = start();
    let plan = |claims: &str, sql: &str| {
        let token = n.token(claims);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let scope = n.access.scope(&token, now).unwrap();
        let db = n.db.read().unwrap();
        let Statement::Select(sel) = scope.rewrite(fennec_ql::parse_one(sql).unwrap()).unwrap()
        else {
            panic!("{sql}: not a read")
        };
        let rows = db.query(&Statement::Explain(sel), &[]).unwrap();
        format!("{:?}", rows.rows().unwrap().rows)
    };
    {
        let mut db = n.db.write().unwrap();
        for i in 0..20 {
            let put = format!("put notes {{owner: \"carol\", body: \"c{i}\", board: 2}}");
            db.execute(&fennec_ql::parse_one(&put).unwrap()).unwrap();
        }
    }
    // Carol's 20 rows against the one on board 1 she holds none of.
    let p = plan(r#"{"sub":"carol"}"#, "get notes where board = 1");
    assert!(p.contains("the hash index on board, 2 rows"), "{p}");
    // Alice's one row against board 2's 20.
    let p = plan(r#"{"sub":"alice"}"#, "get notes where board = 2");
    assert!(p.contains("the hash index on owner, 1 rows"), "{p}");
}
