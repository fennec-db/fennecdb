//! A read's answer past `--http-max-answer-bytes` is refused 413 as it is
//! written, never cut, naming the ceiling and how to page
//! (docs/design/http.md#an-answers-ceiling): an answer of exactly the
//! ceiling's bytes is answered whole, one of a byte more refused, on every
//! way a read is answered -- a `get` written from the stored documents,
//! rows answered as values, a row by its id, a named statement's call, a
//! batch of reads -- for the server's token and a scoped one alike. A
//! write's answer, what it landed, is answered whole.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";
const POLICY: &str = "t  read,insert  for customer
everything  call  for customer
";

/// A server over `db` whose ceiling is `most`.
fn serve(db: &Arc<RwLock<Database>>, access: &Arc<Access>, most: usize) -> u16 {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        access: Some(Arc::clone(access)),
        max_answer_bytes: most,
        request_rate: 0,
        call_rate: 0,
        ..Config::default()
    };
    let server = Server::new(Arc::clone(db), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    port
}

/// The status and body of `method target` with `body`, as `token`.
fn ask(port: u16, token: &str, method: &str, target: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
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

fn query(q: &str) -> String {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    body
}

/// 60 rows of some 100 bytes each, and a named statement reading them all.
fn seeded(access: &Arc<Access>) -> Arc<RwLock<Database>> {
    let db = Arc::new(RwLock::new(Database::new()));
    let port = serve(&db, access, usize::MAX);
    let rows: Vec<String> = (1..=60)
        .map(|i| format!("{{n: {i}, s: '{}'}}", "y".repeat(80)))
        .collect();
    for q in [
        "create collection t (n int, s text)".to_string(),
        format!("put t [{}]", rows.join(", ")),
        "create statement everything() public as get t select n, s".to_string(),
    ] {
        let (status, body) = ask(port, ROOT, "POST", "/query", &query(&q));
        assert_eq!(status, 200, "{q}: {body}");
    }
    db
}

#[test]
fn a_read_past_the_ceiling_is_refused_whole_at_it_answered() {
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let db = seeded(&access);
    let whole = serve(&db, &access, usize::MAX);
    let customer = access.mint(r#"{"sub":"u0","role":"customer"}"#).unwrap();
    let lines = format!("{}\n{}", query("get t limit 30"), query("get t offset 30"));
    let asks: [(&str, &str, &str, String); 9] = [
        // A `get` written from the stored documents, by its route and by
        // `/query`; rows answered as values (fields out of their order);
        // a row by its id; a call; a batch of reads, past the ceiling
        // together where each is under it.
        (ROOT, "GET", "/t", String::new()),
        (ROOT, "POST", "/query", query("get t")),
        (ROOT, "POST", "/query", query("get t select s, n")),
        (ROOT, "GET", "/t/7", String::new()),
        (ROOT, "POST", "/_call/everything", String::new()),
        (ROOT, "POST", "/batch", lines),
        // A scoped token's, whose rows its rules answer.
        (&customer, "GET", "/t", String::new()),
        (&customer, "POST", "/query", query("get t")),
        (&customer, "POST", "/_call/everything", String::new()),
    ];
    for (token, method, target, body) in &asks {
        let (status, answer) = ask(whole, token, method, target, body);
        assert_eq!(status, 200, "{method} {target} {body}: {answer}");
        let at = serve(&db, &access, answer.len());
        let (status, same) = ask(at, token, method, target, body);
        assert_eq!((status, &same), (200, &answer), "{method} {target} {body}");
        let under = serve(&db, &access, answer.len() - 1);
        let (status, refused) = ask(under, token, method, target, body);
        assert_eq!(status, 413, "{method} {target} {body}: {refused}");
        let bound = (answer.len() - 1).to_string();
        for word in [
            fennec_core::json::PAST_ANSWER,
            &bound,
            "--http-max-answer-bytes",
            "limit",
        ] {
            assert!(
                refused.contains(word),
                "{method} {target} {body}: {refused}"
            );
        }
    }
    // A page the ceiling holds is answered whole beside the refusal.
    let small = serve(&db, &access, 2_000);
    assert_eq!(ask(small, ROOT, "GET", "/t", "").0, 413);
    let (status, page) = ask(small, ROOT, "GET", "/t?limit=10", "");
    assert_eq!(status, 200, "{page}");
    assert_eq!(page.matches("\"id\":").count(), 10);
    // A write's answer is what it landed: answered whole past the
    // ceiling, never refused after it landed.
    let pad = "z".repeat(3_000);
    let (status, wrote) = ask(
        small,
        ROOT,
        "POST",
        "/query",
        &query(&format!("put t {{n: 61, s: '{pad}'}} returning *")),
    );
    assert_eq!(status, 200, "{wrote}");
    assert!(wrote.len() > 3_000 && wrote.contains(&pad));
    let (status, _) = ask(small, ROOT, "GET", "/t?n=eq.61", "");
    assert_eq!(
        status, 413,
        "the row it wrote is past the ceiling as a read"
    );
}
