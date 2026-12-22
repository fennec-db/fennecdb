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
    ask_with(port, token, (method, target, ""), body)
}

/// [`ask`] with the header lines `extra` beside its own.
fn ask_with(
    port: u16,
    token: &str,
    (method, target, extra): (&str, &str, &str),
    body: &str,
) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         {extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

/// A batch that writes holds its read lines to the ceiling as a batch of
/// reads is, its answer written once its block landed and the lock was
/// let go: past it, 413 in the stop form at the line whose rows passed it,
/// every statement said made (`completed`) and its writes landed, no row
/// sent -- whatever its writes wrote, nothing at all among them -- for the
/// server's token and a scoped one allowed a write; a keyed one kept so,
/// its replay the same stop and its writes made once. Its writes' rows,
/// what they landed, are left out of the count and answered whole; a held
/// batch that wrote nothing is put back and refused at once, nothing of it
/// made; a batch whose lines land one by one, one holding a `compact`,
/// stops so too.
#[test]
fn a_batch_that_writes_holds_its_reads_to_the_ceiling_once_it_landed() {
    let access = Arc::new(Access::new(SECRET, POLICY).unwrap());
    let db = seeded(&access);
    let customer = access.mint(r#"{"sub":"u0","role":"customer"}"#).unwrap();
    let whole = serve(&db, &access, usize::MAX);
    let (_, all) = ask(whole, ROOT, "POST", "/query", &query("get t"));
    assert!(all.len() > 4_000, "{all}");
    let small = serve(&db, &access, 2_000);
    let batch = |lines: &[&str]| {
        lines
            .iter()
            .map(|q| query(q))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // How many rows hold `n`.
    let landed = |n: u32| {
        let (status, rows) = ask(whole, ROOT, "GET", &format!("/t?n=eq.{n}"), "");
        assert_eq!(status, 200, "{rows}");
        rows.matches(&format!("\"n\":{n}")).count()
    };
    let stopped = |(status, body): (u16, String), completed: usize, at: usize| {
        assert_eq!(status, 413, "{body}");
        let stop = format!("\"completed\":{completed},\"at\":{at}");
        for word in [fennec_core::json::PAST_ANSWER, "2000", "limit", &stop] {
            assert!(body.contains(word), "{body}");
        }
        assert!(!body.contains("yyyy"), "a stop sent rows: {body}");
        body
    };
    let made = |answer: (u16, String), completed: usize, at: usize| {
        let body = stopped(answer, completed, at);
        assert!(body.contains("were made, its writes landed"), "{body}");
        body
    };
    // A write that writes nothing, and one that does, each with a read of
    // every row: the block landed, its read's rows refused.
    let nothing = batch(&["del t where id = -1", "get t"]);
    made(ask(small, ROOT, "POST", "/batch", &nothing), 2, 1);
    let insert = batch(&["insert t {n: 1000, s: 'x'}", "get t"]);
    made(ask(small, ROOT, "POST", "/batch", &insert), 2, 1);
    assert_eq!(
        landed(1000),
        1,
        "a batch past the ceiling put back its insert"
    );
    // Under a key: the stop kept with it, its replay the same and the
    // insert made once.
    let keyed = ("POST", "/batch", "Idempotency-Key: k-ceiling-1\r\n");
    let once = batch(&["insert t {n: 1004, s: 'x'}", "get t"]);
    let first = made(ask_with(small, ROOT, keyed, &once), 2, 1);
    let again = made(ask_with(small, ROOT, keyed, &once), 2, 1);
    assert_eq!(first, again);
    assert_eq!(
        landed(1004),
        1,
        "a keyed batch's replay made its insert again"
    );
    // A scoped token allowed `read,insert` reads no more by a write.
    let mine = batch(&["insert t {n: 1001, s: 'x'}", "get t"]);
    made(ask(small, &customer, "POST", "/batch", &mine), 2, 1);
    assert_eq!(landed(1001), 1);
    // Held by `Fennec-Wait`, a batch that wrote nothing is put back and
    // refused at once, nothing of it made.
    let held = ("POST", "/batch", "Fennec-Wait: 60000\r\n");
    stopped(ask_with(small, ROOT, held, &nothing), 0, 1);
    // Under the ceiling, the batch lands and is answered.
    let page = batch(&["insert t {n: 1002, s: 'x'}", "get t limit 2"]);
    let (status, body) = ask(small, ROOT, "POST", "/batch", &page);
    assert_eq!(status, 200, "{body}");
    assert_eq!(landed(1002), 1);
    // A write's rows past the ceiling are what it landed, not counted.
    let pad = "z".repeat(3_000);
    let wrote = format!("put t {{n: 1003, s: '{pad}'}} returning *");
    let (status, body) = ask(
        small,
        ROOT,
        "POST",
        "/batch",
        &batch(&[&wrote, "get t limit 1"]),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(&pad) && landed(1003) == 1);
    // Landing its lines one by one, a batch stops so at the read line past
    // the ceiling, the `compact` and the read made.
    let compacted = ask(small, ROOT, "POST", "/batch", &batch(&["compact", "get t"]));
    made(compacted, 2, 1);
}
