//! The router's `admin` audit lines are its `/_shard/` route's: chosen from
//! the path's decoded segments, as the router routes it, never from the
//! target's text -- `//_shard/...`, `/%5Fshard/...` and `/_shard%2F...` ran
//! under the router's token and wrote no line. A request refused before any
//! route, by a router asking no token, is a `refused` line instead. The
//! binary runs with `--audit`, so the log is its process's, not this one's.

use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::Duration;

const TOKEN: &str = "admin-lines-router-token";

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "fennec-shard-admin-lines-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One request carrying the router's token and `id`: its status.
fn ask(addr: &str, method: &str, target: &str, body: &str, id: &str) -> u16 {
    let token = format!("Authorization: Bearer {TOKEN}\r\n");
    send(addr, method, target, body, id, &token)
}

/// One request carrying `id` and the header lines `more`: its status.
fn send(addr: &str, method: &str, target: &str, body: &str, id: &str, more: &str) -> u16 {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\n{more}\
         X-Request-Id: {id}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out[9..12].parse().unwrap()
}

/// The `admin` lines of the log: each one's request id, method, path and
/// status.
fn admin_lines(log: &std::path::Path) -> Vec<(String, String, String, String)> {
    lines_of(log, "admin")
}

/// The lines of the log of `event`: each one's request id, method, path
/// and status.
fn lines_of(log: &std::path::Path, event: &str) -> Vec<(String, String, String, String)> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let field = |l: &str, k: &str| -> String {
        let key = format!("\"{k}\":");
        let Some(at) = l.find(&key) else {
            return String::new();
        };
        let rest = &l[at + key.len()..];
        match rest.strip_prefix('"') {
            Some(s) => s[..s.find('"').unwrap()].to_string(),
            None => rest[..rest.find([',', '}']).unwrap()].to_string(),
        }
    };
    text.lines()
        .filter(|l| l.contains(&format!(r#""event":"{event}""#)))
        .map(|l| {
            (
                field(l, "request_id"),
                field(l, "method"),
                field(l, "path"),
                field(l, "http_status"),
            )
        })
        .collect()
}

/// A router over a directory in `dir`, writing its audit log to `log`,
/// with the flags `more`: the process, its address, and its stderr's
/// lines, held open while it runs.
fn router(dir: &Path, log: &Path, more: &[&str]) -> (Child, String, Lines<BufReader<ChildStderr>>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
        .env_remove("FENNEC_SHARD_TOKEN")
        .env_remove("FENNEC_SHARD_ENTRY_TOKEN")
        .env_remove("FENNEC_SHARD_REPLICATION_TOKEN")
        .args(["--listen", "127.0.0.1:0", "--auth-delay", "0"])
        .args(more)
        .arg("--directory")
        .arg(dir.join("shard.fennec"))
        .arg("--audit")
        .arg(log)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let addr = loop {
        let line = lines
            .next()
            .expect("the router ended before it listened")
            .unwrap();
        if let Some((_, rest)) = line.split_once("listening on: http://") {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    (child, addr, lines)
}

#[test]
fn a_routers_admin_line_is_its_shard_routes_whatever_its_path_spells() {
    let dir = scratch("token");
    let log = dir.join("audit.log");
    let (mut child, addr, lines) = router(&dir, &log, &["--token", TOKEN]);

    // Method, target, body, and whether it is an admin line.
    let cases: &[(&str, &str, &str, bool)] = &[
        ("DELETE", "/_shard/tenants/nosuch", "", true),
        ("DELETE", "//_shard/tenants/nosuch", "", true),
        ("PUT", "/%5Fshard/tenants/acme", "", true),
        // Refused with its head before any route (400): no line.
        ("DELETE", "/_shard%2Ftenants%2Fnosuch", "", false),
        // A query across tenants, by the route that answers it.
        ("POST", "//_shard/query", r#"{"query":"get notes"}"#, true),
        ("GET", "//_shard/nodes", "", false),
        // A tenant's path naming `_shard` past its prefix is forwarded.
        ("DELETE", "/t/acme/_shard/nodes", "", false),
    ];
    let mut want = Vec::new();
    for (i, &(method, target, body, line)) in cases.iter().enumerate() {
        let id = format!("case-{i}");
        let status = ask(&addr, method, target, body, &id);
        assert_ne!(status, 401, "{method} {target}");
        if target.contains("%2F") {
            assert_eq!(status, 400, "{method} {target}");
        }
        if line {
            want.push((id, method.into(), target.into(), status.to_string()));
        }
    }
    // Each line is written before its answer goes out: none is waited for.
    let _ = child.kill();
    let _ = child.wait();
    let got = admin_lines(&log);
    drop(lines);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, want);
}

#[test]
fn a_routers_refusal_before_any_route_is_a_refused_line() {
    // A router asking no token answers only under this machine's name and
    // to its own origin, before any route is chosen: the 403 is no route's,
    // so no `admin` line whatever its path, and is the `refused` line a
    // node's `open_refusal` writes. Another site's page writing at
    // `/_shard/` left no line anywhere once the `admin` line was the
    // route's.
    let dir = scratch("open");
    let log = dir.join("audit.log");
    let (mut child, addr, lines) = router(&dir, &log, &[]);
    let page = "Origin: https://rebind.example\r\n";
    let cases: &[(&str, &str, &str)] = &[
        ("DELETE", "/_shard/tenants/acme", ""),
        ("POST", "/_shard/query", r#"{"query":"get notes"}"#),
    ];
    let mut want = Vec::new();
    for (i, &(method, target, body)) in cases.iter().enumerate() {
        let id = format!("case-{i}");
        assert_eq!(
            send(&addr, method, target, body, &id, page),
            403,
            "{target}"
        );
        want.push((id, method.into(), target.into(), "403".to_string()));
    }
    // Under this machine's name the route answers, and writes its line.
    assert_eq!(
        send(&addr, "DELETE", "/_shard/tenants/acme", "", "routed", ""),
        404
    );
    let _ = child.kill();
    let _ = child.wait();
    let refused = lines_of(&log, "refused");
    let admin = admin_lines(&log);
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    drop(lines);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(refused, want);
    assert_eq!(
        admin,
        [(
            "routed".to_string(),
            "DELETE".to_string(),
            "/_shard/tenants/acme".to_string(),
            "404".to_string()
        )]
    );
    // Each names why, as its 403 says it.
    for l in text.lines().filter(|l| l.contains(r#""event":"refused""#)) {
        assert!(l.contains("rebind.example"), "{l}");
    }
}
