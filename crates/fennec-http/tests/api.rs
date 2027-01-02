//! `fennec-http` end-to-end tests.
//!
//! The server is brought up in-process on `127.0.0.1:0`; the client is raw
//! TCP, so the assertions are on the real byte stream -- not on the
//! leniency of an HTTP library.

use fennec_core::prelude::*;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

struct Harness {
    port: u16,
    #[allow(dead_code)]
    db: Arc<RwLock<Database>>,
}

fn seeded() -> Database {
    let mut db = Database::new();
    let run = |db: &mut Database, sql: &str| {
        for stmt in fennec_ql::parse(sql).expect("parse") {
            db.execute(&stmt).expect("execute");
        }
    };
    run(
        &mut db,
        r#"create collection articles (
             title text required,
             tags [text],
             year int @hash,
             summary text,
             published timestamp,
             embed vector<3> @hnsw(cosine, m=8, ef_construction=32)
           )"#,
    );
    run(
        &mut db,
        "create collection remarks (article_id int @hash, body text, stars int)",
    );
    run(
        &mut db,
        r#"put remarks [
             {article_id: 1, body: "solid", stars: 5},
             {article_id: 1, body: "dense", stars: 3},
             {article_id: 3, body: "thin",  stars: 2}
           ]"#,
    );
    run(
        &mut db,
        r#"put articles [
             {title: "rust book", tags: ["rust","book"], year: 2024,
              summary: "a", published: "2024-03-01T00:00:00Z", embed: [1.0, 0.0, 0.0]},
             {title: "wasm guide", tags: ["wasm","rust"], year: 2023,
              published: "2023-05-01T00:00:00Z", embed: [0.9, 0.1, 0.0]},
             {title: "old notebook", tags: [], year: 1999,
              summary: "c", published: "1999-01-01T00:00:00Z", embed: [0.0, 0.0, 1.0]}
           ]"#,
    );
    db
}

fn start(cfg: Config) -> Harness {
    start_with(cfg, seeded())
}

fn start_with(mut cfg: Config, db: Database) -> Harness {
    // The wait after a refusal is the process's, counted by address and
    // doubled to 5 s: every test here asks from 127.0.0.1, so the refusals
    // of the tests running at once held one's 401 past its read timeout.
    // tests/audit.rs and fennec-shard's tests/refusals.rs hold the wait.
    fennec_http::audit::set_delay(0);
    cfg.addr = "127.0.0.1:0".into();
    let db = Arc::new(RwLock::new(db));
    let server = Server::new(Arc::clone(&db), cfg);
    let listener = server.bind().expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Harness { port, db }
}

struct Res {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Res {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn raw(port: u16, request: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

fn parse_res(text: &str) -> Res {
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Res {
        status,
        headers,
        body: body.to_string(),
    }
}

fn call(port: u16, method: &str, target: &str, body: Option<&str>) -> Res {
    call_with(port, method, target, body, &[])
}

fn call_with(
    port: u16,
    method: &str,
    target: &str,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Res {
    let mut req = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    match body {
        Some(b) => {
            req.push_str(&format!("Content-Length: {}\r\n\r\n{b}", b.len()));
        }
        None => req.push_str("\r\n"),
    }
    parse_res(&raw(port, &req))
}

fn get(port: u16, target: &str) -> Res {
    call(port, "GET", target, None)
}

/// Number of rows in the response body (a JSON array).
fn rows(body: &str) -> usize {
    let t = body.trim();
    assert!(t.starts_with('['), "expected an array: {t}");
    if t == "[]" {
        0
    } else {
        t.matches("},{").count() + 1
    }
}

/// What `r`, a 400, says it was refused for.
#[track_caller]
fn why(r: Res) -> String {
    assert_eq!(r.status, 400, "{}", r.body);
    match fennec_core::json::parse_object(&r.body).unwrap().remove(0) {
        (k, Value::Text(why)) if k == "error" => why,
        other => panic!("no error: {other:?}"),
    }
}

/// `text` as a query string holds it.
fn enc(text: &str) -> String {
    (text.bytes())
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

// ---------------------------------------------------------------- reading

#[test]
fn service_info_and_schemas() {
    let h = start(Config::default());

    let r = get(h.port, "/");
    assert_eq!(r.status, 200);
    assert!(r.body.contains("\"fennecdb\""), "{}", r.body);
    assert!(r.body.contains("\"articles\""), "{}", r.body);

    let r = get(h.port, "/collections");
    assert_eq!(r.status, 200);
    assert!(r.body.contains("\"name\":\"articles\""), "{}", r.body);
    assert!(r.body.contains("\"type\":\"vector<3>\""), "{}", r.body);
    assert!(r.body.contains("\"index\":\"hash\""), "{}", r.body);
    assert!(r.body.contains("\"required\":true"), "{}", r.body);
}

#[test]
fn select_filter_order_limit() {
    let h = start(Config::default());

    assert_eq!(rows(&get(h.port, "/articles").body), 3);

    let r = get(h.port, "/articles?select=title&year=gte.2024");
    assert_eq!(r.status, 200);
    assert_eq!(r.body.trim(), "[{\"title\":\"rust book\"}]");

    // A value with no operator prefix is an equality.
    assert_eq!(rows(&get(h.port, "/articles?year=2023").body), 1);
    assert_eq!(rows(&get(h.port, "/articles?year=eq.2023").body), 1);

    // Two conditions on the same field are `and`ed.
    assert_eq!(
        rows(&get(h.port, "/articles?year=gte.2000&year=lt.2024").body),
        1
    );

    // List, text, null.
    assert_eq!(rows(&get(h.port, "/articles?tags=has.rust").body), 2);
    assert_eq!(rows(&get(h.port, "/articles?title=contains.GUIDE").body), 1);
    assert_eq!(rows(&get(h.port, "/articles?summary=is.null").body), 1);
    assert_eq!(rows(&get(h.port, "/articles?summary=not.is.null").body), 2);
    assert_eq!(rows(&get(h.port, "/articles?year=in.(1999,2023)").body), 2);
    assert_eq!(rows(&get(h.port, "/articles?year=not.eq.1999").body), 2);

    // Timestamp: ISO and epoch ms.
    assert_eq!(
        rows(&get(h.port, "/articles?published=gte.2024-01-01").body),
        1
    );
    assert_eq!(
        rows(&get(h.port, "/articles?published=gte.1704067200000").body),
        1
    );

    // Multi-key ordering and pagination.
    let r = get(h.port, "/articles?select=year&order=year.desc");
    assert_eq!(
        r.body.trim(),
        "[{\"year\":2024},{\"year\":2023},{\"year\":1999}]"
    );
    let r = get(
        h.port,
        "/articles?select=year&order=year.asc&limit=2&offset=1",
    );
    assert_eq!(r.body.trim(), "[{\"year\":2023},{\"year\":2024}]");

    // id is not a schema field but can be filtered and ordered.
    assert_eq!(
        rows(&get(h.port, "/articles?id=gte.0&order=id.desc").body),
        3
    );
}

#[test]
fn near_with_match_is_fused() {
    let mut db = Database::new();
    for sql in [
        "create collection notes (body text @text, e vector<3> @hnsw(cosine))",
        r#"put notes [{body: "rust and wasm", e: [0.0, 1.0, 0.0]},
                      {body: "gardening notes", e: [1.0, 0.0, 0.0]},
                      {body: "rust in the garden", e: [0.9, 0.1, 0.0]}]"#,
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    // "rust" ranks 1 then 3; the vector ranks 2, 3, 1. With k = 60, note 1
    // scores 1/61 + 1/63 and note 3 twice 1/62 -- the first and the third
    // place together just beat the second place twice -- and note 2 only
    // 1/61.
    let body = r#"{"vector": [1.0, 0.0, 0.0], "match": "rust", "limit": 3}"#;
    let r = call(h.port, "POST", "/notes/near", Some(body));
    assert_eq!(r.status, 200, "{}", r.body);
    let order: Vec<&str> = r
        .body
        .match_indices("{\"id\":")
        .map(|(i, _)| &r.body[i + 6..i + 7])
        .collect();
    assert_eq!(order, ["1", "3", "2"], "{}", r.body);
    let q = r#"{"query": "get notes match body \"rust\" near e [1.0, 0.0, 0.0] fuse limit 3"}"#;
    let same = call(h.port, "POST", "/query", Some(q));
    assert_eq!(rows(&same.body), 3);
    let bad = r#"{"vector": [1.0, 0.0, 0.0], "match": "rust", "match_field": "nope"}"#;
    assert_eq!(call(h.port, "POST", "/notes/near", Some(bad)).status, 400);

    // `match_fuzzy` and `match_prefix` are `match`'s `fuzzy N` and `prefix`:
    // the same rows as the statement, a typo and a word begun among them.
    for (body, query) in [
        (
            r#"{"vector": [0.0, 1.0, 0.0], "match": "gardenig", "match_fuzzy": true, "limit": 3}"#,
            r#"get notes match body "gardenig" fuzzy near e [0.0, 1.0, 0.0] fuse limit 3"#,
        ),
        (
            r#"{"vector": [0.0, 1.0, 0.0], "match": "gard", "match_prefix": true, "limit": 3}"#,
            r#"get notes match body "gard" prefix near e [0.0, 1.0, 0.0] fuse limit 3"#,
        ),
    ] {
        let r = call(h.port, "POST", "/notes/near", Some(body));
        assert_eq!(r.status, 200, "{}", r.body);
        let mut q = String::from("{\"query\": ");
        fennec_core::json::escape_into(&mut q, query);
        q.push('}');
        let same = call(h.port, "POST", "/query", Some(&q));
        assert_eq!(r.body, same.body, "{query}");
    }
    let plain = call(
        h.port,
        "POST",
        "/notes/near",
        Some(r#"{"vector": [0.0, 1.0, 0.0], "match": "gardenig", "limit": 3}"#),
    );
    let fuzzy = call(
        h.port,
        "POST",
        "/notes/near",
        Some(r#"{"vector": [0.0, 1.0, 0.0], "match": "gardenig", "match_fuzzy": 2, "limit": 3}"#),
    );
    assert_ne!(plain.body, fuzzy.body, "the typo found the gardens");
    for bad in [
        r#"{"vector": [1.0, 0.0, 0.0], "match": "rust", "match_fuzzy": 3}"#,
        r#"{"vector": [1.0, 0.0, 0.0], "match": "rust", "match_prefix": "yes"}"#,
    ] {
        assert_eq!(
            call(h.port, "POST", "/notes/near", Some(bad)).status,
            400,
            "{bad}"
        );
    }

    // `fuse_k` is held to `fuse k`'s bound, as written, by the check every
    // `Select` meets: clamped to `u32::MAX` here, it answered with a
    // side's first ranks weighing alike.
    let at = |k: u64| {
        let body = format!(r#"{{"vector": [1.0, 0.0, 0.0], "match": "rust", "fuse_k": {k}}}"#);
        call(h.port, "POST", "/notes/near", Some(&body))
    };
    for k in [1_000_001u64, 99_999_999_999] {
        let r = at(k);
        assert_eq!(r.status, 400, "{k}: {}", r.body);
        let says = format!("`fuse`'s `k` is 0 to 1000000, not {k}");
        assert!(r.body.contains(&says), "{k}: {}", r.body);
    }
    let r = at(1_000_000);
    assert_eq!((r.status, rows(&r.body)), (200, 3), "{}", r.body);
}

#[test]
fn order_takes_a_collation() {
    let mut db = Database::new();
    for sql in [
        "create collection people (name text, n int)",
        r#"put people [{name: "Zeynep", n: 1}, {name: "Çağla", n: 2}, {name: "ılgaz", n: 3},
                       {name: "İlker", n: 4}, {name: "Irmak", n: 5}, {name: "cem", n: 6}]"#,
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let names = |target: &str| -> Vec<String> {
        let r = get(h.port, target);
        assert_eq!(r.status, 200, "{target}: {}", r.body);
        r.body
            .split("\"name\":\"")
            .skip(1)
            .map(|s| s[..s.find('"').unwrap()].to_string())
            .collect()
    };
    let turkish = ["cem", "Çağla", "ılgaz", "Irmak", "İlker", "Zeynep"];
    assert_eq!(names("/people?select=name&order=name.tr"), turkish);
    let mut reversed = turkish;
    reversed.reverse();
    assert_eq!(names("/people?select=name&order=name.tr.desc"), reversed);
    assert_eq!(names("/people?select=name&order=name.desc.tr"), reversed);
    // Without one, the bytes' order.
    assert_eq!(
        names("/people?select=name&order=name"),
        ["Irmak", "Zeynep", "cem", "Çağla", "İlker", "ılgaz"]
    );
    assert_eq!(get(h.port, "/people?order=name.de").status, 400);
    assert_eq!(get(h.port, "/people?order=n.tr").status, 400);
}

#[test]
fn aggregates_over_the_query_string() {
    let h = start(Config::default());
    let r = get(
        h.port,
        "/remarks?select=article_id,count(*),sum(stars),avg(stars)&group=article_id&order=count(*).desc",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body.trim(),
        "[{\"article_id\":1,\"count\":2,\"sum(stars)\":8,\"avg(stars)\":4},\
         {\"article_id\":3,\"count\":1,\"sum(stars)\":2,\"avg(stars)\":2}]"
    );
    // By the name the list gives it too, wherever the list stands, as over a
    // level's groups.
    for query in [
        "select=article_id%20as%20a,sum(stars)%20as%20s&group=article_id&order=s.desc",
        "order=s.desc,a&group=article_id&select=article_id%20as%20a,sum(stars)%20as%20s",
        "select=article_id%20as%20a,sum(stars)%20as%20s&group=a&order=a.asc",
        // And by what it is.
        "select=article_id%20as%20a,sum(stars)%20as%20s&group=article_id&order=sum(stars).desc",
        "select=article_id%20as%20a,sum(stars)%20as%20s&group=article_id&order=article_id",
    ] {
        let r = get(h.port, &format!("/remarks?{query}"));
        assert_eq!(r.status, 200, "{query}: {}", r.body);
        assert_eq!(r.body.trim(), r#"[{"a":1,"s":8},{"a":3,"s":2}]"#, "{query}");
    }
    for query in [
        "select=article_id,count(*)%20as%20n&group=article_id&order=m",
        "select=article_id,upper(body)%20as%20u&order=v",
        "select=article_id&order=n",
    ] {
        let r = get(h.port, &format!("/remarks?{query}"));
        assert_eq!(r.status, 404, "{query}: {}", r.body);
    }
    // So over rows, `stars` a field besides or `s` none: the least of what
    // the list works out is the most stars'.
    for name in ["stars", "s"] {
        for query in [
            format!("select=id,0%20-%20stars%20as%20{name}&order={name}&limit=1"),
            format!("order={name}.asc,id&limit=1&select=id,0%20-%20stars%20as%20{name}"),
        ] {
            let r = get(h.port, &format!("/remarks?{query}"));
            assert_eq!(r.status, 200, "{query}: {}", r.body);
            let most = get(h.port, "/remarks?select=id,stars&order=stars.desc&limit=1");
            let stars = most
                .body
                .trim()
                .replace("\"stars\":", &format!("\"{name}\":-"));
            assert_eq!(r.body.trim(), stars, "{query}");
        }
    }
    // Whole, filtered; and what the engine refuses comes back as a 400.
    let r = get(
        h.port,
        "/remarks?select=max(stars),min(body)&article_id=eq.1",
    );
    assert_eq!(
        r.body.trim(),
        "[{\"max(stars)\":5,\"min(body)\":\"dense\"}]"
    );
    assert_eq!(get(h.port, "/remarks?select=sum(body)").status, 400);
    // Ungrouped, `limit` picks the rows folded: the first one's stars.
    let r = get(
        h.port,
        "/remarks?select=count(*),max(stars)&order=id&limit=1",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), "[{\"count\":1,\"max(stars)\":5}]");
    // With no order to pick them by, a page beside the one row is refused,
    // as it is beside `count`: `limit=1`, written by habit, counted one.
    for (page, named) in [
        ("limit=1", "limit"),
        ("offset=1", "offset"),
        ("limit=5&offset=1", "limit"),
    ] {
        for list in ["count(*)", "max(stars)", "sum(stars)%20as%20n"] {
            let r = get(h.port, &format!("/remarks?select={list}&{page}"));
            assert_eq!(r.status, 400, "{list} {page}: {}", r.body);
            let says = format!("cannot be used together with `{named}`");
            assert!(r.body.contains(&says), "{list} {page}: {}", r.body);
        }
    }
    // Groups are paged.
    let r = get(
        h.port,
        "/remarks?select=article_id,count(*)&group=article_id&limit=1&offset=1",
    );
    assert_eq!(r.body.trim(), "[{\"article_id\":3,\"count\":1}]");
    // Expressions: a column worked out, keys of several, a distinct count
    // and `first`, each the list's FennecQL.
    let r = get(
        h.port,
        "/remarks?select=article_id,stars%20%3E%203%20as%20good,count(*),\
         count(distinct%20body),first(body%20by%20stars)&group=article_id,good",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body.trim(),
        "[{\"article_id\":1,\"good\":false,\"count\":1,\"count(distinct body)\":1,\
         \"first(body)\":\"dense\"},\
         {\"article_id\":1,\"good\":true,\"count\":1,\"count(distinct body)\":1,\
         \"first(body)\":\"solid\"},\
         {\"article_id\":3,\"good\":false,\"count\":1,\"count(distinct body)\":1,\
         \"first(body)\":\"thin\"}]"
    );
    let r = get(
        h.port,
        "/remarks?select=body,stars%20*%202%20as%20twice&order=id&limit=1",
    );
    assert_eq!(r.body.trim(), "[{\"body\":\"solid\",\"twice\":10}]");
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(
            r#"{"query": "get remarks select sum(stars * $1) / count(*) as mean group article_id order mean desc", "params": [10]}"#,
        ),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), "[{\"mean\":40},{\"mean\":20}]");
}

/// A query that asks for facets is answered `{"rows": [...], "facets":
/// {...}}` -- `/query`, a `/batch` line and the REST query string's
/// `facet=` alike -- and one that asks none the bare array it always was;
/// a mark is a column like any other.
#[test]
fn facets_and_marks_over_http() {
    let h = start(Config::default());
    let post = |body: &str| call(h.port, "POST", "/query", Some(body));
    let r = post(r#"{"query":"create collection docs (body text @text, kind text @hash)"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let r = post(
        r#"{"query":"put docs [{body: \"Rust and İstanbul\", kind: \"a\"}, {body: \"rust 🦀 rust\", kind: \"b\"}, {body: \"go\", kind: \"a\"}]"}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);

    // Offsets in UTF-16 units: the crab is two of them, as JavaScript
    // counts it.
    let r = post(
        r#"{"query":"get docs select kind, highlight(body) match body $1 limit 1 facet kind","params":["rust"]}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let body = r.body.trim();
    assert!(
        body.starts_with(
            "{\"rows\":[{\"kind\":\"b\",\"highlight(body)\":[[0,4],[8,12]],\"_score\":"
        ),
        "{body}"
    );
    assert!(
        body.ends_with(
            "\"facets\":{\"kind\":[{\"value\":\"a\",\"count\":1},{\"value\":\"b\",\"count\":1}]}}"
        ),
        "{body}"
    );
    let r = post(
        r#"{"query":"get docs select highlight(body, $1, $2) match body $3 limit 1","params":["<b>","</b>","rust"]}"#,
    );
    assert!(
        r.body
            .starts_with("[{\"highlight(body)\":\"<b>rust</b> 🦀 <b>rust</b>\","),
        "{}",
        r.body
    );

    // A batch line, and the REST query string.
    let batch = "{\"query\":\"get docs select kind where kind = \\\"a\\\" limit 1 facet kind\"}\n\
                 {\"query\":\"get docs select kind limit 1\"}\n";
    let r = call(h.port, "POST", "/batch", Some(batch));
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.contains(
            "{\"rows\":[{\"kind\":\"a\"}],\"facets\":{\"kind\":[{\"value\":\"a\",\"count\":2}]}},{\"rows\":[{\"kind\":\"a\"}]}"
        ),
        "{}",
        r.body
    );
    let r = get(h.port, "/docs?select=kind&limit=1&facet=kind%20top%201");
    assert_eq!(
        r.body.trim(),
        "{\"rows\":[{\"kind\":\"a\"}],\"facets\":{\"kind\":[{\"value\":\"a\",\"count\":2}]}}"
    );
    let r = get(h.port, "/docs?count&facet=kind");
    assert_eq!(
        r.body.trim(),
        "{\"count\":3,\"facets\":{\"kind\":[{\"value\":\"a\",\"count\":2},{\"value\":\"b\",\"count\":1}]}}"
    );
    assert_eq!(rows(&get(h.port, "/docs?limit=2").body), 2);
    // Refused as the engine refuses it.
    assert_eq!(get(h.port, "/docs?facet=nope").status, 404);
    assert_eq!(get(h.port, "/docs?facet=kind,kind").status, 400);
}

#[test]
fn count_and_free_where() {
    let h = start(Config::default());

    let r = get(h.port, "/articles?count");
    assert_eq!(r.body.trim(), "{\"count\":3}");
    let r = get(h.port, "/articles?year=gte.2023&count=true");
    assert_eq!(r.body.trim(), "{\"count\":2}");

    // `where` is a free FennecQL expression -- `or` and function calls pass too.
    let r = get(
        h.port,
        "/articles?where=year%20%3D%201999%20or%20year%20%3D%202024",
    );
    assert_eq!(rows(&r.body), 2);
    let r = get(h.port, "/articles?where=lower(title)%20~%20%22rust%22");
    assert_eq!(rows(&r.body), 1);
    // It accepts no clause beyond the condition, a second condition among
    // them, which was read in the first's place.
    let r = get(h.port, "/articles?where=year%20%3E%200%20limit%201");
    assert_eq!(r.status, 400);
    let twice = "/articles?where=year%20%3D%201999%20where%20year%20%3E%200";
    for r in [get(h.port, twice), call(h.port, "DELETE", twice, None)] {
        assert_eq!(r.status, 400, "{}", r.body);
        assert!(r.body.contains("`where` is written once"), "{}", r.body);
    }

    // `count` does not combine with the other clauses.
    assert_eq!(get(h.port, "/articles?count&limit=2").status, 400);
}

/// `where=` holds a condition and nothing past it wherever it is taken --
/// a read's, a write's, a `lookup` level's, `/near`'s body's (a stream's
/// shape in `tests/changes.rs`) -- the whole select read compared with one
/// of a condition alone. Its clauses were named one by one, and those left
/// out were dropped: `where=stars > 0 require 1` deleted every row.
#[test]
fn a_where_holds_no_clause_past_its_condition() {
    let h = start(Config::default());
    for clause in [
        "limit 1",
        "offset 1",
        "order stars",
        "count",
        "require 1",
        "require 1 else 'gone'",
        "facet stars",
        "lookup others on id",
        "match body \"solid\"",
        "near embed [1, 0, 0]",
    ] {
        let words = "`where` takes only a condition, no clauses";
        let held = enc(&format!("stars > 0 {clause}"));
        for (method, target, body) in [
            ("GET", format!("/remarks?where={held}"), None),
            ("DELETE", format!("/remarks?where={held}"), None),
            (
                "PATCH",
                format!("/remarks?where={held}"),
                Some(r#"{"stars":9}"#),
            ),
            (
                "GET",
                format!("/articles?lookup=remarks&remarks.on=article_id&remarks.where={held}"),
                None,
            ),
        ] {
            let r = call(h.port, method, &target, body);
            assert_eq!(why(r), words, "{method} {target}");
        }
        let clause = clause.replace('"', "\\\"");
        let near = format!(r#"{{"vector":[1,0,0],"where":"year > 0 {clause}"}}"#);
        let r = call(h.port, "POST", "/articles/near", Some(&near));
        assert_eq!(why(r), words, "{near}");
    }
    let r = get(
        h.port,
        &format!("/remarks?count&where={}", enc("stars <= 5")),
    );
    assert_eq!(r.body, "{\"count\":3}", "nothing was written");
}

/// A double-quoted word is a column to who writes SQL, and text in a
/// `where=`, FennecQL's: beside no field it was one test for every row, and
/// `DELETE /remarks?where=lower("body") <> 'x'` took them all.
#[test]
fn a_where_of_a_quoted_column_is_refused() {
    let h = start(Config::default());
    for held in [
        r#"lower("body") <> 'x'"#,
        r#"("body") <> 'x'"#,
        r#"coalesce("body", false)"#,
        r#"stars > 0 and "body" in ('x', 'y')"#,
    ] {
        for method in ["GET", "DELETE"] {
            let r = call(
                h.port,
                method,
                &format!("/remarks?where={}", enc(held)),
                None,
            );
            let words = why(r);
            let named = "`body`, not \"body\": double quotes make text here";
            assert!(words.contains(named), "{held}: {words}");
        }
    }
    // Beside a field it is the text it says, worked out or alone.
    for (one, n) in [
        (r#"body = "solid""#, 1),
        (r#"body = lower("SOLID")"#, 1),
        (r#"body = "so" + "lid" or len(body) < len("dense")"#, 2),
        (r#"len(body) < len("abc")"#, 0),
    ] {
        let r = get(h.port, &format!("/remarks?count&where={}", enc(one)));
        assert_eq!(r.body, format!("{{\"count\":{n}}}"), "{one}");
    }
    assert_eq!(get(h.port, "/remarks?count").body, "{\"count\":3}");
}

/// A clause is given once, as FennecQL's is: of two the last was read, or
/// the first, and nothing said so -- `limit=1&limit=3` answered three rows,
/// `order=stars&order=id` the order of one. The filters and `where=` may
/// come again, each an `and`.
#[test]
fn a_clause_of_the_query_string_is_given_once() {
    let h = start(Config::default());
    let lookup = "lookup=remarks&remarks.on=article_id";
    for (pairs, words) in [
        ("limit=1&limit=3", "`limit` is given twice"),
        ("offset=1&offset=1", "`offset` is given twice"),
        ("count&count=false", "`count` is given twice"),
        (
            "select=id&select=year",
            "`select` is given twice: write `select=a,b`",
        ),
        (
            "order=year&order=id",
            "`order` is given twice: write `order=a,b`",
        ),
        (
            "facet=year&facet=title",
            "`facet` is given twice: write `facet=a,b`",
        ),
        (
            "select=count(*)&group=year&group=title",
            "`group` is given twice: write `group=a,b`",
        ),
        (
            &format!("{lookup}&lookup=nosuch"),
            "`lookup` is given twice",
        ),
        (
            &format!("{lookup}&remarks.limit=1&remarks.limit=2"),
            "`remarks.limit` is given twice",
        ),
        (
            &format!("{lookup}&remarks.on=stars"),
            "`remarks.on` is given twice: write `remarks.on=a,b`",
        ),
    ] {
        assert_eq!(why(get(h.port, &format!("/articles?{pairs}"))), words);
    }
    for (pairs, n) in [
        ("year=gte.2000&year=lt.2024", 1),
        ("where=year%20%3E%202000&where=year%20%3C%202024", 1),
        (
            &format!("{lookup}&remarks.required=1&remarks.stars=gt.2&remarks.stars=lt.5"),
            1,
        ),
    ] {
        assert_eq!(rows(&get(h.port, &format!("/articles?{pairs}")).body), n);
    }
}

/// `count` and a level's `required` are on, off, or refused: another word
/// was read as off, so `remarks.required=on`, what a form's checkbox sends,
/// kept the articles without a remark, and `count=estimated` answered rows.
#[test]
fn a_flag_of_the_query_string_is_on_or_off() {
    let h = start(Config::default());
    let lookup = "/articles?select=title&lookup=remarks&remarks.on=article_id&remarks.required";
    // Two of the three articles have a remark.
    let kept = |flag: &str| {
        let r = get(h.port, &format!("{lookup}{flag}"));
        r.body.matches("\"title\":").count()
    };
    for on in ["", "=", "=true", "=1", "=yes", "=TRUE", "=exact"] {
        let r = get(h.port, &format!("/articles?count{on}"));
        assert_eq!(r.body, "{\"count\":3}", "count{on}");
        assert_eq!(kept(on), 2, "required{on}");
    }
    for off in ["=false", "=0", "=no", "=False"] {
        let r = get(h.port, &format!("/articles?count{off}"));
        assert_eq!(rows(&r.body), 3, "count{off}");
        assert_eq!(kept(off), 3, "required{off}");
    }
    for word in ["on", "banana", "estimated", "2"] {
        assert_eq!(
            why(get(h.port, &format!("/articles?count={word}"))),
            format!("`count` is true or false, not `{word}`")
        );
        assert_eq!(
            why(get(h.port, &format!("{lookup}={word}"))),
            format!("`remarks.required` is true or false, not `{word}`")
        );
    }
}

/// A list is looked into by `has`: a whole list equals no one element, so
/// `in` was true of no row and `not.in` of every one.
#[test]
fn a_list_field_is_filtered_by_has() {
    let h = start(Config::default());
    for op in ["in.(rust)", "not.in.(rust)", "eq.rust", "neq.rust"] {
        let words = "`tags` is a list: use `tags=has.<value>` to look for an element";
        for method in ["GET", "DELETE"] {
            let r = call(h.port, method, &format!("/articles?tags={op}"), None);
            assert_eq!(why(r), words, "{method} {op}");
        }
    }
    for (op, n) in [("has.rust", 2), ("not.has.rust", 1), ("not.is.null", 3)] {
        assert_eq!(rows(&get(h.port, &format!("/articles?tags={op}")).body), n);
    }
}

/// An operator that looks into a list or a text is refused over a field of
/// another kind, and none is a wrong answer behind a `not.`: `n=not.like.1`
/// was true of every row, and a `DELETE` took them all. A `json` field may
/// hold either.
#[test]
fn an_operator_is_refused_over_a_field_of_another_kind() {
    let mut db = seeded();
    for sql in [
        "create collection kinds (t text, n int, x float, ok bool, at timestamp, b bytes, \
         j json, p geo, v vector<3>, s sparse<9>, names [text])",
        "put kinds {t: \"red\", n: 1, x: 1.5, ok: true, at: 0, j: {k: [\"red\"], t: \"red\"}}",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let texts = ["like.1", "ilike.1", "contains.1"];
    let no_list = |field: &str, ty: &str, goes: &str| {
        format!("`{field}` is {ty}, not a list: use `{field}={goes}`")
    };
    let no_text =
        |field: &str, ty: &str| format!("`{field}` is {ty}, not text: use `{field}=eq.<value>`");
    let mut cases = vec![(
        "t".to_string(),
        "has.red",
        no_list("t", "text", "contains.<text>"),
    )];
    for (field, ty) in [
        ("n", "int"),
        ("id", "int"),
        ("x", "float"),
        ("ok", "bool"),
        ("at", "timestamp"),
        ("b", "bytes"),
    ] {
        cases.push((field.into(), "has.1", no_list(field, ty, "eq.<value>")));
        cases.extend(texts.map(|op| (field.into(), op, no_text(field, ty))));
    }
    for op in ["has.1"].into_iter().chain(texts) {
        for field in ["v", "s"] {
            let words = format!(
                "`{field}` is a vector: it cannot be filtered in the query string, use \
                 `POST /<collection>/near`"
            );
            cases.push((field.into(), op, words));
        }
        let point = "`p` is a point: filter it with `where=distance(p, [lon, lat]) <= metres` or \
                     `where=within(p, [west, south, east, north])`";
        cases.push(("p".into(), op, point.into()));
    }
    for op in texts {
        let words = "`names` is a list: use `names=has.<value>` to look for an element";
        cases.push(("names".into(), op, words.into()));
    }
    for (field, op, words) in &cases {
        for op in [op.to_string(), format!("not.{op}")] {
            for method in ["GET", "DELETE"] {
                let r = call(h.port, method, &format!("/kinds?{field}={op}"), None);
                assert_eq!(&why(r), words, "{method} {field}={op}");
            }
        }
    }
    // A `lookup` level's is named as it was sent.
    let level = "/articles?lookup=remarks&remarks.on=article_id&remarks.stars=not.like.5";
    assert_eq!(why(get(h.port, level)), no_text("remarks.stars", "int"));
    for op in [
        "j.k=has.red",
        "j.t=like.r%25",
        "j.t=ilike.R%25",
        "j.t=contains.ED",
        "t=contains.ED",
        "names=not.has.red",
    ] {
        let r = get(h.port, &format!("/kinds?{op}&count"));
        assert_eq!(r.body, "{\"count\":1}", "{op}");
    }
}

/// `like` and `ilike` are SQL's patterns, as FennecQL reads them, and
/// `contains` is its `~`: until 1.0 `like` was, so `like.old%` found no row
/// and `not.like.old%` every one. A `*` alone, PostgREST's `%`, is refused
/// rather than looked for as itself, and a `\` makes what follows itself.
#[test]
fn like_is_a_pattern_and_contains_a_part() {
    let mut db = Database::new();
    let names = [
        "old", "older", "OLD", "bold", "50%", "500", "a_b", "a*b", r"C:\x", "",
    ];
    db.execute(&fennec_ql::parse_one("create collection t (name text, n int)").unwrap())
        .unwrap();
    for (n, name) in names.iter().enumerate() {
        let put = fennec_ql::parse_one("put t {name: $1, n: $2}").unwrap();
        db.execute_with(&put, &[Value::Text(name.to_string()), Value::Int(n as i64)])
            .unwrap();
    }
    let h = start_with(Config::default(), db);
    let found = |op: &str| -> Vec<&str> {
        let r = get(h.port, &format!("/t?select=n&order=n&name={}", enc(op)));
        assert_eq!(r.status, 200, "{op}: {}", r.body);
        (r.body.split(|c: char| !c.is_ascii_digit()))
            .filter_map(|n| n.parse::<usize>().ok())
            .map(|n| names[n])
            .collect()
    };
    for (op, want) in [
        ("like.old%", vec!["old", "older"]),
        ("like.%ld", vec!["old", "bold"]),
        ("like._ld", vec!["old"]),
        ("like.old", vec!["old"]),
        ("ilike.old%", vec!["old", "older", "OLD"]),
        (r"like.50\%", vec!["50%"]),
        (r"like.5\%%", vec![]),
        ("like.50%", vec!["50%", "500"]),
        (r"like.a\_b", vec!["a_b"]),
        ("like.a_b", vec!["a_b", "a*b"]),
        (r"ilike.A\*b", vec!["a*b"]),
        (r"like.C:\\%", vec![r"C:\x"]),
        ("eq.", vec![""]),
        ("like.%", names.to_vec()),
        ("contains.ld", vec!["old", "older", "OLD", "bold"]),
        ("contains.%", vec!["50%"]),
        ("contains.*", vec!["a*b"]),
        (r"contains.\", vec![r"C:\x"]),
        ("contains._", vec!["a_b"]),
    ] {
        assert_eq!(found(op), want, "{op}");
        let rest: Vec<&str> = (names.into_iter()).filter(|n| !want.contains(n)).collect();
        assert_eq!(found(&format!("not.{op}")), rest, "not.{op}");
    }
    let star = |op: &str| {
        format!(
            "`{op}` takes `%`, `%25` in a URL, for any run of characters, not `*`: a star itself \
             is `\\*`, and `name=contains.<text>` finds a text anywhere"
        )
    };
    let escape = |op: &str| {
        format!("in `name={op}.` a `\\` goes before the `%`, `_`, `*` or `\\` it makes itself")
    };
    let empty = |op: &str| {
        format!(
            "`name={op}.` is empty: write `name=eq.` for the empty text, or leave it out for \
             every row"
        )
    };
    for (op, words) in [
        ("like.old*", star("like")),
        ("ilike.*old*", star("ilike")),
        (r"like.\\*", star("like")),
        (r"like.C:\x", escape("like")),
        (r"ilike.old\", escape("ilike")),
        ("contains.", empty("contains")),
        ("like.", empty("like")),
        ("ilike.", empty("ilike")),
    ] {
        for op in [op.to_string(), format!("not.{op}")] {
            for method in ["GET", "DELETE", "PATCH"] {
                let target = format!("/t?name={}", enc(&op));
                let r = call(h.port, method, &target, Some(r#"{"n":0}"#));
                assert_eq!(why(r), words, "{method} {op}");
            }
        }
    }
    let r = call(h.port, "DELETE", "/t?name=not.like.old%25", None);
    assert_eq!(r.body, "{\"deleted\":8}");
}

/// The operators PostgREST and FennecQL have and the query string has not
/// are refused where one stands: each was an equality with the text it
/// begins, of no row, and no 1.x could have come to read it. Any other word
/// before a dot is the text's.
#[test]
fn a_word_kept_for_an_operator_is_no_text() {
    let h = start(Config::default());
    for (value, word) in [
        ("fts.solid", "fts"),
        ("fts(english).solid", "fts(english)"),
        ("plfts.solid", "plfts"),
        ("phfts.solid", "phfts"),
        ("wfts.solid", "wfts"),
        ("match.^sol", "match"),
        ("imatch.^sol", "imatch"),
        ("cs.{solid}", "cs"),
        ("cd.{solid}", "cd"),
        ("ov.{solid}", "ov"),
        ("sl.(1,2)", "sl"),
        ("sr.(1,2)", "sr"),
        ("nxl.(1,2)", "nxl"),
        ("nxr.(1,2)", "nxr"),
        ("adj.(1,2)", "adj"),
        ("isdistinct.solid", "isdistinct"),
        ("between.a.b", "between"),
        ("eq(any).{solid,thin}", "eq(any)"),
    ] {
        assert_eq!(
            why(get(h.port, &format!("/remarks?body={}", enc(value)))),
            format!(
                "`{word}` is no operator here, though the word is kept for one: write \
                 `body=eq.{value}` for the text itself, or a FennecQL condition in `where=`"
            )
        );
        let r = get(h.port, &format!("/remarks?body=eq.{}", enc(value)));
        assert_eq!((r.status, r.body.as_str()), (200, "[]"));
    }
    // A field that holds no text says what it takes.
    let list = "`tags` is a list: use `tags=has.<value>` to look for an element";
    let int = "`year` expects an integer, got `between.2023`";
    for (filter, words) in [("tags=cs.%7Brust%7D", list), ("year=between.2023", int)] {
        assert_eq!(why(get(h.port, &format!("/articles?{filter}"))), words);
    }
    for value in [
        "v1.2",
        "matches.solid",
        "CS.solid",
        "f(x).y",
        "match",
        "solid",
    ] {
        let r = get(h.port, &format!("/remarks?body={}", enc(value)));
        assert_eq!(r.status, 200, "{value}: {}", r.body);
    }
}

/// The people `in.(..)` is asked of below, by their ids: names a list
/// holds as they are, and names that take quotes in one.
const PEOPLE: [&str; 11] = [
    "old",
    "new",
    "Doe, Jane",
    "(one)",
    " padded",
    "",
    r#"say "hi""#,
    r"C:\x",
    "Smith (Jr)",
    "a) first",
    "last (of",
];

fn people() -> Harness {
    let mut db = Database::new();
    let make = "create collection people (name text, n int, meta json)";
    db.execute(&fennec_ql::parse_one(make).unwrap()).unwrap();
    for (n, name) in PEOPLE.iter().enumerate() {
        let put = fennec_ql::parse_one("put people {name: $1, n: $2, meta: $3}").unwrap();
        let meta = match n {
            0 => Value::Text("5".into()),
            _ => Value::Int(5),
        };
        let meta = Value::Object(vec![("k".into(), meta)]);
        db.execute_with(
            &put,
            &[Value::Text(name.to_string()), Value::Int(n as i64), meta],
        )
        .unwrap();
    }
    start_with(Config::default(), db)
}

/// `in.(..)` is PostgREST's list: a value in double quotes is the text
/// between them, a comma, a bracket or a blank its own, `\"` a quote and
/// `\\` a backslash. Taken for its quotes too, `not.in.("old","new")` was
/// every row, and a comma in a name made two names of it.
#[test]
fn a_list_of_the_query_string_is_read_as_it_is_quoted() {
    let h = people();
    let ids = |filter: &str| -> Vec<usize> {
        let (field, op) = filter.split_once('=').unwrap();
        let target = format!("/people?select=n&order=n&{field}={}", enc(op));
        let r = get(h.port, &target);
        assert_eq!(r.status, 200, "{filter}: {}", r.body);
        (r.body.split(|c: char| !c.is_ascii_digit()))
            .filter_map(|n| n.parse().ok())
            .collect()
    };
    for (filter, want) in [
        ("name=in.(old,new)", vec![0, 1]),
        ("name=in.( old , new )", vec![0, 1]),
        (r#"name=in.("old","new")"#, vec![0, 1]),
        (r#"name=in.( "old" , new )"#, vec![0, 1]),
        (r#"name=in.("Doe, Jane","(one)")"#, vec![2, 3]),
        (r#"name=in.(" padded",old)"#, vec![0, 4]),
        (r#"name=in.("")"#, vec![5]),
        ("name=in.(,old)", vec![0, 5]),
        (r#"name=in.("say \"hi\"","C:\\x")"#, vec![6, 7]),
        // A quote past a value's start is its own, as a backslash is.
        (r#"name=in.(say "hi",C:\x)"#, vec![6, 7]),
        // So are brackets a value opens and closes, as the replicas of
        // before the quotes send them, wherever it stands.
        ("name=in.(Smith (Jr),old)", vec![0, 8]),
        ("name=in.(old, Smith (Jr) )", vec![0, 8]),
        ("name=in.(Smith (Jr))", vec![8]),
        ("name=in.((one),old)", vec![0, 3]),
        // And one of no pair, where it can only be the value's.
        ("name=in.(a) first,old)", vec![0, 9]),
        ("name=in.(old,last (of)", vec![0, 10]),
        ("name=in.(a) first)", vec![9]),
        ("name=in.(a) first,last (of)", vec![9, 10]),
        (r#"name=in.("a) first","last (of",old)"#, vec![0, 9, 10]),
        (
            r#"name=not.in.("old","new")"#,
            vec![2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
        (r#"n=in.(1,"2")"#, vec![1, 2]),
        // Between quotes a json value is a text, and without them a number.
        (r#"meta.k=in.("5")"#, vec![0]),
        ("meta.k=in.(5)", vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
    ] {
        assert_eq!(ids(filter), want, "{filter}");
    }
    for (op, why_not) in [
        ("in.old,new", "no bracket opens it"),
        ("in.progress", "no bracket opens it"),
        ("in.", "no bracket opens it"),
        ("in.(old,new", "no bracket closes it"),
        ("in.(", "no bracket closes it"),
        (r#"in.("old","new""#, "no bracket closes it"),
        ("in.()", "the list is empty (`\"\"` is the empty text)"),
        ("in.( )", "the list is empty (`\"\"` is the empty text)"),
        (r#"in.("old,new)"#, "a quote is not closed"),
        (r#"in.("old\")"#, "a quote is not closed"),
        (
            r#"in.("C:\x")"#,
            "in quotes a backslash goes before `\"` or `\\`",
        ),
        (
            r#"in.("old"new)"#,
            "a comma or the bracket comes after a closing quote",
        ),
        // Brackets that read two ways: a list bracketed twice or a text in
        // brackets, one bracketed once too often, a comma between two texts
        // or a text's own, two lists or a list of what stands between them.
        ("in.((old))", BRACKET),
        ("in.((old,new))", BRACKET),
        ("in.((old,new)", BRACKET),
        ("in.(old,new))", BRACKET),
        ("in.(old))", BRACKET),
        ("in.(old (a,b),new)", BRACKET),
        ("in.(old),(new)", BRACKET),
        ("in.(old) (new)", BRACKET),
        ("in.(old),(new),(\"x\")", BRACKET),
    ] {
        for op in [op.to_string(), format!("not.{op}")] {
            let r = call(
                h.port,
                "DELETE",
                &format!("/people?name={}", enc(&op)),
                None,
            );
            let words =
                format!("`in` takes a list in brackets, `in.(a,\"b,c\")`: {why_not} (field: name)");
            assert_eq!(why(r), words, "{op}");
        }
    }
    assert_eq!(get(h.port, "/people?count").body, "{\"count\":11}");
}

const BRACKET: &str = "a value holding a bracket goes in double quotes";

/// `POST /<name>?returning=...` answers the documents it made, ids and
/// all, where it otherwise answers their count -- `insert ... returning`.
#[test]
fn a_post_answers_its_rows_when_asked() {
    let h = start(Config::default());
    let doc = r#"[{"article_id": 2, "body": "fine", "stars": 4}, {"article_id": 3, "stars": 1}]"#;
    let r = call(h.port, "POST", "/remarks?returning=id,stars", Some(doc));
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body, r#"[{"id":4,"stars":4},{"id":5,"stars":1}]"#);
    assert!(r.header("fennec-seq").is_some(), "a write names its change");
    let r = call(
        h.port,
        "POST",
        "/remarks?returning=*",
        Some(r#"{"body": "x"}"#),
    );
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"id":6,"article_id":null,"body":"x","stars":null}]"#
    );
    let r = call(h.port, "POST", "/remarks", Some(r#"{"body": "y"}"#));
    assert_eq!((r.status, r.body.as_str()), (201, r#"{"inserted":1}"#));
    let r = call(
        h.port,
        "POST",
        "/remarks?returning=nope",
        Some(r#"{"body": "z"}"#),
    );
    // As `?select=nope` is: a field it has not got, and nothing written.
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(rows(&get(h.port, "/remarks").body), 7);
}

/// `POST /<name>` reads `returning` and nothing else of its query string:
/// `on_conflict=year`, PostgREST's upsert, was passed over, and made a
/// second row at every retry, and `dry_run=1` a row.
#[test]
fn a_post_of_rows_takes_returning_alone() {
    let h = start(Config::default());
    let doc = Some(r#"{"body": "x"}"#);
    for name in [
        "on_conflict",
        "dry_run",
        "select",
        "where",
        "stars",
        "Returning",
    ] {
        for target in [
            format!("/remarks?{name}=1"),
            format!("/remarks?returning=id&{name}=1"),
        ] {
            assert_eq!(
                why(call(h.port, "POST", &target, doc)),
                format!("`POST /<name>` takes `returning` alone, not `{name}`"),
                "{target}"
            );
        }
    }
    let twice = "/remarks?returning=id&returning=*";
    assert_eq!(
        why(call(h.port, "POST", twice, doc)),
        "`returning` is given twice: write `returning=a,b`"
    );
    assert_eq!(get(h.port, "/remarks?count").body, "{\"count\":3}");
}

/// `/near` reads its body whole or refuses it: a member it does not know --
/// `filter` and `top_k` are other vector databases' -- was passed over, and
/// a dropped filter answered every owner's rows.
#[test]
fn a_near_s_body_is_read_whole_or_refused() {
    let h = start(Config::default());
    let near = |rest: &str, query: &str| {
        let body = format!(r#"{{"vector":[1.0,0.0,0.0]{rest}}}"#);
        call(
            h.port,
            "POST",
            &format!("/articles/near{query}"),
            Some(&body),
        )
    };
    let held = "a near holds `vector`, `field`, `limit`, `offset`, `ef`, `exact`, `where`, \
                `select`, `match`, `match_field`, `match_fuzzy`, `match_prefix`, `fuse_k` and \
                `candidates`, not ";
    for name in ["filter", "k", "top_k", "limt", "order", "Limit"] {
        let r = near(&format!(r#","limit":1,"{name}":1"#), "");
        assert_eq!(why(r), format!("{held}`{name}`"));
    }
    for (rest, words) in [
        // An object is the filter other databases take.
        (r#","where":{"year":2024}"#, "`where` must be text"),
        (r#","where":["year = 2024"]"#, "`where` must be text"),
        (r#","exact":"true""#, "`exact` must be true or false"),
        (r#","exact":1"#, "`exact` must be true or false"),
        (r#","ef":0"#, "`ef` is 1 to 4294967295, not 0"),
        (
            r#","ef":4294967296"#,
            "`ef` is 1 to 4294967295, not 4294967296",
        ),
        (r#","ef":-1"#, "`ef` must be a non-negative integer"),
        (r#","select":[]"#, "`select` is empty"),
        (
            r#","match_field":"title""#,
            "`match_field` goes with a `match`",
        ),
        (r#","match_fuzzy":1"#, "`match_fuzzy` goes with a `match`"),
        (
            r#","match_prefix":true"#,
            "`match_prefix` goes with a `match`",
        ),
        (
            r#","match":null,"fuse_k":60"#,
            "`fuse_k` goes with a `match`",
        ),
        (r#","candidates":50"#, "`candidates` goes with a `match`"),
        (r#","fuse_k":0"#, "`fuse_k` goes with a `match`"),
        (r#","match_prefix":0"#, "`match_prefix` goes with a `match`"),
    ] {
        assert_eq!(why(near(rest, "")), words, "{rest}");
    }
    // Its query string holds filters alone.
    for (query, goes) in [
        ("?limit=1", "`limit` goes in the body of /near"),
        (
            "?year=eq.2024&offset=1",
            "`offset` goes in the body of /near",
        ),
        ("?select=title", "`select` goes in the body of /near"),
        ("?order=year", "`order` is no clause of /near"),
        ("?count", "`count` is no clause of /near"),
        ("?lookup=remarks", "`lookup` is no clause of /near"),
    ] {
        let words = format!(
            "{goes}: its query string takes filters alone (a field of that name is filtered in \
             `where=`)"
        );
        assert_eq!(why(near("", query)), words, "{query}");
    }
    // What stays taken: every member it knows, and `null` for one not given.
    let r = near(
        r#","field":"embed","limit":5,"offset":0,"ef":4294967295,"exact":true,"where":"year > 0","select":["title"]"#,
        "?year=lt.2024&where=year%20%3E%202000",
    );
    assert_eq!((r.status, rows(&r.body)), (200, 1), "{}", r.body);
    let nulls = r#","field":null,"where":null,"ef":null,"exact":null,"limit":null,"offset":null,"select":null,"match":null,"match_field":null,"match_fuzzy":null,"match_prefix":null,"fuse_k":null,"candidates":null"#;
    // Off, as a client writing its defaults out sends them, asks for none.
    let off = r#","exact":false,"match_fuzzy":false,"match_prefix":false"#;
    for none in [nulls, off, r#","match_fuzzy":0"#] {
        let r = near(none, "");
        assert_eq!((r.status, rows(&r.body)), (200, 3), "{none}: {}", r.body);
    }
}

#[test]
fn near_is_a_post_endpoint() {
    let h = start(Config::default());

    let r = call(
        h.port,
        "POST",
        "/articles/near",
        Some(r#"{"vector":[1.0,0.0,0.0],"limit":2,"select":["title"]}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("rust book"), "{}", r.body);
    assert!(r.body.contains("_score"), "{}", r.body);
    assert_eq!(rows(&r.body), 2);

    // The filter can come from the body (`where`) and the query string together.
    let r = call(
        h.port,
        "POST",
        "/articles/near?year=lt.2024",
        Some(r#"{"vector":[1.0,0.0,0.0],"limit":5,"where":"tags has \"rust\""}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(rows(&r.body), 1);
    assert!(r.body.contains("wasm guide"), "{}", r.body);

    // The body's own compares a field with its kind alone, as any `where`.
    let bad = r#"{"vector":[1.0,0.0,0.0],"where":"year < '2024'"}"#;
    let r = call(h.port, "POST", "/articles/near", Some(bad));
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(
        r.body.contains("`year` is int, and '2024' is text"),
        "{}",
        r.body
    );

    // `field` is optional with a single vector field, and a wrong type is rejected.
    let r = call(
        h.port,
        "POST",
        "/articles/near",
        Some(r#"{"field":"title","vector":[1.0,0.0,0.0]}"#),
    );
    assert_eq!(r.status, 400, "{}", r.body);

    // A vector cannot be filtered in the query string -- the message shows the way.
    let r = get(h.port, "/articles?embed=eq.1");
    assert_eq!(r.status, 400);
    assert!(r.body.contains("near"), "{}", r.body);
}

/// Points over REST: a body's `[lon, lat]` kept as written, a radius and a
/// box in `where=`, the nearest from `POST /<name>/near`, a parameter read
/// as written through `/query`, and the query string pointed elsewhere.
#[test]
fn points_over_http() {
    let mut db = Database::new();
    db.execute(
        &fennec_ql::parse_one("create collection places (name text, loc geo @geo)").unwrap(),
    )
    .unwrap();
    let h = start_with(Config::default(), db);
    let r = call(
        h.port,
        "POST",
        "/places",
        Some(
            r#"[{"name":"brandenburg","loc":[13.377704,52.516275]},
                {"name":"alex","loc":[13.413215,52.521918]},
                {"name":"date line","loc":[179.999999999,-17.7]}]"#,
        ),
    );
    assert_eq!(r.status, 201, "{}", r.body);
    let r = get(h.port, "/places?select=loc&name=eq.date%20line");
    assert_eq!(r.body.trim(), r#"[{"loc":[179.999999999,-17.7]}]"#);
    let r = get(
        h.port,
        "/places?select=name&where=distance(loc,%20[13.4,%2052.52])%20%3C%3D%202000",
    );
    assert_eq!(rows(&r.body), 2, "{}", r.body);
    let r = get(
        h.port,
        "/places?select=name&where=within(loc,%20[179.9,%20-18,%20-179.9,%20-17])",
    );
    assert!(
        r.body.contains("date line") && rows(&r.body) == 1,
        "{}",
        r.body
    );

    let r = call(
        h.port,
        "POST",
        "/places/near",
        Some(r#"{"field":"loc","vector":[13.377704,52.516275],"limit":2,"select":["name"]}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.starts_with(r#"[{"name":"brandenburg","_score":0}"#),
        "{}",
        r.body
    );
    assert_eq!(rows(&r.body), 2);

    // A parameter's degrees as written: read the quick way, the f32 of
    // 179.999999999 is 180.
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(
            r#"{"query":"get places select name where distance(loc, $1) = 0","params":[[179.999999999,-17.7]]}"#,
        ),
    );
    assert!(r.body.contains("date line"), "{}", r.body);

    let r = get(h.port, "/places?loc=eq.1");
    assert_eq!(r.status, 400);
    assert!(r.body.contains("distance("), "{}", r.body);
    let r = get(h.port, "/collections");
    assert!(
        r.body.contains(r#""type":"geo","index":"geo""#),
        "{}",
        r.body
    );
}

/// `in $1` over HTTP: one parameter holding a cart's ids, each read as
/// written -- read the quick way, `[16777217]` is a vector's `f32`s, whose
/// 16777217 is 16777216, another row -- through `/query` and `/batch`,
/// and a parameter that is no list refused naming the form.
#[test]
fn in_takes_a_list_parameter() {
    let mut db = Database::new();
    for sql in [
        "create collection products (sku int @hash, name text)",
        "put products {id: 16777216, sku: 9007199254740992, name: \"a\"}",
        "put products {id: 16777217, sku: 9007199254740993, name: \"b\"}",
        "put products {id: 3, sku: 3, name: \"c\"}",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let query = |q: &str, params: &str| {
        let body = format!(r#"{{"query":"{q}","params":{params}}}"#);
        call(h.port, "POST", "/query", Some(&body))
    };
    for (q, params, want) in [
        (
            "get products select name where id in $1",
            "[[16777217, 3]]",
            r#"[{"name":"c"},{"name":"b"}]"#,
        ),
        (
            "get products select name where sku in $1",
            "[[9007199254740993]]",
            r#"[{"name":"b"}]"#,
        ),
        (
            "get products select name where id not in $1",
            "[[16777216, 3]]",
            r#"[{"name":"b"}]"#,
        ),
        (
            "select name from products where id = any($1)",
            "[[16777217]]",
            r#"[{"name":"b"}]"#,
        ),
        ("get products select name where id in $1", "[[]]", "[]"),
        (
            "get products select name where name in $1",
            r#"[["a", "c"]]"#,
            r#"[{"name":"c"},{"name":"a"}]"#,
        ),
    ] {
        let r = query(q, params);
        assert_eq!((r.status, r.body.trim()), (200, want), "{q} {params}");
    }
    let r = query("get products where id in $1", "[16777217]");
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(
        r.body
            .contains("`in $1` takes a list, and $1 is of type int"),
        "{}",
        r.body
    );
    let batch = "{\"query\":\"del products where id in $1\",\"params\":[[16777217]]}\n\
                 {\"query\":\"get products select id\"}\n";
    let r = call(h.port, "POST", "/batch", Some(batch));
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.body.contains(r#"[{"id":3},{"id":16777216}]"#),
        "{}",
        r.body
    );
}

// ---------------------------------------------------------------- writing

#[test]
fn insert_update_delete() {
    let h = start(Config::default());

    let r = call(
        h.port,
        "POST",
        "/articles",
        Some(r#"{"title":"new","year":2025,"embed":[0.0,1.0,0.0]}"#),
    );
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body.trim(), "{\"inserted\":1}");

    let r = call(
        h.port,
        "POST",
        "/articles",
        Some(r#"[{"title":"a","year":2026},{"title":"b","year":2026}]"#),
    );
    assert_eq!(r.body.trim(), "{\"inserted\":2}");
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":6}");

    let r = call(
        h.port,
        "PATCH",
        "/articles?year=eq.2026",
        Some(r#"{"summary":"bulk"}"#),
    );
    assert_eq!(r.body.trim(), "{\"updated\":2}");
    assert_eq!(
        get(h.port, "/articles?summary=eq.bulk&count").body.trim(),
        "{\"count\":2}"
    );

    let r = call(h.port, "DELETE", "/articles?year=gte.2025", None);
    assert_eq!(r.body.trim(), "{\"deleted\":3}");
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":3}");
}

/// `--max-memory` holds the HTTP listener's writes as it holds the pg
/// wire's: above the ceiling a write that grows the data is refused with 507
/// -- REST, a raw query and a batch alike -- while reads, `del` and
/// `compact` go on, since they are the way out. The listener took no ceiling
/// at all, and a client writing over HTTP never met the server's.
#[test]
fn the_data_ceiling_holds_http_writes_too() {
    let h = start(Config {
        max_memory: 1,
        ..Config::default()
    });
    let refused = |r: Res| {
        assert_eq!(r.status, 507, "{}", r.body);
        assert!(r.body.contains("data ceiling exceeded"), "{}", r.body);
        r
    };
    refused(call(
        h.port,
        "POST",
        "/articles",
        Some(r#"{"title":"new","year":2025}"#),
    ));
    refused(call(
        h.port,
        "PATCH",
        "/articles?year=eq.2024",
        Some(r#"{"summary":"x"}"#),
    ));
    refused(call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"put articles {title: \"q\"}"}"#),
    ));
    refused(call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"create index on remarks (stars) @sorted"}"#),
    ));
    // A batch is one block: the put refused, the del before it is put back.
    let batch = "{\"query\":\"del remarks where stars = 2\"}\n\
                 {\"query\":\"put remarks {stars: 4}\"}\n";
    let r = refused(call(h.port, "POST", "/batch", Some(batch)));
    assert!(r.body.contains("\"completed\":0"), "{}", r.body);
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":3}");
    assert_eq!(get(h.port, "/remarks?count").body.trim(), "{\"count\":3}");
    let batch = "{\"query\":\"del remarks where stars = 2\"}\n";
    assert_eq!(call(h.port, "POST", "/batch", Some(batch)).status, 200);
    assert_eq!(get(h.port, "/remarks?count").body.trim(), "{\"count\":2}");

    let r = call(h.port, "DELETE", "/articles?year=eq.1999", None);
    assert_eq!(r.body.trim(), "{\"deleted\":1}");
    let r = call(h.port, "POST", "/query", Some(r#"{"query":"compact"}"#));
    assert_eq!(r.status, 200, "{}", r.body);
}

/// An unfiltered write accidentally covers the whole collection; we require
/// an explicit path.
#[test]
fn unfiltered_writes_need_an_explicit_path() {
    let h = start(Config::default());

    let r = call(h.port, "DELETE", "/articles", None);
    assert_eq!(r.status, 400);
    assert!(r.body.contains("/articles/all"), "{}", r.body);

    let r = call(h.port, "PATCH", "/articles", Some(r#"{"summary":"x"}"#));
    assert_eq!(r.status, 400);

    // `/all` takes no filter: writing both blurs the intent.
    let r = call(h.port, "DELETE", "/articles/all?year=eq.1999", None);
    assert_eq!(r.status, 400);

    let r = call(
        h.port,
        "PATCH",
        "/articles/all",
        Some(r#"{"summary":"all"}"#),
    );
    assert_eq!(r.body.trim(), "{\"updated\":3}");
    let r = call(h.port, "DELETE", "/articles/all", None);
    assert_eq!(r.body.trim(), "{\"deleted\":3}");
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":0}");
}

/// A write by a filter takes filters alone: a read's clause beside them, or
/// on `/all`, was dropped, so `limit=1` deleted every row the filter picked
/// and a filter on a field named as a clause is, `order=eq.2`, every row of
/// the others'. Such a field is filtered in `where=`.
#[test]
fn a_write_by_a_filter_takes_no_clause() {
    let mut db = seeded();
    for sql in [
        "create collection lines (order int, n int)",
        "put lines [{order: 1, n: 1}, {order: 2, n: 1}]",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let set = Some(r#"{"n":9}"#);
    for word in [
        "select", "order", "limit", "offset", "count", "lookup", "group", "facet",
    ] {
        let picks = match word {
            "order" | "limit" => {
                "; a `set` or a `del` at /query picks its rows, `del t where .. order .. limit 1`"
            }
            _ => "",
        };
        let words = format!(
            "`{word}` is a read's clause: a PATCH, a PUT or a DELETE takes filters alone \
             (a field of that name is filtered in `where=`){picks}"
        );
        for (method, body) in [("DELETE", None), ("PATCH", set), ("PUT", set)] {
            for target in [
                format!("/lines?n=eq.1&{word}=1"),
                format!("/lines?{word}=eq.2&n=eq.1"),
                format!("/lines?{word}"),
                format!("/lines/all?{word}=1"),
            ] {
                let r = call(h.port, method, &target, body);
                assert_eq!(why(r), words, "{method} {target}");
            }
        }
    }
    assert_eq!(get(h.port, "/lines?n=eq.1&count").body, "{\"count\":2}");
    let named = "/lines?n=eq.1&where=order%20%3D%202";
    assert_eq!(call(h.port, "PATCH", named, set).body, "{\"updated\":1}");
    let r = call(h.port, "DELETE", "/lines?where=order%20%3D%202", None);
    assert_eq!(r.body, "{\"deleted\":1}");
}

/// `not.` goes before an operator. Read as an equality where none stands
/// there, `body=not.fts.solid` -- an operator there is none of -- was every
/// row whose text is not that one, and a `DELETE` took them all.
#[test]
fn a_not_goes_before_an_operator() {
    let h = start(Config::default());
    for value in [
        "not.fts.solid",
        "not.solid",
        "not.",
        "not.not.solid",
        "not.EQ.x",
    ] {
        for method in ["GET", "DELETE"] {
            let r = call(h.port, method, &format!("/remarks?body={value}"), None);
            assert_eq!(
                why(r),
                "`not.` goes before an operator, as in `body=not.eq.old`",
                "{method} {value}"
            );
        }
    }
    // A `lookup` level's is shown as it was sent: without its name before it,
    // what it showed was a filter of the articles.
    let level = "/articles?lookup=remarks&remarks.on=article_id&remarks.body=not.solid";
    assert_eq!(
        why(get(h.port, level)),
        "`not.` goes before an operator, as in `remarks.body=not.eq.old`"
    );
    // Alone, a word that is no operator is the text's own, and `not` a text.
    for (value, n) in [
        ("not.eq.solid", 2),
        ("not.not.eq.solid", 1),
        ("neqq.solid", 0),
        ("not", 0),
        ("solid", 1),
    ] {
        let r = get(h.port, &format!("/remarks?body={value}"));
        assert_eq!((r.status, rows(&r.body)), (200, n), "{value}: {}", r.body);
    }
}

#[test]
fn errors_carry_useful_status_codes() {
    let h = start(Config::default());

    assert_eq!(get(h.port, "/nosuch").status, 404);
    assert_eq!(get(h.port, "/articles?nofield=eq.1").status, 404);
    assert_eq!(get(h.port, "/articles?select=nofield").status, 404);
    assert_eq!(get(h.port, "/articles?year=gte.abc").status, 400);
    assert_eq!(get(h.port, "/articles?limit=lots").status, 400);
    assert_eq!(get(h.port, "/articles?tags=eq.rust").status, 400);
    assert_eq!(get(h.port, "/articles/near").status, 404);
    assert_eq!(
        call(h.port, "POST", "/articles", Some("{broken")).status,
        400
    );
    assert_eq!(
        call(h.port, "POST", "/articles", Some(r#"{"nofield":1}"#)).status,
        400
    );
    assert_eq!(call(h.port, "PUT", "/articles/near", None).status, 404);

    // The error body is always JSON.
    let r = get(h.port, "/nosuch");
    assert!(r.body.starts_with("{\"error\":"), "{}", r.body);
}

// --------------------------------------------------------------- security

#[test]
fn bearer_token_is_required_when_set() {
    let h = start(Config {
        token: Some("secret".into()),
        ..Config::default()
    });

    let r = get(h.port, "/articles");
    assert_eq!(r.status, 401);
    assert_eq!(r.header("WWW-Authenticate"), Some("Bearer"));

    let r = call_with(
        h.port,
        "GET",
        "/articles",
        None,
        &[("Authorization", "Bearer wrong")],
    );
    assert_eq!(r.status, 401);

    let r = call_with(
        h.port,
        "GET",
        "/articles",
        None,
        &[("Authorization", "Bearer secret")],
    );
    assert_eq!(r.status, 200);
}

#[test]
fn read_only_refuses_writes_before_routing() {
    let h = start(Config {
        read_only: true,
        ..Config::default()
    });

    assert_eq!(get(h.port, "/articles").status, 200);
    // `near`, which is a read, works too.
    let r = call(
        h.port,
        "POST",
        "/articles/near",
        Some(r#"{"vector":[1.0,0.0,0.0]}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);

    for (m, t, b) in [
        ("POST", "/articles", Some(r#"{"title":"x"}"#)),
        ("PATCH", "/articles/all", Some(r#"{"summary":"x"}"#)),
        ("DELETE", "/articles/all", None),
        // 403 even when the collection does not exist: no path info leaks.
        ("DELETE", "/nosuch/all", None),
    ] {
        assert_eq!(call(h.port, m, t, b).status, 403, "{m} {t}");
    }
}

/// A request its client marked as a read (`Fennec-Read: replica`), which a
/// router may answer from a read replica, runs read-only on every server:
/// a write marked by mistake is refused in words that say so, on the
/// primary as on a replica, rather than land at home and teach nothing.
#[test]
fn a_read_marked_for_a_replica_runs_read_only_everywhere() {
    let h = start(Config::default());
    let marked = [("Fennec-Read", "replica")];
    let r = call_with(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"get articles count"}"#),
        &marked,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let r = call_with(h.port, "GET", "/articles?limit=1", None, &marked);
    assert_eq!(r.status, 200, "{}", r.body);
    for (m, t, b) in [
        (
            "POST",
            "/query",
            Some(r#"{"query":"put articles {title: \"x\"}"}"#),
        ),
        (
            "POST",
            "/batch",
            Some(r#"{"query":"del articles where id = 1"}"#),
        ),
        ("POST", "/articles", Some(r#"{"title":"x"}"#)),
    ] {
        let r = call_with(h.port, m, t, b, &marked);
        assert_eq!(r.status, 403, "{m} {t}: {}", r.body);
        assert!(
            r.body.contains("Fennec-Read: replica only reads"),
            "{}",
            r.body
        );
    }
    // Nothing was written, and unmarked the same write goes through.
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"get articles count"}"#),
    );
    let before = r.body.clone();
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"put articles {title: \"x\"}"}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_ne!(
        call(
            h.port,
            "POST",
            "/query",
            Some(r#"{"query":"get articles count"}"#)
        )
        .body,
        before
    );
    // A value the header does not take is refused, not taken for a write.
    let r = call_with(
        h.port,
        "GET",
        "/articles",
        None,
        &[("Fennec-Read", "nearest")],
    );
    assert_eq!(r.status, 400, "{}", r.body);
}

#[test]
fn remote_bind_without_token_is_refused() {
    let server = Server::new(
        Arc::new(RwLock::new(Database::new())),
        Config {
            addr: "0.0.0.0:0".into(),
            ..Config::default()
        },
    );
    let e = server.bind().unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(e.to_string().contains("--http-token"), "{e}");

    // With a token it is allowed.
    let ok = Server::new(
        Arc::new(RwLock::new(Database::new())),
        Config {
            addr: "127.0.0.1:0".into(),
            token: Some("t".into()),
            ..Config::default()
        },
    );
    assert!(ok.bind().is_ok());
}

// --------------------------------------------------------------- protocol

#[test]
fn cors_headers_only_when_configured() {
    let h = start(Config::default());
    assert!(get(h.port, "/articles")
        .header("Access-Control-Allow-Origin")
        .is_none());

    let h = start(Config {
        cors: Some("*".into()),
        ..Config::default()
    });
    let r = get(h.port, "/articles");
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some("*"));

    // Preflight never reaches the database: 204 even on an unknown path.
    let r = call(h.port, "OPTIONS", "/nosuch", None);
    assert_eq!(r.status, 204);
    assert!(r
        .header("Access-Control-Allow-Methods")
        .is_some_and(|v| v.contains("PATCH")));
    // A replica in a page sends its writes keyed and reads where each left
    // the database.
    assert!(r
        .header("Access-Control-Allow-Headers")
        .is_some_and(|v| v.contains("idempotency-key")));
    // And marks its reads for a replica near it, after the change and
    // the history its last answer named.
    for h in ["fennec-read", "fennec-after", "fennec-history"] {
        assert!(r
            .header("Access-Control-Allow-Headers")
            .is_some_and(|v| v.contains(h)));
    }
    for h in ["fennec-seq", "fennec-history"] {
        assert!(r
            .header("Access-Control-Expose-Headers")
            .is_some_and(|v| v.contains(h)));
    }
}

/// A browser sends a preflight with no `Authorization` -- the Fetch
/// standard never puts one there -- and sends nothing more unless it is
/// answered 2xx. Authenticated first, it was 401 on every server with a
/// token, and a page on another origin could not reach one.
#[test]
fn a_preflight_is_answered_before_the_token_is_asked_for() {
    let preflight = [
        ("Origin", "https://app.example"),
        ("Access-Control-Request-Method", "POST"),
        (
            "Access-Control-Request-Headers",
            "authorization, content-type",
        ),
    ];
    let h = start(Config {
        token: Some("secret".into()),
        cors: Some("https://app.example".into()),
        ..Config::default()
    });
    let r = call_with(h.port, "OPTIONS", "/query", None, &preflight);
    assert_eq!(r.status, 204, "{}", r.body);
    assert_eq!(
        r.header("Access-Control-Allow-Origin"),
        Some("https://app.example")
    );
    assert!(r
        .header("Access-Control-Allow-Headers")
        .is_some_and(|v| v.contains("authorization")));
    // The request after it still needs its token, and a preflight from an
    // origin the server does not allow is answered as it was.
    assert_eq!(call(h.port, "POST", "/query", Some("{}")).status, 401);
    let other = [("Origin", "https://evil.example")];
    assert_eq!(
        call_with(h.port, "OPTIONS", "/query", None, &other).status,
        401
    );
    // Without --http-cors nothing changes: no CORS answer to give.
    let h = start(Config {
        token: Some("secret".into()),
        ..Config::default()
    });
    assert_eq!(
        call_with(h.port, "OPTIONS", "/query", None, &preflight).status,
        401
    );
}

/// Whether a page may send, or read, `name` by a list of
/// `Access-Control-Allow-Headers` or `-Expose-Headers`, as a browser reads
/// one for a request without credentials: named there, or covered by its
/// `*`, which covers no `Authorization`.
fn in_list(list: &str, name: &str) -> bool {
    (list.split(',').map(str::trim)).any(|l| {
        l.eq_ignore_ascii_case(name) || (l == "*" && !name.eq_ignore_ascii_case("authorization"))
    })
}

/// A page sends a header no route here knows -- one a later release's
/// client sends -- or one no list named, `traceparent`, and reads one a
/// later release answers. From anywhere else such a header is passed over;
/// from a page the browser asks a preflight first, and up to 1.0.0-rc.1 its
/// answer named every header a page might send, so the request was never
/// sent. A server's list is the one it shipped with: a later client's page
/// could not have reached a 1.0 server at all.
#[test]
fn a_page_sends_and_reads_a_header_nobody_here_knows() {
    const APP: (&str, &str) = ("Origin", "https://app.example");
    let h = start(Config {
        token: Some("secret".into()),
        cors: Some(APP.1.into()),
        ..Config::default()
    });
    let sends = [
        "authorization",
        "content-type",
        "fennec-later",
        "traceparent",
        "x-request-id",
    ];
    let asked = sends.join(", ");
    let preflight = [
        APP,
        ("Access-Control-Request-Method", "POST"),
        ("Access-Control-Request-Headers", &asked),
    ];
    let r = call_with(h.port, "OPTIONS", "/query", None, &preflight);
    assert_eq!(r.status, 204, "{}", r.body);
    let allowed = r.header("Access-Control-Allow-Headers").unwrap_or("");
    for name in sends {
        assert!(
            in_list(allowed, name),
            "{name} is refused a page: {allowed}"
        );
    }
    // Under credentials a `*` is a header of that name and no wildcard: no
    // answer allows any, so none is read under them, today's names or not.
    assert!(r.header("Access-Control-Allow-Credentials").is_none());

    let count = Some(r#"{"query":"get articles count"}"#);
    let sent = [
        APP,
        ("Authorization", "Bearer secret"),
        ("Fennec-Later", "1"),
        ("X-Request-Id", "page-7"),
    ];
    let r = call_with(h.port, "POST", "/query", count, &sent);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("X-Request-Id"), Some("page-7"));
    let exposed = r.header("Access-Control-Expose-Headers").unwrap_or("");
    for name in ["fennec-seq", "x-request-id", "fennec-later"] {
        assert!(in_list(exposed, name), "{name} is kept from it: {exposed}");
    }
    // Whose page may ask is the flag's, whatever the page sends.
    let other = [
        ("Origin", "https://evil.example"),
        preflight[1],
        preflight[2],
    ];
    let r = call_with(h.port, "OPTIONS", "/query", None, &other);
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some(APP.1));
}

/// The refusal past the connection ceiling is an answer a page on another
/// origin reads, as every other is: without the CORS headers it read as
/// the network failing.
#[test]
fn the_connection_ceiling_refuses_with_the_cors_headers() {
    let h = start(Config {
        max_connections: 1,
        cors: Some("https://app.example".into()),
        ..Config::default()
    });
    // One connection held, answered once so it is surely counted.
    let mut held = TcpStream::connect(("127.0.0.1", h.port)).unwrap();
    held.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    held.write_all(b"GET /articles?count HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut first = [0u8; 12];
    held.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    // The refusal is written as the connection is taken, before a request
    // is read; the request, written as a client writes it, is read off
    // after it (`a_request_written_after_the_ceilings_refusal_...`).
    let out = raw(
        h.port,
        "GET /articles?count HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    let r = parse_res(&out);
    assert_eq!(r.status, 503, "{}", r.body);
    assert_eq!(
        r.header("Access-Control-Allow-Origin"),
        Some("https://app.example")
    );
    drop(held);
}

/// A body larger than a socket's send buffer -- macOS's 128 KiB, Linux's
/// first 16 KiB -- and smaller than the 1 MiB a refused connection is read
/// off: written to a socket that is gone, its write waits for room that
/// never comes, and the reset ends it every time.
const LATE_BODY: usize = 512 << 10;

/// Reads a refused connection's answer and end -- where the refusal closed
/// the socket, it had closed it by then -- then writes a request, head and
/// [`LATE_BODY`] apart as Python's `http.client` writes them, ends the
/// connection and waits for it to be over: the answer, or the error a
/// reset left.
fn written_after_the_refusal(port: u16) -> std::result::Result<String, String> {
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out)
        .map_err(|e| format!("the answer: {e}"))?;
    let head =
        format!("POST /query HTTP/1.1\r\nHost: localhost\r\nContent-Length: {LATE_BODY}\r\n\r\n");
    c.write_all(head.as_bytes())
        .map_err(|e| format!("the head: {e}"))?;
    c.write_all(&vec![b' '; LATE_BODY])
        .map_err(|e| format!("the body: {e}"))?;
    c.shutdown(std::net::Shutdown::Write)
        .map_err(|e| format!("the end: {e}"))?;
    // Over either way -- the end acknowledged, or reset -- a connection
    // has no peer; on Windows, which still names it, its TCP state says so.
    let by = std::time::Instant::now() + Duration::from_secs(30);
    #[cfg(unix)]
    let ended = |c: &TcpStream| c.peer_addr().is_err();
    #[cfg(windows)]
    let ended = fennec_http::accept::ended;
    while !ended(&c) {
        assert!(std::time::Instant::now() < by, "the connection never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Winsock tells a reset to the next read: past the end it read
    // already, a graceful end reads nothing more.
    #[cfg(windows)]
    if let Err(e) = c.read(&mut [0u8; 1]) {
        return Err(format!("after the end: {e}"));
    }
    match c.take_error() {
        Ok(None) => Ok(out),
        Ok(Some(e)) => Err(format!("after the end: {e}")),
        Err(e) => Err(format!("its error: {e}")),
    }
}

/// A client past the ceiling writing its request as the answer comes is
/// read off and its connection ended with no reset, a request sent after
/// its answer and end included. Closed with its answer, the socket reset
/// the head and the body's write failed, `EPIPE`, the 503 unread: 300
/// `http.client` clients against a ceiling of 100 read 2 968 503s and
/// 23 026 broken pipes of 26 016 refusals (Linux; 3 732 and 36 361 of
/// 40 194 on macOS). `accept`'s unit test holds the reading off; this, the
/// server's refusal going through it.
#[test]
fn a_request_written_after_the_ceilings_refusal_is_read_off_not_reset() {
    let h = start(Config {
        max_connections: 1,
        ..Config::default()
    });
    let mut held = TcpStream::connect(("127.0.0.1", h.port)).unwrap();
    held.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    held.write_all(b"GET /articles?count HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut first = [0u8; 12];
    held.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    for i in 0..3 {
        let out = written_after_the_refusal(h.port).unwrap_or_else(|e| panic!("{i}: {e}"));
        let r = parse_res(&out);
        assert_eq!(r.status, 503, "{out}");
        assert_eq!(r.header("Retry-After"), Some("1"), "{out}");
        assert_eq!(r.header("Fennec-Unserved"), Some("ceiling"), "{out}");
    }
    // The held connection is the server's still.
    held.write_all(b"GET /articles?count HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut rest = String::new();
    let _ = held.read_to_string(&mut rest);
    assert_eq!(rest.matches("HTTP/1.1 200").count(), 1, "{rest}");
}

/// A connection the server can make no thread for -- the process at its
/// thread limit, macOS's 2 048 or a cgroup's `pids.max` -- is answered as
/// the ceiling answers one: 503, `Retry-After`, the seconds in the body
/// and the CORS headers. It was closed with nothing said, and its client,
/// its request sent, read a reset. The next connection, its thread made,
/// is served. Counted in `refused_counts.rs`, a binary of its own.
#[test]
fn a_connection_with_no_thread_is_answered_503_and_told_when_to_come_back() {
    fennec_http::audit::set_delay(0);
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        cors: Some("https://app.example".into()),
        ..Config::default()
    };
    let server = Server::new(Arc::new(RwLock::new(seeded())), cfg);
    let fail = server.fail_spawns();
    let listener = server.bind().expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    fail.next(1);
    let out = raw(
        port,
        "GET /articles?count HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    let r = parse_res(&out);
    assert_eq!(r.status, 503, "{out:?}");
    assert_eq!(r.header("Retry-After"), Some("1"), "{out}");
    assert!(r.body.contains("no thread"), "{}", r.body);
    assert!(r.body.ends_with(r#""retry_after":1}"#), "{}", r.body);
    assert_eq!(
        r.header("Access-Control-Allow-Origin"),
        Some("https://app.example")
    );
    assert_eq!(r.header("Fennec-Unserved"), Some("no_thread"));
    let r = call_with(port, "GET", "/articles?count", None, &[]);
    assert_eq!(r.status, 200, "{}", r.body);
}

#[test]
fn keep_alive_serves_two_requests_on_one_connection() {
    let h = start(Config::default());
    let mut s = TcpStream::connect(("127.0.0.1", h.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(
        b"GET /articles?count HTTP/1.1\r\nHost: localhost\r\n\r\n\
          GET /articles?year=eq.1999&count HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert_eq!(out.matches("HTTP/1.1 200").count(), 2, "{out}");
    assert!(out.contains("{\"count\":3}"), "{out}");
    assert!(out.contains("{\"count\":1}"), "{out}");
}

#[test]
fn head_sends_headers_without_body() {
    let h = start(Config::default());
    let r = call(h.port, "HEAD", "/articles?count", None);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Content-Length"), Some("11"));
    assert_eq!(r.body, "");
}

#[test]
fn oversized_bodies_are_refused_by_their_length_or_their_chunks() {
    let h = start(Config {
        max_body: 32,
        ..Config::default()
    });

    let big = "x".repeat(64);
    let r = call(h.port, "POST", "/articles", Some(&big));
    assert_eq!(r.status, 413);

    // Chunked: each chunk within the ceiling and the two past it, or the
    // two within it, read as its length would have it read.
    let chunked = |parts: &[&str]| {
        let mut req = String::from(
            "POST /articles HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        for p in parts {
            req.push_str(&format!("{:x}\r\n{p}\r\n", p.len()));
        }
        req.push_str("0\r\n\r\n");
        parse_res(&raw(h.port, &req))
    };
    let half = "a".repeat(20);
    assert_eq!(chunked(&["{\"title\":\"", &half, &half, "\"}"]).status, 413);
    assert_eq!(
        chunked(&["{\"title\":", "\"short\"}"]).status,
        call(h.port, "POST", "/articles", Some("{\"title\":\"short\"}")).status
    );
}

#[test]
fn percent_encoded_values_survive() {
    let mut db = seeded();
    for stmt in
        fennec_ql::parse(r#"put articles {title: "inner space & symbol", year: 2020}"#).unwrap()
    {
        db.execute(&stmt).unwrap();
    }
    let h = start_with(Config::default(), db);

    let r = get(
        h.port,
        "/articles?title=eq.inner%20space%20%26%20symbol&select=year",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), "[{\"year\":2020}]");

    // `+` is a space too.
    let r = get(h.port, "/articles?title=contains.inner+space&count");
    assert_eq!(r.body.trim(), "{\"count\":1}");
}

// ---------------------------------------------------------------- raw query

/// `POST /query` opens everything the REST surface does not cover: DDL, `or`
/// groups, function calls. It exists so the query builder in the browser can
/// hand the same text here too.
#[test]
fn raw_fennecql_endpoint() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));

    let r = q(r#"{"query":"get articles select title where year >= $1","params":[2024]}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), "[{\"title\":\"rust book\"}]");

    // A vector parameter arrives as a nested array.
    let r = q(
        r#"{"query":"get articles select title near embed $1 limit 1","params":[[1.0,0.0,0.0]]}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("rust book"), "{}", r.body);

    // A write: the number of affected rows.
    let r = q(r#"{"query":"put articles {title: $1, year: 2030}","params":["raw"]}"#);
    assert_eq!(r.body.trim(), "{\"affected\":1}");
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":4}");

    // DDL: it has no equivalent on the REST surface.
    let r = q(r#"{"query":"create collection notes (text text)"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("notes"), "{}", r.body);
    assert!(get(h.port, "/").body.contains("notes"));

    // `collections` returns the schema list.
    let r = q(r#"{"query":"collections"}"#);
    assert!(r.body.contains("\"fields\""), "{}", r.body);

    // Errors are still JSON + the right status.
    assert_eq!(q(r#"{"query":"get nosuch"}"#).status, 404);
    assert_eq!(q(r#"{"query":"this is not a query"}"#).status, 400);
    assert_eq!(q(r#"{"params":[1]}"#).status, 400);
    assert_eq!(q("[]").status, 400);
    // A single statement: two in a row are rejected.
    assert_eq!(q(r#"{"query":"get articles get articles"}"#).status, 400);
}

/// A body holds its text, by one of its names, and its parameters, a list.
/// A member beside them is a guard its writer believes was read: `require`,
/// `dry_run` and `idempotency_key` were passed over and the rows deleted,
/// as an object of parameters was the one parameter, which no row equals.
/// `/batch` reads each line so, and refuses the whole batch.
#[test]
fn a_statement_s_body_holds_its_text_and_its_parameters_alone() {
    let h = start(Config::default());
    let unread = |name: &str| format!("a body holds `query` and `params`, not `{name}`");
    let twice = "a body names its statement once: `query` or `sql`".to_string();
    let list = "`params` is a list: [2024, \"rust\"]".to_string();
    let del = "\"query\":\"del remarks where stars > 0\"";
    let but = "\"query\":\"del remarks where body != $1\"";
    for (members, words) in [
        (format!("{del},\"require\":1"), unread("require")),
        (format!("\"dry_run\":true,{del}"), unread("dry_run")),
        (
            format!("{del},\"params\":[],\"idempotency_key\":\"k\""),
            unread("idempotency_key"),
        ),
        (
            format!("{but},\"parameters\":[\"x\"]"),
            unread("parameters"),
        ),
        (format!("{del},\"sql\":\"get remarks\""), twice.clone()),
        (format!("\"sql\":\"get remarks\",{del}"), twice),
        (
            format!("{but},\"params\":{{\"body\":\"solid\"}}"),
            list.clone(),
        ),
        (format!("{but},\"params\":\"solid\""), list.clone()),
        (format!("{but},\"params\":7"), list.clone()),
        (format!("{but},\"params\":false"), list),
    ] {
        let r = call(h.port, "POST", "/query", Some(&format!("{{{members}}}")));
        assert_eq!(why(r), words, "{members}");
        let lines = format!("{{\"query\":\"put remarks {{stars: 1}}\"}}\n{{{members}}}\n");
        let r = call(h.port, "POST", "/batch", Some(&lines));
        assert_eq!(why(r), format!("batch line 2: {words}"), "{members}");
    }
    for body in [
        r#"{"sql":"get remarks count"}"#,
        r#"{"sql":"get remarks where stars > $1 count","params":[0]}"#,
        r#"{"params":[0],"query":"get remarks where stars > $1 count"}"#,
        r#"{"query":"get remarks count","params":null}"#,
        r#"{"query":"get remarks count","params":[]}"#,
        // An empty list as Lua's and R's JSON write one, and the text's
        // other name written out with nothing in it.
        r#"{"query":"get remarks count","sql":""}"#,
        r#"{"query":"get remarks count","params":{}}"#,
        r#"{"query":"get remarks count","sql":null}"#,
        r#"{"sql":null,"params":[0],"query":"get remarks where stars > $1 count"}"#,
        r#"{"query":null,"sql":"get remarks where stars > $1 count","params":[0]}"#,
        r#"{"sql":"get remarks where stars > $1 count","params":[0],"query":null}"#,
    ] {
        let r = call(h.port, "POST", "/query", Some(body));
        assert_eq!(r.body, "[{\"count\":3}]", "{body}");
        let r = call(h.port, "POST", "/batch", Some(body));
        let batched = "{\"ok\":1,\"results\":[{\"rows\":[{\"count\":3}]}]}";
        assert_eq!(r.body, batched, "{body}");
    }
    // None given is none bound: no row is reached by it.
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(&format!("{{{but},\"params\":{{}}}}")),
    );
    assert_eq!(why(r), "parameter $1 is not bound");
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":null,"sql":null}"#),
    );
    assert_eq!(why(r), "`query` is required");
}

/// `/query`, `/batch` and `/_call/<name>` take no query string, as a row's
/// path takes none: `?dry_run=true` deleted the rows, and `?owner=eq.2`, a
/// filter on PostgREST's `/rpc`, answered everybody's.
#[test]
fn a_statement_route_takes_no_query_string() {
    let h = start(Config::default());
    let made = r#"{"query":"create statement poor() public scans as del remarks where stars < 3"}"#;
    let r = call(h.port, "POST", "/query", Some(made));
    assert_eq!(r.status, 200, "{}", r.body);
    let del = r#"{"query":"del remarks where stars > 0"}"#;
    for (target, body, words) in [
        (
            "/query?dry_run=true",
            del,
            "`/query` takes no query string: what it runs is its body",
        ),
        (
            "/batch?atomic=false",
            del,
            "`/batch` takes no query string: what it runs is its body",
        ),
        (
            "/_call/poor?limit=1",
            "",
            "`/_call/<name>` takes no query string: its arguments are its body's `params`",
        ),
    ] {
        assert_eq!(why(call(h.port, "POST", target, Some(body))), words);
    }
    assert_eq!(get(h.port, "/remarks?count").body, "{\"count\":3}");
    // A `?` with nothing after it asks for nothing.
    let r = call(h.port, "POST", "/_call/poor?", Some(""));
    assert_eq!((r.status, r.body.as_str()), (200, "{\"affected\":1}"));
}

/// Parameters keep their numbers: read as a vector, `[123456789, 19.99]`
/// handed the query the `f32`s 123456792 and 19.989999771118164, and a row
/// holding the numbers themselves was not found. The browser module read
/// them right; the same query now answers the same over HTTP.
#[test]
fn numeric_params_keep_their_values() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    for body in [
        r#"{"query":"create collection prices (n int, price float)"}"#,
        r#"{"query":"put prices {n: 123456789, price: 19.99}"}"#,
    ] {
        let r = q(body);
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = q(
        r#"{"query":"get prices select n, price where n = $1 and price = $2","params":[123456789, 19.99]}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), r#"[{"n":123456789,"price":19.99}]"#);
    // A write through them stores them as they are.
    let r = q(r#"{"query":"put prices {n: $1, price: $2}","params":[987654321, 0.1]}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let r = q(r#"{"query":"get prices select n, price where n = 987654321"}"#);
    assert_eq!(r.body.trim(), r#"[{"n":987654321,"price":0.1}]"#);
}

/// A number past an int's range is refused naming its field -- a REST
/// insert's, a PATCH's and a `/query` parameter's alike, 400 -- never
/// clamped to the nearest int; the ends are taken as written.
#[test]
fn an_int_past_its_range_is_refused_naming_the_field() {
    let h = start(Config::default());
    let refused = |r: Res, n: &str| {
        assert_eq!(r.status, 400, "{n}: {}", r.body);
        assert!(
            r.body.contains("field `year`")
                && r.body
                    .contains("from -9223372036854775808 to 9223372036854775807"),
            "{n}: {}",
            r.body
        );
    };
    for n in [
        "1e300",
        "-1e300",
        "9223372036854775808",
        "-9223372036854775809",
    ] {
        let body = format!(r#"{{"title":"far","year":{n}}}"#);
        refused(call(h.port, "POST", "/articles", Some(&body)), n);
        let body = format!(r#"{{"year":{n}}}"#);
        refused(
            call(h.port, "PATCH", "/articles?year=eq.2024", Some(&body)),
            n,
        );
        let body =
            format!(r#"{{"query":"put articles {{title: $1, year: $2}}","params":["far", {n}]}}"#);
        refused(call(h.port, "POST", "/query", Some(&body)), n);
    }
    assert_eq!(get(h.port, "/articles?count").body.trim(), "{\"count\":3}");
    assert_eq!(
        get(h.port, "/articles?year=eq.2024&count").body.trim(),
        "{\"count\":1}"
    );
    let r = call(
        h.port,
        "POST",
        "/articles",
        Some(
            r#"[{"title":"max","year":9223372036854775807},
                {"title":"min","year":-9223372036854775808}]"#,
        ),
    );
    assert_eq!(r.status, 201, "{}", r.body);
    for (title, year) in [
        ("max", "9223372036854775807"),
        ("min", "-9223372036854775808"),
    ] {
        let r = get(h.port, &format!("/articles?select=year&title=eq.{title}"));
        assert_eq!(r.body.trim(), format!(r#"[{{"year":{year}}}]"#));
    }
}

/// An `[int]` and a `[float]` keep their numbers as written -- a REST
/// insert's, a PATCH's, a `/query` text's (twice, through the parse cache)
/// and its parameters', a `/batch` line's -- where their quick read's
/// `f32`s kept 16777216 for 16777217 and 0.10000000149011612 for 0.1; an
/// element past an int's range is refused naming the field and the element.
#[test]
fn an_int_or_float_list_keeps_its_numbers() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    let r = q(r#"{"query":"create collection lists (k text, xs [int], fs [float])"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let xs = "[16777217,9007199254740993]";
    let body = format!(r#"{{"k":"rest","xs":{xs},"fs":[0.1]}}"#);
    let r = call(h.port, "POST", "/lists", Some(&body));
    assert_eq!(r.status, 201, "{}", r.body);
    let body = format!(r#"{{"k":"patched","xs":{xs},"fs":[19.99]}}"#);
    let r = call(h.port, "POST", "/lists", Some(r#"{"k":"patched"}"#));
    assert_eq!(r.status, 201, "{}", r.body);
    let r = call(h.port, "PATCH", "/lists?k=eq.patched", Some(&body));
    assert_eq!(r.status, 200, "{}", r.body);
    for _ in 0..2 {
        let r = q(&format!(
            r#"{{"query":"put lists {{k: 'text', xs: {xs}, fs: [0.1]}}"}}"#
        ));
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = q(&format!(
        r#"{{"query":"put lists {{k: 'params', xs: $1, fs: $2}}","params":[{xs},[0.1]]}}"#
    ));
    assert_eq!(r.status, 200, "{}", r.body);
    let line = format!(r#"{{"query":"put lists {{k: 'batch', xs: $1}}","params":[{xs}]}}"#);
    let r = call(h.port, "POST", "/batch", Some(&line));
    assert_eq!(r.status, 200, "{}", r.body);
    let r = q(r#"{"query":"get lists select k, xs, fs order id"}"#);
    let row = |k: &str, fs: &str| format!(r#"{{"k":"{k}","xs":{xs},"fs":{fs}}}"#);
    let want = [
        row("rest", "[0.1]"),
        row("patched", "[19.99]"),
        row("text", "[0.1]"),
        row("text", "[0.1]"),
        row("params", "[0.1]"),
        format!(r#"{{"k":"batch","xs":{xs},"fs":null}}"#),
    ];
    assert_eq!(r.body.trim(), format!("[{}]", want.join(",")));
    let r = q(r#"{"query":"get lists select k where xs = [16777217, 9007199254740993]"}"#);
    assert_eq!(r.body.matches("\"k\":").count(), 6, "{}", r.body);
    let r = q(r#"{"query":"get lists select k where xs = [16777216, 9007199254740992]"}"#);
    assert_eq!(r.body.trim(), "[]");
    for (status, r) in [
        (
            400,
            call(h.port, "POST", "/lists", Some(r#"{"xs":[1,1e20]}"#)),
        ),
        (
            400,
            q(r#"{"query":"put lists {xs: $1}","params":[[1, 1e20]]}"#),
        ),
    ] {
        assert_eq!(r.status, status, "{}", r.body);
        assert!(
            r.body.contains("field `xs`, element 1: an int is from"),
            "{}",
            r.body
        );
    }
}

/// The parameters a statement's last request read again as written are
/// read so at once (`api::parse_query`'s hint) -- a short text's kept on
/// its parse-cache entry, a long one's by its hash, a `/batch` line's too
/// -- and no answer depends on the hint: where the schema no longer keeps
/// a field's numbers, the parameters are read the quick way again. A long
/// text's documents' lists are read again alone (`fennec_ql::read_listed`),
/// a short one's text as written kept beside it.
#[test]
fn a_hint_reads_a_list_at_once_and_changes_no_answer() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    let r = q(r#"{"query":"create collection h (k text, fs [float], xs [int], v vector<2>)"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let fs = "[0.1, 0.3333333333333333]";
    let xs = "[16777217]";
    let short = |k: &str| {
        format!(
            r#"{{"query":"put h {{k: $1, fs: $2, xs: $3, v: $4}}","params":["{k}", {fs}, {xs}, [0.5, 0.25]]}}"#
        )
    };
    // A text past the parse cache's 1 024 bytes, a parameter a field.
    let long = |k: &str| {
        let docs: Vec<String> = (0..40)
            .map(|d| {
                format!(
                    "{{k: ${}, fs: ${}, xs: ${}}}",
                    3 * d + 1,
                    3 * d + 2,
                    3 * d + 3
                )
            })
            .collect();
        let params: Vec<String> = (0..40)
            .map(|d| format!(r#""{k}{d}", {fs}, {xs}"#))
            .collect();
        format!(
            r#"{{"query":"put h [{}]","params":[{}]}}"#,
            docs.join(", "),
            params.join(", ")
        )
    };
    let text = |k: &str| {
        let docs: Vec<String> = (0..40)
            .map(|d| format!("{{k: '{k}{d}', fs: {fs}, xs: {xs}, v: [0.5, 0.25]}}"))
            .collect();
        format!(r#"{{"query":"put h [{}]"}}"#, docs.join(", "))
    };
    for round in 0..3 {
        for body in [
            short(&format!("short{round}")),
            long(&format!("long{round}-")),
            text(&format!("text{round}-")),
            format!(r#"{{"query":"put h {{k: 'kept{round}', fs: {fs}, xs: {xs}}}"}}"#),
        ] {
            assert!(body.len() > 1024 || !body.contains("put h ["), "{body}");
            let r = q(&body);
            assert_eq!(r.status, 200, "{}", r.body);
        }
        let line =
            format!(r#"{{"query":"put h {{k: $1, fs: $2}}","params":["batch{round}", {fs}]}}"#);
        let r = call(h.port, "POST", "/batch", Some(&line));
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = q(r#"{"query":"get h select k, fs, xs order k"}"#);
    let rows = r.body.matches("\"k\":").count();
    assert_eq!(rows, 3 * (1 + 40 + 40 + 1 + 1), "{}", r.body);
    assert_eq!(
        r.body.matches(r#""fs":[0.1,0.3333333333333333]"#).count(),
        rows,
        "{}",
        r.body
    );
    assert_eq!(r.body.matches(r#""xs":[16777217]"#).count(), rows - 3);
    // `fs` a vector now: the hint the texts left names a parameter the
    // statement no longer reads as written, and the vector is the quick
    // read's, as it is with no hint.
    for alter in [
        "alter collection h drop field fs",
        "alter collection h add field fs vector<2>",
    ] {
        let r = q(&format!(r#"{{"query":"{alter}"}}"#));
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = q(&short("vector"));
    assert_eq!(r.status, 200, "{}", r.body);
    let r = q(&long("vector-"));
    assert_eq!(r.status, 200, "{}", r.body);
    let r = q(r#"{"query":"get h select fs where k = 'vector'"}"#);
    assert_eq!(r.body.trim(), r#"[{"fs":[0.1,0.33333334]}]"#);
    let r = q(r#"{"query":"get h select fs where k = 'vector-7'"}"#);
    assert_eq!(r.body.trim(), r#"[{"fs":[0.1,0.33333334]}]"#);
}

/// A parameter given a list of numbers and compared with a vector field
/// answers the same with or without the hint its text's last request left,
/// and whatever its elements: read at once as the hint asks, a list whose
/// `f32`s are the integers written is the vector the quick read makes of
/// it, and a vector compared with a list of numbers compares with its
/// `f32`s -- `[0.5, 2]` finds the row holding them, as on main, and `xs`
/// keeps the numbers written. A literal compared with a vector field
/// matches the same whether another literal had the text read as written,
/// and a json field's parameter too.
#[test]
fn a_list_parameter_used_as_a_vector_answers_alike_hinted_or_not() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    let ok = |body: &str| {
        let r = q(body);
        assert_eq!(r.status, 200, "{}", r.body);
        r.body
    };
    ok(r#"{"query":"create collection rh (xs [float], j json, v vector<2>)"}"#);
    ok(r#"{"query":"put rh [{id: 1, v: [1, 2]}, {id: 2, v: [0.5, 2]}, {id: 3, v: [0.1, 2]}]"}"#);
    let affected = |text: &str, p: &str| {
        let b = ok(&format!(r#"{{"query":"{text}","params":[{p}]}}"#));
        let n = b.split("\"affected\":").nth(1).unwrap_or("x");
        n.split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .to_string()
    };
    // Each text fresh, then after a request of it whose list is no
    // integers, then whose list is integers, both orders: every answer 1.
    // The last a text too long to keep, its hint kept by its hash.
    let long = format!("id > -2 -- {}\\n", "x".repeat(1100));
    let orders = [
        ("id > 0", ["[1, 2]", "[0.1, 2]", "[1, 2]"]),
        ("id >= 0", ["[0.1, 2]", "[1, 2]", "[0.1, 2]"]),
        ("id > -1", ["[0.5, 2]", "[0.5, 2]", "[0.5, 2]"]),
        (&long, ["[0.1, 2]", "[1, 2]", "[0.5, 2]"]),
    ];
    for (cond, lists) in orders {
        for field in ["xs", "j"] {
            let text = format!("set rh {{{field}: $1}} where v = $1 and {cond}");
            for p in lists {
                assert_eq!(affected(&text, p), "1", "{text} {p}");
            }
        }
    }
    let r = ok(r#"{"query":"get rh select xs, j order id"}"#);
    assert!(
        r.contains(
            r#"[{"xs":[1,2],"j":[1,2]},{"xs":[0.5,2],"j":[0.5,2]},{"xs":[0.1,2],"j":[0.1,2]}]"#
        ),
        "{r}"
    );
    // The same lists bound for `xs` alone, the hint taken at once: the
    // numbers written either way.
    for p in ["[0.1, 2]", "[1, 2]", "[16777217, 2]"] {
        ok(&format!(
            r#"{{"query":"put rh {{id: 9, xs: $1}}","params":[{p}]}}"#
        ));
        let r = ok(r#"{"query":"get rh select xs where id = 9"}"#);
        assert!(
            r.contains(&format!(r#"[{{"xs":{}}}]"#, p.replace(' ', ""))),
            "{p}: {r}"
        );
    }
    // Literals: the text read as written for `xs`, the vector compared as one.
    for (xs, v) in [
        ("[1]", "[0.5, 2]"),
        ("[0.1]", "[0.5, 2]"),
        ("[1.00000001]", "[0.1, 2]"),
    ] {
        let r = ok(&format!(
            r#"{{"query":"set rh {{xs: {xs}}} where v = {v}"}}"#
        ));
        assert!(r.contains("\"affected\":1"), "{xs} {v}: {r}");
    }
}

/// `explain` through `POST /query`: the plan is rows like any read's, one
/// object a step, and it is a read, so a read-only server answers it.
#[test]
fn explain_through_the_query_endpoint() {
    let h = start(Config {
        read_only: true,
        ..Config::default()
    });
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"explain get articles where year = $1","params":[2024]}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body.trim(),
        "[{\"plan\":\"filter: the hash index on year, 1 rows, which is the answer\"},\
         {\"plan\":\"rows: 1\"}]"
    );
}

#[test]
fn raw_query_respects_read_only() {
    let h = start(Config {
        read_only: true,
        ..Config::default()
    });
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));

    assert_eq!(q(r#"{"query":"get articles"}"#).status, 200);
    assert_eq!(q(r#"{"query":"del articles"}"#).status, 403);
    assert_eq!(q(r#"{"query":"drop collection articles"}"#).status, 403);
}

#[test]
fn raw_query_needs_the_token_too() {
    let h = start(Config {
        token: Some("secret".into()),
        ..Config::default()
    });
    assert_eq!(
        call(
            h.port,
            "POST",
            "/query",
            Some(r#"{"query":"get articles"}"#)
        )
        .status,
        401
    );
    let r = call_with(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"get articles"}"#),
        &[("Authorization", "Bearer secret")],
    );
    assert_eq!(r.status, 200);
}

#[test]
fn a_float_in_the_query_string_is_read_like_every_other_number() {
    let mut db = Database::new();
    for stmt in fennec_ql::parse(
        r#"create collection readings (label text, value float)
           put readings [
             {label: "a", value: 0.1},
             {label: "b", value: 1.5},
             {label: "c", value: -0.04729},
             {label: "d", value: 1e-300}
           ]"#,
    )
    .expect("parse")
    {
        db.execute(&stmt).expect("execute");
    }
    let h = start_with(Config::default(), db);

    // The point of the equalities: the query string and the FennecQL literal
    // that wrote the row go through the same parser, so `0.1` has to come
    // back as the very same f64 -- an equality is the cheapest way to say
    // "these two paths agree bit for bit".
    assert_eq!(rows(&get(h.port, "/readings?value=0.1").body), 1);
    assert_eq!(rows(&get(h.port, "/readings?value=-0.04729").body), 1);
    assert_eq!(rows(&get(h.port, "/readings?value=1e-300").body), 1);
    assert_eq!(rows(&get(h.port, "/readings?value=gte.1.5").body), 1);
    assert_eq!(rows(&get(h.port, "/readings?value=lt.1").body), 3);

    // Infinity has no spelling here, the same as in a JSON body and in
    // FennecQL itself. It used to be accepted only because the query string
    // reached for `str::parse` while everything else did not.
    for bad in ["inf", "Infinity", "-inf", "nan", "NaN"] {
        let r = get(h.port, &format!("/readings?value={bad}"));
        assert_eq!(r.status, 400, "{bad} should not be a number: {}", r.body);
        assert!(
            r.body.contains("expects a number"),
            "{bad}: {}",
            r.body.trim()
        );
    }

    // And the ordinary rejections still read the same way.
    for bad in ["abc", "1.2.3", "", "1e", "--1"] {
        assert_eq!(
            get(h.port, &format!("/readings?value={bad}")).status,
            400,
            "{bad:?} should not be a number"
        );
    }

    // A number past a float's range is refused naming the field and the
    // range, as a body's is, where it read as an infinity or 0.
    for (past, range) in [
        ("1e400", "at most 1.7976931348623157e308"),
        ("-1e-400", "0 or at least 5e-324"),
    ] {
        let r = get(h.port, &format!("/readings?value={past}"));
        let says = format!("`value`: number `{past}` is past a float's range: a float is {range}");
        assert!(
            r.status == 400 && r.body.contains(&says),
            "{past}: {}",
            r.body
        );
    }
}

/// `lookup` over the query string: the collection is named once and
/// everything prefixed with it configures the clause. Prefixing keeps the two
/// sides apart the way the clause's position does in FennecQL, and it is the
/// shape PostgREST uses for an embedded resource's filters.
#[test]
fn lookup_from_the_query_string() {
    let h = start(Config::default());

    let r = get(
        h.port,
        "/articles?lookup=remarks&remarks.on=article_id&select=title",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains(r#""remarks":[{"#), "{}", r.body);
    // A parent with no children keeps its row and an empty group.
    assert!(r.body.contains(r#""remarks":[]"#), "{}", r.body);

    // The child's own clauses, all prefixed.
    let r = get(
        h.port,
        "/articles?select=title&lookup=remarks&remarks.on=article_id\
         &remarks.select=stars&remarks.stars=gte.4&remarks.order=stars.desc&remarks.limit=1",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains(r#""remarks":[{"stars":5}]"#), "{}", r.body);

    // `required` lets the children decide who appears, and is what lets
    // `count` combine with a lookup at all.
    let r = get(
        h.port,
        "/articles?select=title&lookup=remarks&remarks.on=article_id&remarks.stars=gte.4&remarks.required=true",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.matches("\"title\"").count(), 1, "{}", r.body);

    let r = get(
        h.port,
        "/articles?count=true&lookup=remarks&remarks.on=article_id&remarks.stars=gte.4&remarks.required=true",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains(r#""count":1"#), "{}", r.body);
}

/// `?lookup=orders,lines` chains: the list is read left to right, each name
/// binding to the one before it, and each level keeps its own prefix. A
/// query string has no position to scope by, so the order is written out.
#[test]
fn a_chained_lookup_from_the_query_string() {
    let mut db = Database::new();
    let run = |db: &mut Database, sql: &str| {
        for stmt in fennec_ql::parse(sql).expect("parse") {
            db.execute(&stmt).expect("execute");
        }
    };
    run(&mut db, "create collection shops (name text)");
    run(
        &mut db,
        "create collection orders (shop_id int @hash, code text)",
    );
    run(
        &mut db,
        "create collection lines (order_id int @hash, item text, qty int)",
    );
    run(&mut db, r#"put shops [{name: "Merkez"}, {name: "Depo"}]"#);
    run(
        &mut db,
        r#"put orders [{shop_id: 1, code: "A"}, {shop_id: 1, code: "B"}]"#,
    );
    run(
        &mut db,
        r#"put lines [{order_id: 1, item: "kahve", qty: 2}, {order_id: 1, item: "kupa", qty: 1}]"#,
    );
    let h = start_with(Config::default(), db);

    let r = get(
        h.port,
        "/shops?select=name&lookup=orders,lines&orders.on=shop_id\
         &orders.select=code&lines.on=order_id&lines.select=item",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"name":"Merkez","orders":[{"code":"A","lines":[{"item":"kahve"},{"item":"kupa"}]},{"code":"B","lines":[]}]},{"name":"Depo","orders":[]}]"#,
        "{}",
        r.body
    );

    // Every level's own clauses, each behind its own prefix -- including a
    // condition, which must not be read as a condition on the parent.
    let r = get(
        h.port,
        "/shops?select=name&lookup=orders,lines&orders.on=shop_id&orders.select=code\
         &lines.on=order_id&lines.select=item&lines.qty=gte.2&lines.required=true",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    // Order B has no line with qty >= 2, so `required` on the lines drops
    // the order -- and the shop keeps its row, because it did not ask.
    assert_eq!(
        r.body,
        r#"[{"name":"Merkez","orders":[{"code":"A","lines":[{"item":"kahve"}]}]},{"name":"Depo","orders":[]}]"#,
        "{}",
        r.body
    );

    // A collection may appear once in a query, at any depth.
    let r = get(
        h.port,
        "/shops?lookup=orders,shops&orders.on=shop_id&shops.on=id&shops.parent=shop_id",
    );
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("itself"), "{}", r.body);

    // Nor may a chain be longer than eight, told before a level of it is
    // looked at: a request's head holds 11 000 names, each level built by
    // reading the whole query string, and none of these is a collection.
    let nine = "a,b,c,d,e,f,g,h,i";
    let r = get(h.port, &format!("/shops?lookup={nine}&a.on=shop_id"));
    assert_eq!(
        (r.status, r.body.as_str()),
        (
            400,
            r#"{"error":"`lookup` chained too deep: at most 8 levels"}"#
        )
    );
}

/// A key over several fields over the query string: `on` and `parent` list
/// as many fields each, as FennecQL's `on (org, order) = (org, id)`.
#[test]
fn a_lookup_over_several_fields_from_the_query_string() {
    let mut db = Database::new();
    for sql in [
        "create collection orders (org int, code text)",
        "create collection lines (org int, order int, n int, @sorted(org, order, n desc))",
        r#"put orders [{org: 1, code: "A"}, {org: 2, code: "B"}]"#,
        "put lines [{org: 1, order: 1, n: 1}, {org: 1, order: 1, n: 3}, {org: 2, order: 1, n: 2}, \
         {org: 2, order: 2, n: 4}, {org: 1, order: 1, n: 2}]",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let r = get(
        h.port,
        "/orders?select=code&lookup=lines&lines.on=org,order&lines.parent=org,id\
         &lines.select=n&lines.order=n.desc&lines.limit=2",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"code":"A","lines":[{"n":3},{"n":2}]},{"code":"B","lines":[{"n":4}]}]"#
    );
    for (target, needle) in [
        (
            "/orders?lookup=lines&lines.on=org,order",
            "a field of each side for each part",
        ),
        (
            "/orders?lookup=lines&lines.on=org,n&lines.parent=org,id",
            "@sorted(org, n)",
        ),
    ] {
        let r = get(h.port, target);
        assert_eq!(r.status, 400, "{target} -> {}", r.body);
        assert!(r.body.contains(needle), "{target} -> {}", r.body);
    }
}

/// A level that folds over the query string: `<name>.select` aggregates as
/// the query's own `select` does, `<name>.group` groups it, and a lookup
/// off a query's groups names a column of its list in `<name>.parent`.
#[test]
fn a_level_that_folds_from_the_query_string() {
    let mut db = Database::new();
    for sql in [
        "create collection shops (name text)",
        "create collection orders (shop int @hash, total int, status text)",
        r#"put shops [{name: "Merkez"}, {name: "Depo"}]"#,
        r#"put orders [{shop: 1, total: 10, status: "paid"}, {shop: 1, total: 5, status: "open"},
           {shop: 1, total: 1, status: "paid"}]"#,
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    let h = start_with(Config::default(), db);
    let r = get(
        h.port,
        "/shops?select=name&lookup=orders&orders.on=shop&orders.select=count(*),sum(total)",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"name":"Merkez","orders":[{"count":3,"sum(total)":16}]},{"name":"Depo","orders":[{"count":0,"sum(total)":null}]}]"#
    );
    let r = get(
        h.port,
        "/shops?select=name&lookup=orders&orders.on=shop&orders.select=status,count(*)\
         &orders.group=status&orders.order=count(*).desc&orders.limit=1",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"name":"Merkez","orders":[{"status":"paid","count":2}]},{"name":"Depo","orders":[]}]"#
    );
    // The item that counts, whatever it is called, and not one called `count`.
    let counted = "orders.group=status&orders.order=count(*).desc&orders.limit=1";
    let level = "/shops?select=name&limit=1&lookup=orders&orders.on=shop";
    let r = get(
        h.port,
        &format!(
            "{level}&orders.select=status,count(*)%20as%20n,min(total)%20as%20count&{counted}"
        ),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains(r#"{"status":"paid","n":2,"#), "{}", r.body);
    for query in [
        format!("{level}&orders.select=status,sum(total)%20as%20count&{counted}"),
        "/orders?select=status,sum(total)%20as%20count&group=status&order=count(*).desc".into(),
    ] {
        let r = get(h.port, &query);
        assert_eq!(r.status, 400, "{query}: {}", r.body);
        assert!(
            r.body.contains("`order count(*)`: not a column"),
            "{}",
            r.body
        );
    }
    let r = get(
        h.port,
        "/orders?select=shop,sum(total)&group=shop\
         &lookup=shops&shops.on=id&shops.parent=shop&shops.select=name",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.body,
        r#"[{"shop":1,"sum(total)":16,"shops":[{"name":"Merkez"}]}]"#
    );
    let r = get(
        h.port,
        "/orders?select=shop,sum(total)&group=shop&lookup=shops&shops.on=id&shops.parent=nope",
    );
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("not a column"), "{}", r.body);
    // A page beside a level's one row, as beside the query's own.
    let level = "/shops?select=name&lookup=orders&orders.on=shop&orders.select=sum(total)";
    let r = get(h.port, &format!("{level}&orders.limit=1"));
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("together with `limit`"), "{}", r.body);
    let r = get(
        h.port,
        &format!("{level}&orders.order=total.desc&orders.limit=1&name=eq.Merkez"),
    );
    assert_eq!(
        r.body,
        r#"[{"name":"Merkez","orders":[{"sum(total)":10}]}]"#
    );
}

/// Every way of getting it wrong, with the status the shape implies.
#[test]
fn lookup_from_the_query_string_is_checked() {
    let h = start(Config::default());
    for (target, status, needle) in [
        ("/articles?lookup=remarks", 400, "remarks.on"),
        ("/articles?lookup=nosuch&nosuch.on=x", 404, "nosuch"),
        (
            "/articles?lookup=remarks&remarks.on=nope",
            404,
            "remarks.nope",
        ),
        (
            "/articles?lookup=remarks&remarks.on=article_id&remarks.nofield=1",
            404,
            "nofield",
        ),
        (
            "/articles?lookup=remarks&remarks.on=article_id&count=true",
            400,
            "required",
        ),
        ("/articles?lookup=articles&articles.on=id", 400, "itself"),
    ] {
        let r = get(h.port, target);
        assert_eq!(r.status, status, "{target} -> {}", r.body);
        assert!(r.body.contains(needle), "{target} -> {}", r.body);
    }

    // A prefixed key must not be read as a condition on the parent: without
    // the skip, `remarks.stars` would be looked for as an article field.
    let r = get(
        h.port,
        "/articles?year=gte.2020&lookup=remarks&remarks.on=article_id&remarks.stars=gte.4",
    );
    assert_eq!(r.status, 200, "{}", r.body);
}

/// A `sparse<N>` field over JSON: written and read back as pgvector's text
/// form, the one form every transport takes, and searched by `near` --
/// through `/query` with the vector a parameter, and through `/<name>/near`.
#[test]
fn sparse_vectors_over_json() {
    let mut db = Database::new();
    db.execute(
        &fennec_ql::parse_one("create collection docs (title text, s sparse<30522> @inverted)")
            .unwrap(),
    )
    .unwrap();
    let h = start_with(Config::default(), db);
    let body = r#"{"query":"put docs [{title: \"one\", s: $1}, {title: \"two\", s: $2}]","params":["{1:0.5,3:0.25}/30522","{3:2}/30522"]}"#;
    let r = call(h.port, "POST", "/query", Some(body));
    assert_eq!(r.status, 200, "{}", r.body);
    let r = get(h.port, "/docs?select=title,s&order=id");
    assert!(
        r.body.contains(r#""s":"{1:0.5,3:0.25}/30522""#),
        "{}",
        r.body
    );

    let body = r#"{"query":"get docs select title near s $1 limit 1","params":["{3:1}/30522"]}"#;
    let r = call(h.port, "POST", "/query", Some(body));
    assert!(r.body.contains(r#""title":"two""#), "{}", r.body);
    assert!(r.body.contains(r#""_score":2"#), "{}", r.body);

    let r = call(
        h.port,
        "POST",
        "/docs/near",
        Some(r#"{"field":"s","vector":"{1:1}/30522","limit":5}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(rows(&r.body), 1, "{}", r.body);
    let r = call(
        h.port,
        "POST",
        "/docs/near",
        Some(r#"{"field":"s","vector":[1,2,3],"limit":5}"#),
    );
    assert_eq!(r.status, 400, "{}", r.body);
}

/// `POST /<name>` makes documents: one naming an id that is taken is 409,
/// and nothing of the request is written. `insert` over `/query` the same;
/// `put` writes over.
#[test]
fn a_post_and_an_insert_refuse_a_taken_id() {
    let h = start_with(Config::default(), Database::new());
    call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"create collection n (t text)"}"#),
    );
    assert_eq!(
        call(h.port, "POST", "/n", Some(r#"{"id": 3, "t": "a"}"#)).status,
        201
    );
    let r = call(
        h.port,
        "POST",
        "/n",
        Some(r#"[{"id": 4, "t": "b"}, {"id": 3, "t": "c"}]"#),
    );
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(rows(&get(h.port, "/n").body), 1);
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"insert n {id: 3, t: \"d\"}"}"#),
    );
    assert_eq!(r.status, 409, "{}", r.body);
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"put n {id: 3, t: \"e\"}"}"#),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(get(h.port, "/n").body.contains("\"e\""));
}

/// A value a `@unique` field holds already is 409 as a taken id is, from a
/// `POST` and a `put` over `/query` alike, and the schema says `unique`.
#[test]
fn a_unique_field_taken_is_a_conflict() {
    let h = start_with(Config::default(), Database::new());
    call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"create collection u (email text @unique)"}"#),
    );
    assert_eq!(
        call(h.port, "POST", "/u", Some(r#"{"email": "a@x"}"#)).status,
        201
    );
    let r = call(h.port, "POST", "/u", Some(r#"{"email": "a@x"}"#));
    assert_eq!(r.status, 409, "{}", r.body);
    let r = call(
        h.port,
        "POST",
        "/query",
        Some(r#"{"query":"put u {email: \"a@x\"}"}"#),
    );
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(rows(&get(h.port, "/u").body), 1);
    let r = call(h.port, "POST", "/query", Some(r#"{"query":"describe u"}"#));
    assert!(r.body.contains("\"unique\""), "{}", r.body);
}

/// A `@unique` field that keeps `@text` beside it refuses a value it holds
/// on every route -- `POST`, `/query`, `/batch` -- and `match` searches it;
/// the schema names both. Kept as the last one written, the `@unique` was
/// dropped and every one of these took the duplicate.
#[test]
fn a_unique_field_beside_a_text_index_is_a_conflict_and_searched() {
    let h = start_with(Config::default(), Database::new());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    let r = q(r#"{"query":"create collection a (email text nocase @unique @text)"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    for e in ["x@y.z", "p@q.r"] {
        let r = call(
            h.port,
            "POST",
            "/a",
            Some(&format!(r#"{{"email": "{e}"}}"#)),
        );
        assert_eq!(r.status, 201, "{}", r.body);
    }
    let tries = [
        call(h.port, "POST", "/a", Some(r#"{"email": "X@y.z"}"#)),
        q(r#"{"query":"insert a {email: \"x@y.z\"}"}"#),
        q(r#"{"query":"set a {email: \"x@y.z\"} where id = 2"}"#),
        q(r#"{"query":"put a $1","params":[[{"email":"x@Y.z"}]]}"#),
        call(
            h.port,
            "POST",
            "/batch",
            Some(concat!(
                r#"{"query":"put a {email: \"n@x.y\"}"}"#,
                "\n",
                r#"{"query":"put a {email: \"N@x.y\"}"}"#
            )),
        ),
    ];
    for r in tries {
        assert_eq!(r.status, 409, "{}", r.body);
        assert!(r.body.contains("`a.email` is unique"), "{}", r.body);
    }
    assert_eq!(rows(&get(h.port, "/a").body), 2);
    let r = q(r#"{"query":"get a select id match email \"p\""}"#);
    assert!(
        r.body.contains(r#""id":2"#) && !r.body.contains(r#""id":1"#),
        "{}",
        r.body
    );
    let r = get(h.port, "/collections");
    assert!(
        r.body
            .contains(r#""index":"unique","also":"text(k1=0.9, b=0.4)""#),
        "{}",
        r.body
    );
    // Any other second index is refused where it is declared.
    let r = q(r#"{"query":"create collection b (k text @unique @sorted)"}"#);
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(
        r.body
            .contains("`k` has two indexes it cannot keep together"),
        "{}",
        r.body
    );
}

/// A `json` field over HTTP: an object in a body is its value, every number
/// in it as written -- a list of numbers alone too, which is a vector in a
/// typed field's place -- a path filters the query string and `/query`, and
/// a `PATCH` names one to set a key inside the field.
#[test]
fn a_json_field_is_native_over_http() {
    let h = start(Config::default());
    let q = |body: &str| call(h.port, "POST", "/query", Some(body));
    let r = q(r#"{"query":"create collection docs (title text, meta json)"}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let r = call(
        h.port,
        "POST",
        "/docs",
        Some(
            r#"[{"title":"a","meta":{"lang":"tr","source":{"rank":3,"site":"x"}}},
                {"title":"b","meta":[19.99, 12345678901]},
                {"title":"c","meta":{"lang":"en","source":{"rank":1.5}}}]"#,
        ),
    );
    assert_eq!(r.status, 201, "{}", r.body);
    let r = get(h.port, "/docs?select=title,meta&title=eq.b");
    assert_eq!(
        r.body.trim(),
        r#"[{"title":"b","meta":[19.99,12345678901]}]"#
    );

    let r = get(h.port, "/docs?select=title&meta.lang=tr");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), r#"[{"title":"a"}]"#);
    let r = get(
        h.port,
        "/docs?select=title&meta.source.rank=gte.1.5&order=meta.source.rank.desc",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body.trim(), r#"[{"title":"a"},{"title":"c"}]"#);

    let r =
        q(r#"{"query":"get docs select title, meta.source where meta.lang = $1","params":["en"]}"#);
    assert_eq!(
        r.body.trim(),
        r#"[{"title":"c","meta.source":{"rank":1.5}}]"#
    );
    // An object as a parameter.
    let r =
        q(r#"{"query":"put docs {title: $1, meta: $2}","params":["d",{"lang":"de","n":[1,2]}]}"#);
    assert_eq!(r.status, 200, "{}", r.body);
    let r = get(h.port, "/docs?select=meta&title=eq.d");
    assert_eq!(r.body.trim(), r#"[{"meta":{"lang":"de","n":[1,2]}}]"#);

    let r = call(
        h.port,
        "PATCH",
        "/docs?title=eq.a",
        Some(r#"{"meta.lang":"az"}"#),
    );
    assert_eq!(r.body.trim(), "{\"updated\":1}", "{}", r.body);
    let r = get(h.port, "/docs?select=meta&title=eq.a");
    assert_eq!(
        r.body.trim(),
        r#"[{"meta":{"lang":"az","source":{"rank":3,"site":"x"}}}]"#
    );
    // A key twice in an object is refused.
    let r = call(h.port, "POST", "/docs", Some(r#"{"meta":{"a":1,"a":2}}"#));
    assert_eq!(r.status, 400, "{}", r.body);

    // `meta.*` was the key `*`, which no row held: a column of nulls, and a
    // filter that deleted every row.
    let all = get(h.port, "/docs").body;
    let says = "`meta.*` is no column: every one is `*`, a json field's `meta.k`";
    for (method, target, body) in [
        ("GET", "/docs?select=meta.*", None),
        ("GET", "/docs?select=title,meta.source.*", None),
        ("GET", "/docs?order=meta.*.desc", None),
        ("GET", "/docs?meta.*=eq.1", None),
        ("GET", "/docs?where=meta.*%20is%20null", None),
        ("DELETE", "/docs?meta.*=is.null", None),
        ("PATCH", "/docs?meta.*=is.null", Some(r#"{"title":"z"}"#)),
        ("PATCH", "/docs?title=eq.a", Some(r#"{"meta.*":1}"#)),
        ("POST", "/docs", Some(r#"{"title":"z","meta.*":1}"#)),
        ("POST", "/docs?returning=meta.*", Some(r#"{"title":"z"}"#)),
    ] {
        let r = call(h.port, method, target, body);
        assert_eq!(r.status, 400, "{method} {target}: {}", r.body);
        let says = match target.contains("source") {
            true => says.replace("meta.", "meta.source."),
            false => says.to_string(),
        };
        assert!(r.body.contains(&says), "{method} {target}: {}", r.body);
    }
    assert_eq!(get(h.port, "/docs").body, all, "nothing was written");

    // A list of numbers is kept as written, in the statement's text and as
    // a parameter, alone and in a batch, and a path compared with one
    // finds it: read into a vector's f32s, 12345678901 was 12345679000.
    let many = "[0.1,12345678901,3.141592653589793,19.99]";
    let r = q(&format!(
        r#"{{"query":"put docs {{title: \"l\", meta: {many}}}"}}"#
    ));
    assert_eq!(r.status, 200, "{}", r.body);
    let r = q(&format!(
        r#"{{"query":"put docs {{title: $1, meta: $2}}","params":["p",{many}]}}"#
    ));
    assert_eq!(r.status, 200, "{}", r.body);
    let line =
        format!(r#"{{"query":"set docs {{meta.n: $1}} where title = $2","params":[{many},"a"]}}"#);
    let r = call(h.port, "POST", "/batch", Some(&line));
    assert_eq!(r.status, 200, "{}", r.body);
    for t in ["l", "p"] {
        let r = get(h.port, &format!("/docs?select=meta&title=eq.{t}"));
        assert_eq!(r.body.trim(), format!(r#"[{{"meta":{many}}}]"#));
    }
    let r = get(h.port, "/docs?select=meta.n&title=eq.a");
    assert_eq!(r.body.trim(), format!(r#"[{{"meta.n":{many}}}]"#));
    let r = q(&format!(
        r#"{{"query":"get docs select title where meta = $1 order title","params":[{many}]}}"#
    ));
    assert_eq!(r.body.trim(), r#"[{"title":"l"},{"title":"p"}]"#);
}

/// An object's members are in no order (RFC 8259), so a field is written
/// before the paths into it, wherever its body names either: written in
/// turn, `{"meta.a": 1, "meta": {"b": 2}}` stored `{"b": 2}`, and the same
/// object turned round both.
#[test]
fn a_field_goes_before_the_paths_into_it() {
    let h = start(Config::default());
    let made = r#"{"query":"create collection docs (title text, meta json)"}"#;
    assert_eq!(call(h.port, "POST", "/query", Some(made)).status, 200);
    for (id, (body, meta)) in (1..).zip([
        (r#"{"meta.a":1,"meta":{"b":2}}"#, r#"{"a":1,"b":2}"#),
        (r#"{"meta":{"b":2},"meta.a":1}"#, r#"{"a":1,"b":2}"#),
        (
            r#"{"meta.s.r":3,"title":"t","meta.s":{"q":4},"meta.a":1,"meta":{"b":2}}"#,
            r#"{"a":1,"b":2,"s":{"q":4,"r":3}}"#,
        ),
    ]) {
        let stored = || {
            let r = get(h.port, &format!("/docs?select=meta&id={id}"));
            assert_eq!(r.body, format!("[{{\"meta\":{meta}}}]"), "{body}");
        };
        let r = call(h.port, "POST", "/docs", Some(body));
        assert_eq!((r.status, r.body.as_str()), (201, "{\"inserted\":1}"));
        stored();
        for method in ["PATCH", "PUT"] {
            let row = format!("/docs/{id}");
            let was = call(h.port, "PATCH", &row, Some(r#"{"meta":{"z":0}}"#));
            assert_eq!(was.status, 200, "{}", was.body);
            let r = call(h.port, method, &row, Some(body));
            assert_eq!(r.status, 200, "{method} {body}: {}", r.body);
            stored();
        }
    }
}

/// A parameter the text does not name is refused at `/query` with nothing
/// written: `put articles $1` handed two documents wrote the first and
/// answered 200, and `'$1'` in quotes is a text, which every row differs
/// from, whether or not a `$2` follows. One missing is refused too, where it
/// was an answer over no rows. A `/batch`'s lines may share one list, each
/// naming its part of it.
#[test]
fn a_parameter_no_text_names_is_refused_but_in_a_batch() {
    let h = start(Config::default());
    let post = |body: &str| call(h.port, "POST", "/query", Some(body));
    let before = post(r#"{"query":"get articles order id"}"#).body;
    for (sql, params, says) in [
        (
            "put articles $1",
            r#"[{"title":"a"},{"title":"b"},{"title":"c"}]"#,
            "3 parameters were given and the text does not name `$2`: a list of documents is \
             one parameter, `[docs]`",
        ),
        (
            "del articles where title != '$1'",
            r#"["a"]"#,
            "1 parameter was given and the text does not name `$1`: in quotes, `'$1'` is a text",
        ),
        (
            "del articles where title != '$1' and year > $2",
            r#"["a", 0]"#,
            "2 parameters were given and the text does not name `$1`: in quotes, `'$1'` is a text",
        ),
        (
            "insert articles {title: $1, year: $3}",
            r#"["a", 1, 2]"#,
            "3 parameters were given and the text does not name `$2`",
        ),
        (
            "get articles where year > $1 and year > $2 limit 1",
            "[1, 2, 3, 4]",
            // And no more: a `get` takes no documents to be told of.
            "4 parameters were given and the text does not name `$3`: in quotes",
        ),
        (
            "del articles where title = 'nobody' and year > $1",
            "[]",
            "parameter $1 is not bound",
        ),
        (
            "del articles where title = $1 and year > $2",
            r#"["nobody"]"#,
            "parameter $2 is not bound",
        ),
    ] {
        // Counted as its text is read, then as its kept statement is.
        for _ in 0..2 {
            let r = post(&format!(r#"{{"query":"{sql}","params":{params}}}"#));
            assert_eq!(r.status, 400, "{sql}: {}", r.body);
            assert!(r.body.contains(says), "{sql}: {}", r.body);
        }
    }
    assert_eq!(post(r#"{"query":"get articles order id"}"#).body, before);
    // One for each place, in whatever order it names them; and none.
    for body in [
        r#"{"query":"get articles where year > $2 and title != $1 limit 1","params":["", 0]}"#,
        r#"{"query":"get articles limit 1","params":[]}"#,
        r#"{"query":"put articles $1","params":[[{"title":"a"},{"title":"b"}]]}"#,
    ] {
        let r = post(body);
        assert_eq!(r.status, 200, "{body}: {}", r.body);
    }
    let list = r#""params":["a", 2001, "b"]"#;
    let r = call(
        h.port,
        "POST",
        "/batch",
        Some(&format!(
            "{{\"query\":\"set articles {{year: $2}} where title = $1 require 1\",{list}}}\n\
             {{\"query\":\"set articles {{year: $2}} where title = $3 require 1\",{list}}}\n"
        )),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    // A query string has no list, and a `$1` it writes names nothing.
    for (method, path, body) in [
        (
            "GET",
            "/articles?where=title%20=%20'nobody'%20and%20year%20=%20$1",
            None,
        ),
        (
            "DELETE",
            "/articles?where=title%20=%20'nobody'%20and%20year%20=%20$1",
            None,
        ),
        (
            "PATCH",
            "/articles?where=title%20=%20'nobody'%20and%20year%20=%20$1",
            Some(r#"{"year":1}"#),
        ),
    ] {
        let r = call(h.port, method, path, body);
        assert_eq!(r.status, 400, "{method}: {}", r.body);
        assert!(
            r.body.contains("parameter $1 is not bound"),
            "{method}: {}",
            r.body
        );
    }
    let r = get(h.port, "/articles?where=title%20!=%20'$1'%20limit%20");
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(get(h.port, "/articles?where=title%20!=%20'$1'").status, 200);
}

/// A value a `/batch`'s line is handed is named by its own text, or by
/// another line's handed an equal list, or is an empty list; else the batch is
/// refused before any of it runs, naming the line, the place and what to
/// write. `put articles $1` handed two documents, the list one `[ ]` short,
/// wrote the first and said nothing of the second, where `/query` refuses it.
#[test]
fn a_batch_s_value_no_line_names_is_refused() {
    let h = start(Config::default());
    let post = |body: &str| call(h.port, "POST", "/batch", Some(body));
    let rows = || call(h.port, "GET", "/articles?order=id", None).body;
    let before = rows();
    let line = |text: &str, params: &str| format!(r#"{{"query":"{text}","params":{params}}}"#);
    let docs = r#"[{"title":"a"},{"title":"b"}]"#;
    let (year, title) = (
        "set articles {year: $2} where title = $1",
        "del articles where title = $1 and year = 0",
    );
    let nor = "nor does another line handed an equal list";
    for (body, at, says) in [
        (
            line("put articles $1", docs),
            0,
            format!(
                "batch line 1: 2 parameters were given and the text does not name `$2`, {nor}: \
                 a list of documents is one parameter, `[docs]`"
            ),
        ),
        // Named by the body's line, a blank one counted, as a text that does
        // not parse is; `at` counts the statements.
        (
            format!(
                "{}\n\n{}\n",
                line(title, r#"["x"]"#),
                line("put articles $1", docs)
            ),
            1,
            format!("batch line 3: 2 parameters were given and the text does not name `$2`, {nor}"),
        ),
        // Beside a line that names it of another list.
        (
            format!(
                "{}\n{}",
                line(year, r#"["a", 1]"#),
                line(title, r#"["a", 2]"#)
            ),
            1,
            format!("batch line 2: 2 parameters were given and the text does not name `$2`, {nor}"),
        ),
        (
            line("del articles where title != '$1'", r#"["a"]"#),
            0,
            format!(
                "batch line 1: 1 parameter was given and the text does not name `$1`, {nor}: \
                 in quotes, `'$1'` is a text"
            ),
        ),
        // A read's, and one of a batch whose lines each land on their own.
        (
            line("get articles where year > $1 limit 1", "[1, 2]"),
            0,
            format!("does not name `$2`, {nor}"),
        ),
        (
            format!(
                "{}\n{}\n{}",
                line("put articles {title: $1}", r#"["landed"]"#),
                line("compact", "[]"),
                line("put articles {title: $1, year: $3}", r#"["a", 1, 2]"#)
            ),
            2,
            format!("batch line 3: 3 parameters were given and the text does not name `$2`, {nor}"),
        ),
    ] {
        // As its texts are first read, and then as their statements are kept.
        for _ in 0..2 {
            let r = post(&body);
            assert_eq!(r.status, 400, "{body}: {}", r.body);
            assert!(r.body.contains(&says), "{body}: {}", r.body);
            let stopped = format!(r#""completed":0,"at":{at}"#);
            assert!(r.body.contains(&stopped), "{body}: {}", r.body);
        }
    }
    // One too few is told as it was, whatever another line has to spare.
    let r = post(&format!(
        "{}\n{}",
        line("put articles $1", docs),
        line(year, r#"["a"]"#)
    ));
    assert!(
        r.body.contains("query error: parameter $2 is not bound"),
        "{}",
        r.body
    );
    assert!(r.body.contains(r#""at":1"#), "{}", r.body);
    assert_eq!(rows(), before);

    // A list is another's by its numbers as written, whichever way they were
    // read: 1234567890124 is the `f32` 1234567890123 is.
    let apart = |a: &str, b: &str| {
        let ids = line("get articles where id in $1 count", &format!("[[{a}], 7]"));
        let year = line("get articles where year = $2 count", &format!("[[{b}], 7]"));
        format!("{ids}\n{year}")
    };
    for (a, b) in [
        ("1234567890123", "1234567890124"),
        ("0.1", "0.10000000000000002"),
    ] {
        // Twice, the first line's list read as written at once from then on.
        for _ in 0..2 {
            let r = post(&apart(a, b));
            assert_eq!(r.status, 400, "{a}, {b}: {}", r.body);
            let says = format!(
                "batch line 1: 2 parameters were given and the text does not name `$2`, {nor}"
            );
            assert!(r.body.contains(&says), "{}", r.body);
            let r = post(&apart(a, a));
            assert_eq!(r.status, 200, "{a}: {}", r.body);
        }
    }

    // A list shared, one of its values a list of numbers: the line that names
    // it reads it as written from its second request, the other as before.
    let list = "[[1, 2], 1990]";
    let shared = format!(
        "{}\n{}",
        line("get articles where id in $1 count", list),
        line("get articles where year > $2 count", list)
    );
    let first = post(&shared);
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(post(&shared).body, first.body);
    // An empty list to spare.
    let left = line(
        "set articles {year: $3} where title = $2",
        r#"[[], "nobody", 1]"#,
    );
    assert_eq!(post(&left).status, 200);
}

/// An empty list is no value too many of a text's own list, wherever it stands
/// in it: it holds no document and no value to pass over in silence, and every
/// release before took it. Any other is refused as it was, nothing written.
#[test]
fn an_empty_list_to_spare_is_taken_at_query() {
    let h = start(Config::default());
    let set = "set articles {year: year + $3} where id = $2";
    let send = |params: &str| {
        let body = format!(r#"{{"query":"{set}","params":{params}}}"#);
        call(h.port, "POST", "/query", Some(&body))
    };
    let year = || get(h.port, "/articles?id=1&select=year").body;
    for (n, params) in [(1, "[[], 1, 1]"), (2, "[[], 1, 1, [], []]")] {
        let r = send(params);
        assert_eq!((r.status, r.body.as_str()), (200, r#"{"affected":1}"#));
        assert_eq!(year(), format!(r#"[{{"year":{}}}]"#, 2024 + n));
    }
    for (params, spare) in [
        ("[0, 1, 1]", 1),
        ("[null, 1, 1]", 1),
        ("[[[]], 1, 1]", 1),
        (r#"[[], 1, 1, "memo"]"#, 4),
        ("[[], 1, 1, {}]", 4),
    ] {
        let why = why(send(params));
        let says = format!("given and the text does not name `${spare}`: in quotes");
        assert!(why.contains(&says), "{params}: {why}");
    }
    let why = why(send("[[], 1]"));
    assert!(why.contains("parameter $3 is not bound"), "{why}");
    assert_eq!(year(), r#"[{"year":2026}]"#);
}

/// A native replica of 0.2.0 or 1.0.0-rc.1 sends one statement to `/query` with
/// the list its app made, which its own release took whatever it held past the
/// text's places, and the line left of a text whose `put` was handed no
/// documents with the text's. Told by the key a replica makes, it is held to
/// what the text names and no more: refused, the write was put back on the
/// device and lost.
#[test]
fn a_replica_s_statement_is_taken_with_the_list_its_app_made() {
    let h = start(Config::default());
    let send = |key: &str, query: &str, params: &str| {
        let body = format!(r#"{{"query":"{query}","params":{params}}}"#);
        let key = [("Idempotency-Key", key)];
        call_with(h.port, "POST", "/query", Some(&body), &key)
    };
    let set = "set articles {year: year + $2} where id = $1";
    // Of `insert remarks $1 if absent; set articles ...`.
    let left = "set articles {year: year + $3} where id = $2";
    for (n, (text, params)) in [
        (set, r#"[1, 1, "spare"]"#),
        (set, "[1, 1, null]"),
        (set, "[1, 1, 2, 3]"),
        (left, "[[], 1, 1]"),
        (left, r#"[[{"id": 9}], 1, 1]"#),
    ]
    .into_iter()
    .enumerate()
    {
        let key = format!("fennec-9b2f6c1e-0f7a-4b52-8a51-3f2d7c1e01{n:02}");
        let r = send(&key, text, params);
        assert_eq!((r.status, r.body.as_str()), (200, r#"{"affected":1}"#));
        let row = get(h.port, "/articles?id=1&select=year").body;
        assert_eq!(row, format!(r#"[{{"year":{}}}]"#, 2025 + n));
    }
    // Any other key's is counted, and none may miss a value.
    let r = send("order-7", set, r#"[1, 1, "spare"]"#);
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("the text does not name `$3`"), "{}", r.body);
    let r = send("fennec-9b2f6c1e-0f7a-4b52-8a51-3f2d7c1e0199", set, "[1]");
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("parameter $2 is not bound"), "{}", r.body);
}

/// A native replica, 0.2.0's and 1.0.0-rc.1's as today's, sends a text's `set`
/// and `del` with the text's whole list beside an `insert` of a list of its
/// own, and today's a patch of a row the server has not answered with that
/// row's key past it (`fennec_abi::sync`). No line names what the others are
/// handed, and the write is taken, told by the key a replica makes: refused,
/// it was put back on the device and lost.
#[test]
fn a_replica_s_batch_is_taken_as_it_sends_it() {
    let h = start(Config::default());
    let send = |key: &str, body: &str| {
        let key = [("Idempotency-Key", key)];
        call_with(h.port, "POST", "/batch", Some(body), &key)
    };
    // `insert articles {title: $1}; set articles {year: year + $3} where
    // title = $2`, and the last statement alone over a row inserted before.
    let insert = concat!(
        r#"{"query":"insert articles [{title: $1}]","params":["new"]}"#,
        "\n",
        r#"{"query":"set articles {year: year + $3} where title = $2","params":["new","nobody",1]}"#
    );
    let patch = concat!(
        r#"{"query":"set articles {year: year + $1} where id = $2","params":[1,1000000000000000]}"#,
        "\n",
        r#"{"query":"set articles {year: year + $1} where title in [$3]","params":[1,1000000000000000,"new"]}"#
    );
    for (n, body) in [insert, patch].iter().enumerate() {
        let r = send("order-7", body);
        assert_eq!(r.status, 400, "{body}: {}", r.body);
        assert!(r.body.contains("does not name `$"), "{}", r.body);
        let r = send(
            &format!("fennec-9b2f6c1e-0f7a-4b52-8a51-3f2d7c1e00{n:02}"),
            body,
        );
        assert_eq!(r.status, 200, "{body}: {}", r.body);
    }
    // Held to what each names all the same.
    let r = send(
        "fennec-9b2f6c1e-0f7a-4b52-8a51-3f2d7c1e0003",
        r#"{"query":"set articles {year: $2} where title = $1","params":["new"]}"#,
    );
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("parameter $2 is not bound"), "{}", r.body);
}

/// `limit $n`, `offset $n` and `top $n` over `/query` and a `/batch` line
/// answer what the numbers written answer, through the plain `get`'s JSON
/// path, `near`, a `lookup` level and a facet; a parameter the number
/// written would be refused for is refused, 400, in the same words; and a
/// query string, which has no parameters, says which one it lacks.
#[test]
fn a_page_takes_its_counts_as_parameters() {
    let h = start(Config::default());
    let post = |body: &str| call(h.port, "POST", "/query", Some(body));
    // The texts hold no quote to escape.
    let json_string = |s: &str| format!("\"{s}\"");
    for (written, with, params) in [
        (
            "get articles select title order year limit 2 offset 1",
            "get articles select title order year limit $1 offset $2",
            "[2, 1]",
        ),
        (
            "get articles select title where year > 2000 limit 1",
            "get articles select title where year > $1 limit $2",
            "[2000, 1]",
        ),
        (
            "get articles select title near embed [1.0, 0.0, 0.0] limit 2 offset 1",
            "get articles select title near embed $1 limit $2 offset $3",
            "[[1.0, 0.0, 0.0], 2, 1]",
        ),
        (
            "get articles select title order year limit 2 lookup remarks on article_id order stars limit 1 offset 1",
            "get articles select title order year limit $1 lookup remarks on article_id order stars limit $2 offset $3",
            "[2, 1, 1]",
        ),
        (
            "get articles select title limit 0 facet year top 2",
            "get articles select title limit $1 facet year top $2",
            "[0, 2.0]",
        ),
    ] {
        let want = post(&format!("{{\"query\":{}}}", json_string(written)));
        assert_eq!(want.status, 200, "{written}: {}", want.body);
        let got = post(&format!(
            "{{\"query\":{},\"params\":{params}}}",
            json_string(with)
        ));
        assert_eq!(got.status, 200, "{with}: {}", got.body);
        assert_eq!(got.body, want.body, "{with}");
        let line = format!("{{\"query\":{},\"params\":{params}}}\n", json_string(with));
        let batch = call(h.port, "POST", "/batch", Some(&line));
        assert_eq!(batch.status, 200, "{}", batch.body);
        assert!(batch.body.contains(want.body.trim()), "{}", batch.body);
    }
    for (params, says) in [
        ("[-1]", "`limit` takes a whole number from 0, not -1"),
        ("[1.5]", "`limit` takes a whole number from 0, not 1.5"),
        (
            "[\"3\"]",
            "`limit` takes a whole number from 0, not \\\"3\\\"",
        ),
        ("[null]", "`limit` takes a whole number from 0, not null"),
        ("[]", "parameter $1 is not bound"),
    ] {
        let r = post(&format!(
            "{{\"query\":\"get articles limit $1\",\"params\":{params}}}"
        ));
        assert_eq!(r.status, 400, "{params}: {}", r.body);
        assert!(r.body.contains(says), "{params}: {}", r.body);
    }
    let r = post(r#"{"query":"get articles limit -1"}"#);
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(
        r.body
            .contains("`limit` takes a whole number from 0, not -1"),
        "{}",
        r.body
    );
    let r = get(h.port, "/articles?facet=year%20top%20$1");
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("parameter $1 is not bound"), "{}", r.body);
}
