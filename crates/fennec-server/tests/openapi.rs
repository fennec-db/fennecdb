//! The OpenAPI document (fennec-http's `openapi.rs`) held to the routes
//! from the other side: every operation a file's server and a tenant node
//! list in the document they serve is sent to them, under every flag a
//! route is served with, and answered neither 404 nor 405; each one whose
//! `security` asks a token is 401 without one, and one asking none is not;
//! a GET the document lists no HEAD beside answers HEAD 404 or 405. Sent
//! with its token, its body and, for a hook, its sender's signature, every
//! operation reaches its handler -- none is refused before it, 401 -- and
//! one the document marks `deprecated` answers `Deprecation` whatever its
//! status, no other ever. Each answer is one the document lists -- its
//! status, a success's by name, its body's media type and its JSON of the
//! schema there -- and a body the document closes (`additionalProperties`
//! false) is refused for a member it does not list. A row of the document
//! with no route behind it fails here; a route with no row, fennec-http's
//! `every_route_the_server_matches_is_documented`.
//! fennec-shard's `tests/openapi.rs` sends the router's.
//!
//! The documents it read are left in `CARGO_TARGET_TMPDIR/openapi/`, the
//! router's beside them, for `make openapi-lint` to hand an OpenAPI
//! linter.

use crate::support::{start, tmp, Http, Server};
use fennec_core::value::Value;
use fennec_http::crypto::hmac_sha256;
use fennec_http::openapi::{document, Kind};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const ROOT: &str = "root";
const ADMIN: &str = "adm";
const REPLICATION: &str = "rep";
/// The page origin `--http-cors` allows.
const APP: &str = "https://app.example";
/// The `stripe` hook's secret, as Stripe shows it.
const STRIPE_SECRET: &str = "whsec_a_secret_stripe_shows";
/// The event the `stripe` hook is sent, signed: what `taken` inserts.
const EVENT: &str = r#"{"id":"evt_openapi","type":"openapi.sent"}"#;

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn members(v: Option<&Value>) -> &[(String, Value)] {
    match v {
        Some(Value::Object(m)) => m,
        _ => &[],
    }
}

/// `schema`, or a parameter or an answer, its `$ref` followed within `doc`.
fn resolved<'a>(doc: &'a Value, mut schema: &'a Value) -> &'a Value {
    while let Some(Value::Text(pointer)) = get(schema, "$ref") {
        schema = (pointer.trim_start_matches("#/").split('/'))
            .try_fold(doc, |v, part| get(v, part))
            .unwrap_or_else(|| panic!("{pointer} resolves to nothing"));
    }
    schema
}

/// The schemas of `key`, a list of them (`oneOf`, `allOf`).
fn listed<'a>(schema: &'a Value, key: &str) -> &'a [Value] {
    match get(schema, key) {
        Some(Value::List(all)) => all,
        _ => &[],
    }
}

/// What `v`, at `at`, holds that `schema` does not say, if anything: the
/// keywords the document writes, read as the strictest of its readers do --
/// a `oneOf` met by one alternative and no more, which a client generated
/// from the document refuses otherwise, and an object listing members that
/// says nothing of others closed to them (`additionalProperties`), as
/// OpenAPI Generator takes one.
fn unsaid(doc: &Value, schema: &Value, v: &Value, at: &str) -> Option<String> {
    let schema = resolved(doc, schema);
    let one_of = listed(schema, "oneOf");
    if !one_of.is_empty() {
        let each: Vec<Option<String>> = one_of.iter().map(|s| unsaid(doc, s, v, at)).collect();
        match each.iter().filter(|why| why.is_none()).count() {
            1 => {}
            0 => return Some(each.into_iter().flatten().collect::<Vec<_>>().join("; or ")),
            n => return Some(format!("{at} is {n} of its oneOf's alternatives: {v:?}")),
        }
    }
    if let Some(why) = (listed(schema, "allOf").iter()).find_map(|s| unsaid(doc, s, v, at)) {
        return Some(why);
    }
    let types: Vec<&str> = match get(schema, "type") {
        Some(Value::Text(t)) => vec![t],
        Some(Value::List(all)) => (all.iter())
            .filter_map(|t| match t {
                Value::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let of = match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Int(_) => "integer",
        Value::Float(_) => "number",
        Value::Text(_) => "string",
        Value::List(_) => "array",
        _ => "object",
    };
    let fits = |t: &&str| *t == of || (*t == "number" && of == "integer");
    if !types.is_empty() && !types.iter().any(fits) {
        return Some(format!("{at} is {of}, not {}", types.join("|")));
    }
    if !listed(schema, "enum").is_empty() && !listed(schema, "enum").contains(v) {
        return Some(format!("{at} is none of its enum: {v:?}"));
    }
    match v {
        Value::Object(have) => {
            for name in listed(schema, "required") {
                if !have.iter().any(|(k, _)| Value::Text(k.clone()) == *name) {
                    return Some(format!("{at} has no {name:?}"));
                }
            }
            let known = get(schema, "properties");
            have.iter().find_map(|(k, v)| {
                let at = format!("{at}.{k}");
                match known.and_then(|p| get(p, k)) {
                    Some(s) => unsaid(doc, s, v, &at),
                    None => match get(schema, "additionalProperties") {
                        Some(Value::Bool(false)) => Some(format!("{at} is not listed")),
                        Some(s @ Value::Object(_)) => unsaid(doc, s, v, &at),
                        None if known.is_some() => {
                            Some(format!("{at} is not listed, and others are not said taken"))
                        }
                        _ => None,
                    },
                }
            })
        }
        Value::List(items) => {
            let of = get(schema, "items")?;
            items
                .iter()
                .find_map(|v| unsaid(doc, of, v, &format!("{at}[]")))
        }
        _ => None,
    }
}

/// Whether `schema`, a request's, lists every member it takes: each of its
/// alternatives closed.
fn closed(doc: &Value, schema: &Value) -> bool {
    let schema = resolved(doc, schema);
    match listed(schema, "oneOf") {
        [] => get(schema, "additionalProperties") == Some(&Value::Bool(false)),
        all => all.iter().all(|s| closed(doc, s)),
    }
}

/// The media types of `answer`'s body, none where it has no body.
fn media_of(answer: &Value) -> Vec<String> {
    let content = members(get(answer, "content"));
    content.iter().map(|(media, _)| media.clone()).collect()
}

/// The schema of `answer`'s or `request`'s JSON, where it has any.
fn json_of(v: &Value) -> Option<&Value> {
    get(get(get(v, "content")?, "application/json")?, "schema")
}

struct Operation {
    method: String,
    path: String,
    /// Its id as a file's server names it: a node's `tenantQuery` is
    /// `query`.
    id: String,
    token: Option<&'static str>,
    /// What it answers with no token: 401 where its `security` asks one
    /// (or, asking none, it lists a 401 of its own: a hook's signature),
    /// never 401 where it asks none; `None` where `{}` is among what it
    /// takes, the server's flags deciding.
    unauthorized: Option<bool>,
    body: bool,
    /// Its body's members are the ones the document lists, and no other.
    closed: bool,
    /// Each status it answers, its body's media types, and the schema of
    /// its JSON.
    answers: Vec<(String, Vec<String>, Option<Value>)>,
    /// The document marks it `deprecated`: its answer carries
    /// `Deprecation` (RFC 9745).
    deprecated: bool,
}

/// The document `server` serves, with no token, as it is: written where
/// `make openapi-lint` reads it.
fn served(server: &Server, name: &str) -> Value {
    let a = server.http().ask("GET", "/_openapi.json", "");
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(
        a.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("openapi");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.json")), &a.body).unwrap();
    std::fs::write(dir.join("router.json"), document(Kind::Router)).unwrap();
    fennec_core::json::parse_json(&a.body).expect("the document reads as JSON")
}

/// A page on the allowed origin reads the document: its preflight is 204
/// with the CORS headers, as every path's is, and the GET carries them.
fn a_page_reads_the_document(server: &Server) {
    let mut http = server.http();
    let asked = http.ask_with(
        "OPTIONS",
        "/_openapi.json",
        "",
        &[("Origin", APP), ("Access-Control-Request-Method", "GET")],
    );
    assert_eq!(asked.status, 204, "{}", asked.body);
    assert_eq!(asked.header("access-control-allow-origin"), Some(APP));
    assert!(asked
        .header("access-control-allow-methods")
        .is_some_and(|m| m.contains("GET")));
    let read = http.ask_with("GET", "/_openapi.json", "", &[("Origin", APP)]);
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(read.header("access-control-allow-origin"), Some(APP));
    // And reads a deprecated route's marks, which no list safelists.
    let exposed = read.header("access-control-expose-headers").unwrap_or("");
    for h in ["deprecation", "sunset", "link"] {
        assert!(exposed.split(", ").any(|e| e == h), "{h}: {exposed}");
    }
}

/// Every operation of `doc`, in the order it is sent: what makes a thing
/// before what changes it, a node's administration after its tenants'
/// routes, every delete last and the tenant's own after its hooks'.
fn operations(doc: &Value) -> Vec<Operation> {
    let mut out = Vec::new();
    for (path, item) in members(get(doc, "paths")) {
        for (method, op) in members(Some(item)) {
            if method == "parameters" {
                continue;
            }
            let id = match get(op, "operationId") {
                Some(Value::Text(id)) => id.clone(),
                _ => panic!("{method} {path} has no operationId"),
            };
            let id = match id.strip_prefix("tenant") {
                Some(rest) if rest.starts_with(char::is_uppercase) => {
                    let mut c = rest.chars();
                    c.next().unwrap().to_lowercase().chain(c).collect()
                }
                _ => id,
            };
            // The first scheme an operation takes, the document's where it
            // names none of its own; `[]` none at all.
            let security = match get(op, "security") {
                Some(Value::List(reqs)) => reqs.clone(),
                _ => vec![Value::Object(vec![("token".into(), Value::List(vec![]))])],
            };
            let scheme = security
                .first()
                .and_then(|r| members(Some(r)).first().map(|(k, _)| k.clone()));
            let token = match scheme.as_deref() {
                None => None,
                Some("token" | "jwt") => Some(ROOT),
                Some("admin") => Some(ADMIN),
                Some("replication") => Some(REPLICATION),
                Some(other) => panic!("{method} {path}: a scheme the test knows not: {other}"),
            };
            let lists_401 = members(get(op, "responses"))
                .iter()
                .any(|(s, _)| s == "401");
            let unauthorized = match security.is_empty() {
                true => Some(lists_401),
                false if security.iter().any(|r| members(Some(r)).is_empty()) => None,
                false => Some(true),
            };
            out.push(Operation {
                method: method.to_ascii_uppercase(),
                path: path.clone(),
                id,
                token,
                unauthorized,
                body: get(op, "requestBody").is_some(),
                closed: (get(op, "requestBody").and_then(json_of)).is_some_and(|s| closed(doc, s)),
                answers: (members(get(op, "responses")).iter())
                    .map(|(status, r)| {
                        let r = resolved(doc, r);
                        (status.clone(), media_of(r), json_of(r).cloned())
                    })
                    .collect(),
                deprecated: get(op, "deprecated") == Some(&Value::Bool(true)),
            });
        }
    }
    // A JSON object's members are read in key order, not the document's:
    // what makes a thing goes by its method. A `PUT` before a `POST`, so a
    // hook is set before its tenant is frozen, and a freeze thawed after.
    let rank = |m: &str| {
        ["PUT", "POST", "GET", "HEAD", "PATCH", "DELETE"]
            .iter()
            .position(|r| *r == m)
    };
    out.sort_by_key(|o| {
        (
            o.method == "DELETE",
            o.path == "/_admin/tenants/{tenant}",
            o.path.starts_with("/_admin"),
            rank(&o.method),
        )
    });
    out
}

/// A body each operation can be answered by; `{}` for the rest, which
/// either reads or is refused as a body, never as a path.
fn body(id: &str) -> &'static str {
    match id {
        "insertRows" => r#"{"t":"x"}"#,
        "updateRows" | "updateRowsPut" | "updateAll" | "updateAllPut" | "updateRow" | "putRow" => {
            r#"{"t":"y"}"#
        }
        "nearRows" => r#"{"vector":[1,0],"limit":1,"where":"t != \"z\"","select":["t"]}"#,
        "query" | "adminQuery" => r#"{"query":"get c"}"#,
        "batch" => "{\"query\":\"get c\"}\n",
        // One that lacks a field the collection has: planned, and refused.
        "schemaPlan" | "schemaApply" => r#"{"format":1,"fennecql":"create collection c (t text)"}"#,
        "adminSchema" => r#"{"format":1,"fennecql":"create collection d (n int)"}"#,
        "moveConsumer" => r#"{"since":0}"#,
        "mcp" => r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "adminSetHook" => r#"{"scheme":"stripe","secrets":["whsec_a_secret_stripe_shows"]}"#,
        "hook" => EVENT,
        _ => "{}",
    }
}

/// The bodies an operation is sent, a request each: [`body`]'s, and to MCP
/// a message that asks for no answer besides, which gets none.
fn bodies(op: &Operation) -> Vec<&'static str> {
    match op.id.as_str() {
        _ if !op.body => vec![""],
        "mcp" => vec![
            body("mcp"),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ],
        id => vec![body(id)],
    }
}

/// The headers an operation is sent beside its token: a hook's event its
/// sender's signature, so its handler -- never the refusal before it --
/// answers it.
fn signed(id: &str) -> Vec<(&'static str, String)> {
    if id != "hook" {
        return Vec::new();
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mac = hmac_sha256(STRIPE_SECRET.as_bytes(), format!("{t}.{EVENT}").as_bytes());
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    vec![("Stripe-Signature", format!("t={t},v1={hex}"))]
}

/// The path with its placeholders named as the fixtures are.
fn filled(path: &str) -> String {
    path.replace("{collection}", "c")
        .replace("{id}", "1")
        .replace("{tenant}", "acme")
        .replace("{statement}", "s")
        .replace("{hook}", "stripe")
        .replace("{consumer}", "k")
        .replace("{file}", "app.js")
}

/// The status `method path` is answered with, on a connection of its own:
/// its head alone, so a stream's is enough.
fn status(port: u16, method: &str, path: &str, token: Option<&str>, body: &str) -> u16 {
    answer(port, method, path, token, body, &[]).status
}

/// What [`answer`] reads of an answer: the head to its blank line, a
/// stream's body never.
struct Answered {
    status: u16,
    /// Its head carries `Deprecation`.
    marked: bool,
    /// Its body's media type, `None` where it has no body.
    media: Option<String>,
    /// Its body, where it is JSON of a length.
    said: Option<Value>,
}

/// What `method path` is answered with, sent `headers` too.
fn answer(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
    headers: &[(&str, String)],
) -> Answered {
    let target = filled(path);
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut more = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    for (name, value) in headers {
        more.push_str(&format!("{name}: {value}\r\n"));
    }
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{more}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut head = BufReader::new(s);
    let mut line = String::new();
    head.read_line(&mut line).unwrap();
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("{method} {target}: no status line: {line:?}"));
    let (mut marked, mut media, mut len) = (false, String::new(), None);
    loop {
        let mut h = String::new();
        if head.read_line(&mut h).unwrap_or(0) == 0 || h.trim_end().is_empty() {
            break;
        }
        let (name, value) = h.split_once(':').unwrap_or((&h, ""));
        marked |= name.eq_ignore_ascii_case("deprecation");
        if name.eq_ignore_ascii_case("content-type") {
            media = value.split(';').next().unwrap().trim().to_string();
        }
        if name.eq_ignore_ascii_case("content-length") {
            len = Some(value.trim().parse().unwrap());
        }
    }
    // A length of 0 is no JSON, and NDJSON of no lines.
    let bodyless = matches!(status, 204 | 304) || len == Some(0) && media == "application/json";
    let media = (method != "HEAD" && !bodyless).then_some(media);
    let read = len.filter(|_| media.as_deref() == Some("application/json"));
    let said = read.map(|len: usize| {
        let mut body = vec![0; len];
        head.read_exact(&mut body).unwrap();
        let body = String::from_utf8(body).unwrap();
        fennec_core::json::parse_json(&body).unwrap_or_else(|e| panic!("{target}: {e}: {body}"))
    });
    Answered {
        status,
        marked,
        media,
        said,
    }
}

/// Holds the server on `port` to `doc`, the fixtures made: what a token
/// is asked for, what HEAD is answered on, then every operation sent.
fn every_operation_is_answered(port: u16, doc: &Value, least: usize) {
    let ops = operations(doc);
    assert!(ops.len() >= least, "{} operations", ops.len());
    let mut wrong = Vec::new();
    // With no token: refused before anything runs, so before the rest.
    for op in &ops {
        let body = if op.body { body(&op.id) } else { "" };
        let Some(asks) = op.unauthorized else {
            continue;
        };
        let s = status(port, &op.method, &op.path, None, body);
        if (s == 401) != asks {
            let want = if asks { "401" } else { "not 401" };
            wrong.push(format!(
                "{s} {} {} with no token, {want}",
                op.method, op.path
            ));
        }
    }
    // A body the document closes, a member it does not list beside what it
    // does: refused for it by name, nothing of the request run.
    for op in ops.iter().filter(|o| o.closed) {
        let sent = match body(&op.id).trim_end() {
            "{}" => r#"{"nosuch":1}"#.to_string(),
            body => body.replacen('{', r#"{"nosuch":1,"#, 1),
        };
        let a = answer(port, &op.method, &op.path, op.token, &sent, &[]);
        let (s, why) = (a.status, format!("{:?}", a.said));
        if s != 400 || !why.contains("nosuch") {
            wrong.push(format!(
                "{s} {} {} with a member the document does not list: {why}",
                op.method, op.path
            ));
        }
    }
    // HEAD where the document lists none beside a GET: refused, as the
    // document says, while the fixtures it would read are there.
    for op in ops.iter().filter(|o| o.method == "GET") {
        let listed = ops.iter().any(|o| o.method == "HEAD" && o.path == op.path);
        if !listed {
            let s = status(port, "HEAD", &op.path, op.token, "");
            if s != 404 && s != 405 {
                wrong.push(format!("{s} HEAD {}: the document lists no HEAD", op.path));
            }
        }
    }
    // Every operation, HEAD among them where listed. Every answer, in the
    // order sent: a 404 after a refused make reads as the make's failure.
    let mut answered = Vec::new();
    let mut unrouted = false;
    let asked = (ops.iter()).flat_map(|op| bodies(op).into_iter().map(move |body| (op, body)));
    for (op, body) in asked {
        let a = answer(port, &op.method, &op.path, op.token, body, &signed(&op.id));
        let (s, marked) = (a.status, a.marked);
        unrouted |= s == 404 || s == 405;
        answered.push(format!("{s} {} {} ({})", op.method, op.path, op.id));
        // A refusal may be `default`'s; a success is its own.
        let mut answers = op.answers.iter();
        let listed = answers.find(|(l, ..)| *l == s.to_string() || (s >= 400 && l == "default"));
        let Some((_, media, schema)) = listed else {
            wrong.push(format!(
                "{s} {} {}: a status the document does not list",
                op.method, op.path
            ));
            continue;
        };
        // A client reads a body by its media type; a HEAD has none to read.
        let as_listed = match &a.media {
            Some(m) => media.iter().any(|l| l == m || l == "*/*"),
            None => media.is_empty() || op.method == "HEAD",
        };
        if !as_listed {
            wrong.push(format!(
                "{s} {} {}: a body of {:?}, where the document lists {media:?}",
                op.method, op.path, a.media
            ));
        }
        if let (Some(schema), Some(said)) = (schema, &a.said) {
            if let Some(why) = unsaid(doc, schema, said, "the answer") {
                wrong.push(format!("{s} {} {}: {why}", op.method, op.path));
            }
        }
        // A token and a hook's signature are what is asked before a
        // handler runs: each given, every answer is its handler's, which a
        // deprecated route's marks whatever its status.
        if s == 401 {
            wrong.push(format!(
                "{s} {} {}: refused before its handler, its token or signature given",
                op.method, op.path
            ));
        }
        if marked != op.deprecated {
            let what = match marked {
                true => "answered Deprecation, which the document does not say",
                false => "deprecated in the document, answered without Deprecation",
            };
            wrong.push(format!("{s} {} {}: {what}", op.method, op.path));
        }
    }
    assert!(
        !unrouted && wrong.is_empty(),
        "answers the document does not say:\n{}\n\nevery operation, an operation the \
         document lists answered 404 or 405 among them or not:\n{}",
        wrong.join("\n"),
        answered.join("\n")
    );
}

fn file_at(tag: &str, name: &str, text: &str) -> String {
    let path = tmp(tag, name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

const FIXTURES: &[&str] = &[
    "create collection c (t text, v vector<2>)",
    "put c {t: \"a\", v: [1, 0]}",
    "create statement s() as get c select t",
    "create statement taken($id text from event.id) on hook stripe as insert c {t: $id}",
];

#[test]
fn every_operation_of_a_files_server_is_answered() {
    let tag = "openapi-file";
    let secret = file_at(tag, "stripe.whsec", STRIPE_SECRET);
    let hooks = file_at(tag, "hooks", &format!("stripe stripe {secret}\n"));
    let data = tmp(tag, "data.fennec");
    let server = start(&[
        "--file",
        data.to_str().unwrap(),
        "--http-token",
        ROOT,
        "--replication-token",
        REPLICATION,
        "--cdc",
        "--hooks",
        &hooks,
        "--mcp",
        "--studio",
        "--http-cors",
        APP,
        "--auth-delay",
        "0",
    ]);
    let doc = served(&server, "file");
    a_page_reads_the_document(&server);
    let mut http = server.http().with_token(ROOT);
    for q in FIXTURES {
        http.query(q).unwrap_or_else(|e| panic!("{q}: {e:?}"));
    }
    every_operation_is_answered(server.port, &doc, 35);
}

/// `v` as a later server would say it: a member more in it, or in each row
/// of a list.
fn grown(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut m = m.clone();
            m.push(("later".into(), Value::Int(1)));
            Value::Object(m)
        }
        Value::List(all) => Value::List(all.iter().map(grown).collect()),
        v => v.clone(),
    }
}

/// Every kind of answer -- a write's, a schema change's, a read's with its
/// facets, a batch's, a REST route's -- is what the document says of it,
/// one alternative of its schema and no other, and is so still once it
/// holds a member more: what a client generated from this document reads
/// today's answers and a later server's by. `Answer` was a list or one of
/// two open objects, so a client holding a `oneOf` to one refused every
/// write's, a batch's and a facet's, and one member more made any answer
/// that said nothing of others too many for OpenAPI Generator's.
#[test]
fn every_kind_of_answer_is_one_the_document_says_with_room_for_more() {
    let tag = "openapi-kinds";
    let data = tmp(tag, "data.fennec");
    let server = start(&["--file", data.to_str().unwrap()]);
    let written = std::str::from_utf8(document(Kind::File)).unwrap();
    let doc = fennec_core::json::parse_json(written).unwrap();
    // Each: the method, the path sent, the path listed, the body, and a
    // member its answer holds (none, a bare list).
    let text = |q: &str| {
        let mut out = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut out, q);
        out.push('}');
        out
    };
    let query = |q: &str, holds: &'static str| ("POST", "/query", "/query", text(q), holds);
    let rest = |m, path, listed, body: &str, holds| (m, path, listed, body.to_string(), holds);
    let (all, one) = ("/{collection}", "/{collection}/{id}");
    let batch = [
        "insert k {t: \"e\", n: 1}",
        "get k count",
        "get k match b \"red\" facet t",
        "describe k",
        "create index on k (n) @sorted",
    ];
    let asked = [
        query(
            "create collection k (t text @hash, n int, b text @text)",
            "message",
        ),
        query(
            "put k [{t: \"a\", n: 1, b: \"red hen\"}, {t: \"b\", n: 2}]",
            "affected",
        ),
        query("insert k {t: \"c\"} returning id", ""),
        query("set k {n: 5} where t = \"a\"", "affected"),
        query("set k {n: 6} where t = \"a\" returning id, n", ""),
        query("get k", ""),
        query("get k count", ""),
        query("get k match b \"red\" facet t", "facets"),
        query("get k count facet t", "facets"),
        query("explain get k where t = \"a\"", ""),
        query("describe k", ""),
        query(
            "create statement seven($t text) public as set k {n: 7} where t = $t",
            "message",
        ),
        (
            "POST",
            "/_call/seven",
            "/_call/{statement}",
            "{\"params\":{\"t\":\"a\"}}".into(),
            "affected",
        ),
        (
            "POST",
            "/batch",
            "/batch",
            batch.map(text).join("\n"),
            "results",
        ),
        rest("POST", "/k", all, "{\"t\":\"r\"}", "inserted"),
        rest("POST", "/k?returning=id", all, "{\"t\":\"r\"}", ""),
        rest("GET", "/k?limit=1", all, "", ""),
        rest("GET", "/k?count", all, "", "count"),
        rest("GET", "/k?count&facet=t", all, "", "count"),
        rest("GET", "/k?facet=t", all, "", "facets"),
        rest("PATCH", "/k?t=eq.r", all, "{\"n\":8}", "updated"),
        rest("PUT", "/k/77", one, "{\"t\":\"q\"}", "written"),
        rest("DELETE", "/k?t=eq.r", all, "", "deleted"),
        query("del k where t = \"b\"", "affected"),
        query("compact", "message"),
        query("get nosuch", "error"),
        query("del k where n = 9 require 1 else \"gone\"", "reason"),
        rest("GET", "/k/9999", one, "", "error"),
        rest("GET", "/", "/", "", "fennecdb"),
        rest("GET", "/collections", "/collections", "", ""),
        rest("GET", "/_schema", "/_schema", "", "format"),
        rest("GET", "/_whoami", "/_whoami", "", "kind"),
    ];
    let mut wrong = Vec::new();
    for (method, path, of, body, holds) in &asked {
        let mut http = server.http();
        let a = http.ask(method, path, body);
        let said = fennec_core::json::parse_json(&a.body).unwrap_or_else(|e| {
            panic!("{method} {path} {body}: {e}: {}", a.body);
        });
        let what = format!("{} {method} {path} {body}", a.status);
        match holds.is_empty() {
            true => assert!(matches!(said, Value::List(_)), "{what}: {}", a.body),
            false => assert!(get(&said, holds).is_some(), "{what}: {}", a.body),
        }
        let op = get(get(&doc, "paths").unwrap(), of).and_then(|p| get(p, &method.to_lowercase()));
        let answers = get(op.unwrap_or_else(|| panic!("{method} {of}")), "responses");
        let listed = get(answers.unwrap(), &a.status.to_string());
        let listed = listed.or(get(answers.unwrap(), "default")).unwrap();
        let schema = json_of(resolved(&doc, listed)).unwrap();
        for (v, when) in [(&said, "today"), (&grown(&said), "with a member more")] {
            if let Some(why) = unsaid(&doc, schema, v, "the answer") {
                wrong.push(format!("{what}: {when}: {why}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_operation_of_a_tenant_node_is_answered() {
    let tag = "openapi-node";
    let dir = tmp(tag, "tenants");
    std::fs::create_dir_all(&dir).unwrap();
    let server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--admin-token",
        ADMIN,
        "--http-token",
        ROOT,
        "--replication-token",
        REPLICATION,
        "--mcp",
        "--studio",
        "--http-cors",
        APP,
        "--auth-delay",
        "0",
    ]);
    let doc = served(&server, "node");
    a_page_reads_the_document(&server);
    let mut admin = Http::open(server.port).with_token(ADMIN);
    let made = admin.ask("PUT", "/_admin/tenants/acme", "");
    assert_eq!(made.status, 201, "{}", made.body);
    // The tenant's hook, whose event is sent before the admin's routes are.
    let hooked = admin.ask(
        "PUT",
        "/_admin/tenants/acme/hooks/stripe",
        body("adminSetHook"),
    );
    assert_eq!(hooked.status, 200, "{}", hooked.body);
    let mut http = server.http().with_token(ROOT);
    for q in FIXTURES {
        http.query_at("/t/acme", q)
            .unwrap_or_else(|e| panic!("{q}: {e:?}"));
    }
    every_operation_is_answered(server.port, &doc, 60);
}
