//! The request id and the JSON lines a log collector reads, on a running
//! `fennec-server`: an id a client sent comes back and is in every line its
//! request wrote -- the audit log's and the slow statements' on stderr --
//! one it could not use is replaced, and one is made where none was sent.
//! And every attribute `monitoring/datadog/pipeline.json` remaps, and the
//! dashboard's log widgets show, is in the lines a server really writes:
//! a pipeline reading a name no line has does nothing, and says nothing.

use crate::support::{start, tmp};
use fennec_core::prelude::*;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ADMIN: &str = "logs-admin";

type Line = Vec<(String, Value)>;

fn text<'a>(line: &'a Line, key: &str) -> Option<&'a str> {
    line.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            Value::Text(t) => Some(t.as_str()),
            _ => None,
        })
}

/// The JSON lines of `log`, the server's text lines left out.
fn json_lines(log: &str) -> Vec<Line> {
    log.lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| fennec_core::json::parse_object(l).unwrap_or_else(|e| panic!("{l}: {e}")))
        .collect()
}

/// Every attribute a processor of the pipeline reads, and every `@name`
/// the dashboard's log widgets read; `message` is a text line's own.
fn attributes_read() -> BTreeSet<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../monitoring/datadog");
    let mut out = BTreeSet::new();
    let pipeline = std::fs::read_to_string(root.join("pipeline.json")).unwrap();
    let Value::Object(p) = fennec_core::json::parse_json(&pipeline).unwrap() else {
        panic!("pipeline.json is not an object");
    };
    let Some((_, Value::List(processors))) = p.iter().find(|(k, _)| k == "processors") else {
        panic!("pipeline.json has no processors");
    };
    for proc in processors {
        let Value::Object(fields) = proc else {
            panic!("{proc:?}")
        };
        for (k, v) in fields {
            match (k.as_str(), v) {
                ("sources", Value::List(s)) => out.extend(s.iter().filter_map(|s| match s {
                    Value::Text(t) => Some(t.clone()),
                    _ => None,
                })),
                ("source", Value::Text(t)) if t != "message" => {
                    out.insert(t.clone());
                }
                // `duration_ms * 1000000`: its names.
                ("expression", Value::Text(e)) => out.extend(
                    e.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .filter(|w| w.starts_with(|c: char| c.is_ascii_alphabetic()))
                        .map(String::from),
                ),
                _ => {}
            }
        }
    }
    let dashboard = std::fs::read_to_string(root.join("dashboard.json")).unwrap();
    for (i, _) in dashboard.match_indices('@') {
        let name: String = dashboard[i + 1..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        out.insert(name);
    }
    assert!(out.len() >= 10, "{out:?}");
    out
}

#[test]
fn a_requests_id_is_in_its_answer_and_every_line_it_wrote() {
    let dir = tmp("logs", "tenants");
    let audit = tmp("logs", "audit.log");
    let server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--admin-token",
        ADMIN,
        "--audit",
        audit.to_str().unwrap(),
        "--auth-delay",
        "0",
        // Every statement: the pipeline is tried out on lines a server
        // writes now, as an operator tries one out.
        "--slow-ms",
        "0",
    ]);
    let mut c = server.http().with_token(ADMIN);

    // An admin request, with an id of the client's.
    let a = c
        .try_ask(
            "PUT",
            "/_admin/tenants/acme",
            "",
            &[("X-Request-Id", "deploy-7/acme")],
        )
        .unwrap();
    assert_eq!(a.status, 201, "{}", a.body);
    assert_eq!(a.header("x-request-id"), Some("deploy-7/acme"));

    // A schema change in the tenant: its audit line and its slow line.
    let body = r#"{"query":"create collection notes (title text)"}"#;
    let a = c
        .try_ask("POST", "/t/acme/query", body, &[("X-Request-Id", "req 42")])
        .unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(a.header("x-request-id"), Some("req 42"));

    // A call, by its path and over `/query` with its arguments in the
    // text: its slow line's statement is its shape, never an argument, and
    // the line names the version that ran.
    let def = r#"{"query":"create statement stamp($t text) public as insert notes {title: $t} returning id"}"#;
    assert_eq!(c.ask("POST", "/t/acme/query", def).status, 200);
    let a = c
        .try_ask(
            "POST",
            "/t/acme/_call/stamp",
            r#"{"params":{"t":"secret one"}}"#,
            &[("X-Request-Id", "call 1")],
        )
        .unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    let body = r#"{"query":"call stamp {t: 'secret two'}"}"#;
    let a = c
        .try_ask("POST", "/t/acme/query", body, &[("X-Request-Id", "call 2")])
        .unwrap();
    assert_eq!(a.status, 200, "{}", a.body);
    // One whose statement reads: a read's line, naming its version too.
    let def =
        r#"{"query":"create statement titled($t text) as get notes select id where title = $t"}"#;
    assert_eq!(c.ask("POST", "/t/acme/query", def).status, 200);
    let a = c
        .try_ask(
            "POST",
            "/t/acme/_call/titled",
            r#"{"params":{"t":"secret one"}}"#,
            &[("X-Request-Id", "call 3")],
        )
        .unwrap();
    assert_eq!(a.status, 200, "{}", a.body);

    // An id too long, or not printable, is replaced by one of the server's.
    let long = "x".repeat(129);
    for bad in [long.as_str(), "caf\u{e9}"] {
        let a = c
            .try_ask("GET", "/t/acme/notes", "", &[("X-Request-Id", bad)])
            .unwrap();
        assert_eq!(a.status, 200, "{}", a.body);
        let id = a.header("x-request-id").unwrap();
        assert!(
            id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
    }

    // None sent: one is made, and differs from the last.
    let first = c.ask("GET", "/_health", "");
    let second = c.ask("GET", "/_health", "");
    let made = first.header("x-request-id").unwrap().to_string();
    assert_eq!(made.len(), 16, "{made}");
    assert_ne!(Some(made.as_str()), second.header("x-request-id"));

    // A refusal, with the id it was made.
    c.token = Some("wrong".into());
    let refused = c.ask("GET", "/_admin/tenants", "");
    assert_eq!(refused.status, 401);
    let refused_id = refused.header("x-request-id").unwrap().to_string();

    // The slow lines go to stderr as the answer goes out: each one read
    // below is waited for, or it races the reads (call 3 did).
    let deadline = Instant::now() + Duration::from_secs(10);
    while !["req 42", "call 1", "call 2", "call 3"].iter().all(|id| {
        server
            .log
            .lock()
            .unwrap()
            .contains(&format!("\"request_id\":\"{id}\""))
    }) {
        assert!(Instant::now() < deadline, "no slow line for the request");
        std::thread::sleep(Duration::from_millis(20));
    }
    let slow = json_lines(&server.log.lock().unwrap());
    let audited = json_lines(&std::fs::read_to_string(&audit).unwrap());

    let of = |lines: &[Line], event: &str, id: &str| -> Line {
        lines
            .iter()
            .find(|l| text(l, "event") == Some(event) && text(l, "request_id") == Some(id))
            .unwrap_or_else(|| panic!("no {event} line for {id}: {lines:?}"))
            .clone()
    };
    let admin = of(&audited, "admin", "deploy-7/acme");
    assert_eq!(text(&admin, "path"), Some("/_admin/tenants/acme"));
    assert!(admin
        .iter()
        .any(|(k, v)| k == "http_status" && *v == Value::Int(201)));
    let schema = of(&audited, "schema", "req 42");
    assert_eq!(text(&schema, "tenant"), Some("acme"));
    let statement = of(&slow, "slow", "req 42");
    assert_eq!(text(&statement, "tenant"), Some("acme"));
    assert_eq!(text(&statement, "kind"), Some("write"));
    assert_eq!(text(&statement, "level"), Some("warn"));
    assert!(text(&statement, "statement")
        .unwrap()
        .contains("create collection notes"));
    assert!(matches!(
        statement.iter().find(|(k, _)| k == "duration_ms").map(|(_, v)| v),
        Some(Value::Float(ms)) if *ms >= 0.0
    ));
    for (id, shape, kind) in [
        ("call 1", "call stamp $1", "write"),
        ("call 2", "call stamp $1", "write"),
        ("call 3", "call titled $1", "read"),
    ] {
        let call = of(&slow, "slow", id);
        assert_eq!(text(&call, "statement"), Some(shape), "{call:?}");
        assert_eq!(text(&call, "kind"), Some(kind), "{call:?}");
        assert!(
            matches!(
                call.iter().find(|(k, _)| k == "version").map(|(_, v)| v),
                // `[history, change]`, a list of numbers read as a vector.
                Some(Value::Vector(v)) if v.len() == 2
            ),
            "{call:?}"
        );
        assert!(!format!("{call:?}").contains("secret"), "{call:?}");
    }
    let refusal = of(&audited, "refused", &refused_id);
    assert_eq!(text(&refusal, "level"), Some("warn"));
    // The health probe is no statement: no slow line, and the made id is
    // in no line.
    assert!(!slow
        .iter()
        .any(|l| text(l, "request_id") == Some(made.as_str())));

    let every: Vec<&Line> = slow.iter().chain(&audited).collect();
    for l in &every {
        assert!(text(l, "at").is_some_and(|t| t.ends_with('Z')), "{l:?}");
        assert!(text(l, "level").is_some(), "{l:?}");
        assert!(text(l, "request_id").is_some(), "{l:?}");
    }
    for attribute in attributes_read() {
        assert!(
            every.iter().any(|l| l.iter().any(|(k, _)| *k == attribute)),
            "the Datadog pipeline or dashboard reads `{attribute}`, which no line has:\n{every:?}"
        );
    }
}

/// The `admin` lines of `log`: each one's request id, method, path and
/// status.
fn admin_lines(log: &std::path::Path) -> Vec<(String, String, String, i64)> {
    lines_of(log, "admin")
}

/// The lines of `log` of `event`: each one's request id, method, path and
/// status.
fn lines_of(log: &std::path::Path, event: &str) -> Vec<(String, String, String, i64)> {
    let written = std::fs::read_to_string(log).unwrap_or_default();
    json_lines(&written)
        .iter()
        .filter(|l| text(l, "event") == Some(event))
        .map(|l| {
            let status = l.iter().find(|(k, _)| k == "http_status");
            (
                text(l, "request_id").unwrap_or("").to_string(),
                text(l, "method").unwrap_or("").to_string(),
                text(l, "path").unwrap_or("").to_string(),
                match status {
                    Some((_, Value::Int(s))) => *s,
                    _ => -1,
                },
            )
        })
        .collect()
}

#[test]
fn an_admin_line_is_the_routes_whatever_its_path_spells() {
    // The audit judges an admin request by the route that answered it,
    // which every router chooses from the path's decoded segments, empty
    // ones skipped: judged by the target's text, `//_admin/...`,
    // `/%5Fadmin/...` and `/_admin%2F...` ran under the admin token and
    // wrote no line, and `PUT`/`DELETE` of a tenant or a hook named
    // `query` were taken for the read a router's query across tenants
    // sends. The read stays no line, by its route and its method. A path
    // holding `%2F` is refused with its head now, before any route
    // (`http::read_head`): it runs nothing and is no admin line.
    let dir = tmp("admin-lines", "tenants");
    let audit = tmp("admin-lines", "audit.log");
    let server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--admin-token",
        ADMIN,
        "--replication-token",
        "logs-replication",
        "--audit",
        audit.to_str().unwrap(),
        "--auth-delay",
        "0",
    ]);
    let mut c = server.http().with_token(ADMIN);
    let hook = r#"{"scheme":"stripe","secrets":["whsec_a_secret_stripe_shows"]}"#;
    let read = r#"{"query":"get notes"}"#;
    // Method, target, body, status, and whether it is an admin line.
    let cases: &[(&str, &str, &str, u16, bool)] = &[
        ("PUT", "/_admin/tenants/acme", "", 201, true),
        ("PUT", "/%5Fadmin/tenants/b", "", 201, true),
        ("PUT", "/_admin/tenants//c", "", 201, true),
        ("DELETE", "//_admin/tenants/b", "", 204, true),
        ("DELETE", "/%5fadmin//tenants/c/", "", 204, true),
        ("PUT", "/_admin/tenants/query", "", 201, true),
        ("DELETE", "/_admin/tenants/query", "", 204, true),
        ("PUT", "/_admin/tenants/acme/hooks/query", hook, 200, true),
        ("DELETE", "//_admin/tenants/acme/hooks/query", "", 200, true),
        (
            "POST",
            "/t/acme/query",
            r#"{"query":"create collection notes (title text)"}"#,
            200,
            false,
        ),
        ("POST", "/_admin/tenants/acme/query", read, 200, false),
        ("POST", "//_admin/tenants/acme/query", read, 200, false),
        ("GET", "//_admin/tenants", "", 200, false),
        // A tenant's path whose rest names `_admin`: `route_tenant`
        // rewrites it to `/_admin/x`, which is no admin route there.
        ("POST", "/t/acme/_admin/x", "{}", 403, false),
    ];
    for (i, &(method, target, body, status, _)) in cases.iter().enumerate() {
        let id = format!("case-{i}");
        let a = c
            .try_ask(method, target, body, &[("X-Request-Id", &id)])
            .unwrap();
        assert_eq!(a.status, status, "{method} {target}: {}", a.body);
    }

    // Refused with its head, its connection ended after it: nothing made.
    let mut slashed = server.http().with_token(ADMIN);
    let a = slashed
        .try_ask(
            "PUT",
            "/_admin%2Ftenants%2Fd",
            "",
            &[("X-Request-Id", "slashed")],
        )
        .unwrap();
    assert_eq!(a.status, 400, "{}", a.body);
    let names = c.ask("GET", "/_admin/tenants", "").body;
    assert!(!names.contains("\"d\""), "{names}");

    // An image's import, its body read as it comes: chosen from its head
    // before any other route, and the route's line all the same.
    let mut import = server.http().with_token(ADMIN);
    let a = import
        .try_ask(
            "PUT",
            "//_admin/tenants/copy/file",
            "not an image",
            &[("X-Request-Id", "import")],
        )
        .unwrap();
    assert!(
        a.status >= 400 && a.status != 401,
        "{}: {}",
        a.status,
        a.body
    );
    let import_status = a.status as i64;

    // A node's stream of every tenant is its first segment's, as every
    // route reads a path: `/_replicationX` is no route of it, and
    // `//_replication/tenants` is, asking its token.
    let mut open = server.http();
    assert_eq!(open.ask("GET", "/_replicationX", "").status, 404);
    assert_eq!(open.ask("POST", "//_replication/tenants", "").status, 401);

    // A request after them on the connection: each line before it is
    // written, as a connection's requests are answered in turn. The
    // import's connection may have ended with its refusal: its line is
    // waited for.
    assert_eq!(c.ask("GET", "/_health", "").status, 200);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !admin_lines(&audit).iter().any(|l| l.0 == "import") {
        assert!(Instant::now() < deadline, "no admin line for the import");
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut want: Vec<(String, String, String, i64)> = cases
        .iter()
        .enumerate()
        .filter(|(_, c)| c.4)
        .map(|(i, &(method, target, _, status, _))| {
            (
                format!("case-{i}"),
                method.into(),
                target.into(),
                status as i64,
            )
        })
        .collect();
    want.push((
        "import".into(),
        "PUT".into(),
        "//_admin/tenants/copy/file".into(),
        import_status,
    ));
    assert_eq!(admin_lines(&audit), want);
}

#[test]
fn an_admin_mark_is_its_requests_alone() {
    // A node with no `--admin-token` starts no request's flags again
    // (`audit::begin` runs only under a router's mark), yet its `/_admin/`
    // route still marks the 404 it answers: `audit::http` lets the mark go,
    // or the next request on the connection -- a tenant's -- is written an
    // `admin` line it never earned.
    let dir = tmp("admin-mark", "tenants");
    let audit = tmp("admin-mark", "audit.log");
    let server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--audit",
        audit.to_str().unwrap(),
    ]);
    let mut c = server.http();
    let a = c
        .try_ask("PUT", "/_admin/tenants/x", "", &[("X-Request-Id", "admin")])
        .unwrap();
    assert_eq!(a.status, 404, "{}", a.body);
    let a = c
        .try_ask(
            "POST",
            "/t/acme/query",
            r#"{"query":"get notes"}"#,
            &[("X-Request-Id", "tenant")],
        )
        .unwrap();
    assert_eq!(a.status, 404, "{}", a.body);
    // Each line is written before its answer, on the one connection.
    assert_eq!(
        admin_lines(&audit),
        vec![(
            "admin".to_string(),
            "PUT".to_string(),
            "/_admin/tenants/x".to_string(),
            404
        )]
    );
}

#[test]
fn a_request_refused_before_any_route_is_a_refused_line() {
    // A node asking no token for its tenants answers only under this
    // machine's name and to its own origin (`open_refusal`), before any
    // route is chosen: its 403 is no route's, so no `admin` line, and is
    // the `refused` line the rule asks of a refusal -- another site's
    // page writing at `/_admin/` left no line anywhere once the `admin`
    // line was the route's. An image's import is refused before its body is read,
    // by the same check, and writes the same line.
    let dir = tmp("refused-open", "tenants");
    let audit = tmp("refused-open", "audit.log");
    let server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--admin-token",
        ADMIN,
        "--audit",
        audit.to_str().unwrap(),
        "--auth-delay",
        "0",
    ]);
    let mut c = server.http().with_token(ADMIN);
    assert_eq!(c.ask("PUT", "/_admin/tenants/acme", "").status, 201);
    let page = ("Origin", "https://rebind.example");
    let cases: &[(&str, &str, &str)] = &[
        ("POST", "/_admin/tenants/acme/freeze", ""),
        ("DELETE", "//_admin/tenants/acme", ""),
        ("POST", "/t/acme/query", r#"{"query":"get notes"}"#),
    ];
    for (i, &(method, target, body)) in cases.iter().enumerate() {
        let id = format!("case-{i}");
        let a = c
            .try_ask(method, target, body, &[("X-Request-Id", &id), page])
            .unwrap();
        assert_eq!(a.status, 403, "{method} {target}: {}", a.body);
    }
    let mut import = server.http().with_token(ADMIN);
    let a = import
        .try_ask(
            "PUT",
            "/_admin/tenants/copy/file",
            "not an image",
            &[("X-Request-Id", "import"), page],
        )
        .unwrap();
    assert_eq!(a.status, 403, "{}", a.body);
    // The import's connection ends with its refusal: its line is waited
    // for; the rest were written before their answers, on one connection.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !lines_of(&audit, "refused").iter().any(|l| l.0 == "import") {
        assert!(Instant::now() < deadline, "no refused line for the import");
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut want: Vec<(String, String, String, i64)> = cases
        .iter()
        .enumerate()
        .map(|(i, &(method, target, _))| (format!("case-{i}"), method.into(), target.into(), 403))
        .collect();
    want.push((
        "import".into(),
        "PUT".into(),
        "/_admin/tenants/copy/file".into(),
        403,
    ));
    assert_eq!(lines_of(&audit, "refused"), want);
    // Each names why, as its 403 says it.
    let written = std::fs::read_to_string(&audit).unwrap();
    for l in json_lines(&written)
        .iter()
        .filter(|l| text(l, "event") == Some("refused"))
    {
        let why = text(l, "reason").unwrap_or("");
        assert!(why.contains("rebind.example"), "{why}");
    }
    // The tenant made before them is the one admin line.
    assert_eq!(
        admin_lines(&audit)
            .into_iter()
            .map(|l| l.2)
            .collect::<Vec<_>>(),
        ["/_admin/tenants/acme"]
    );
}
