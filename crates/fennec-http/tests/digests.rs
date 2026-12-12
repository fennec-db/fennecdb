//! What a database holds, summed, served: a file's at `GET /_digest`
//! under its server's token, a node's tenant's at
//! `GET /_admin/tenants/<t>/digest` under the admin token, each answered
//! from a pin -- a reader holding the lock does not keep it waiting.

use fennec_core::prelude::*;
use fennec_http::tenants::Tenants;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::Duration;

fn call(port: u16, method: &str, target: &str, body: &[u8], token: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

fn exec(db: &mut Database, sql: &str) {
    db.execute_with(&fennec_ql::parse_one(sql).unwrap(), &[])
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// The answer `db` would make, its collections as the engine sums them.
fn expected(db: &Database) -> String {
    let collections: Vec<String> = (db.digest().unwrap().iter())
        .map(|(c, d)| format!(r#""{c}":{{"rows":{},"digest":"{:016x}"}}"#, d.rows, d.sum))
        .collect();
    format!(
        r#"{{"version":1,"lineage":null,"seq":{},"collections":{{{}}}}}"#,
        db.change_seq(),
        collections.join(",")
    )
}

fn serve(db: Arc<RwLock<Database>>, token: &str) -> u16 {
    fennec_http::audit::set_delay(0);
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(token.into()),
        ..Config::default()
    };
    let server = Server::new(db, cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    port
}

/// A file's server answers its digest under its token alone, at its
/// change, while a reader holds the database's lock -- a write waiting on
/// that reader would wait on the walk too, were it walked under the lock
/// -- and a replica's server answers its own.
#[test]
fn a_files_digest_is_its_tokens() {
    let mut db = Database::new();
    exec(&mut db, "create collection notes (title text, n int)");
    exec(&mut db, "create collection none (x int)");
    exec(
        &mut db,
        r#"put notes [{title: "a", n: 1}, {title: "b", n: 2}]"#,
    );
    let want = expected(&db);
    assert!(want.contains(r#""notes":{"rows":2,"#), "{want}");
    assert!(
        want.contains(r#""none":{"rows":0,"digest":"0000000000000000"}"#),
        "{want}"
    );
    let db = Arc::new(RwLock::new(db));
    let port = serve(Arc::clone(&db), "tok");

    assert_eq!(call(port, "GET", "/_digest", b"", None).0, 401);
    assert_eq!(call(port, "GET", "/_digest", b"", Some("wrong")).0, 401);
    assert_eq!(call(port, "POST", "/_digest", b"", Some("tok")).0, 405);
    let held = db.read().unwrap();
    let r = call(port, "GET", "/_digest", b"", Some("tok"));
    drop(held);
    assert_eq!(r, (200, want.clone()));

    // A replica: the primary's writes applied, read-only, its own digest
    // at its own change -- the primary's.
    let tap = Tap::default();
    let mut primary = Database::with_sink(Box::new(tap.clone()));
    exec(&mut primary, "create collection notes (title text, n int)");
    exec(&mut primary, "create collection none (x int)");
    exec(
        &mut primary,
        r#"put notes [{title: "a", n: 1}, {title: "b", n: 2}]"#,
    );
    let mut replica = Database::new();
    replica.follow(vec![(7, 0)]).unwrap();
    replica.apply(&tap.0.lock().unwrap()).unwrap();
    let port = serve(Arc::new(RwLock::new(replica)), "rtok");
    let r = call(port, "GET", "/_digest", b"", Some("rtok"));
    assert_eq!(r.0, 200, "{}", r.1);
    // Of the lineage it follows, at the change it applied.
    let lineage = format!("{:08x}", 0u32);
    assert_eq!(
        r.1,
        want.replace(r#""lineage":null"#, &format!(r#""lineage":"{lineage}""#))
    );
}

#[derive(Clone, Default)]
struct Tap(Arc<std::sync::Mutex<Vec<u8>>>);

impl Sink for Tap {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// A node's tenant's digest is its admin's, and the copy an install of its
/// image makes answers it alike: the same rows at the same change.
#[test]
fn a_tenants_digest_is_its_admins_and_its_copys_the_same() {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-digests-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        admin_token: Some("adm".into()),
        ..Config::default()
    };
    let server = Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let adm = Some("adm");
    assert_eq!(call(port, "PUT", "/_admin/tenants/acme", b"", adm).0, 201);
    for q in [
        "create collection notes (title text, n int)",
        r#"put notes [{title: "a", n: 1}, {title: "b", n: 2}, {title: "c", n: 3}]"#,
        "del notes where n = 2",
    ] {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, q);
        body.push('}');
        let r = call(port, "POST", "/t/acme/query", body.as_bytes(), None);
        assert_eq!(r.0, 200, "{q}: {}", r.1);
    }

    let digest = "/_admin/tenants/acme/digest";
    assert_eq!(call(port, "GET", digest, b"", None).0, 401);
    assert_eq!(call(port, "GET", digest, b"", Some("wrong")).0, 401);
    assert_eq!(
        call(port, "GET", "/_admin/tenants/nobody/digest", b"", adm).0,
        404
    );
    let r = call(port, "GET", digest, b"", adm);
    assert_eq!(r.0, 200, "{}", r.1);
    let want = {
        let t = tenants.get("acme").unwrap();
        let db = t.db.read().unwrap();
        expected(&db)
    };
    assert_eq!(r.1, want);
    assert!(r.1.contains(r#""notes":{"rows":2,"#), "{}", r.1);

    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let image = {
        let req = "GET /_admin/tenants/acme/file HTTP/1.1\r\nHost: localhost\r\n\
                   Connection: close\r\nAuthorization: Bearer adm\r\n\r\n";
        s.write_all(req.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        assert!(out.starts_with(b"HTTP/1.1 200"));
        out[at..].to_vec()
    };
    let r = call(port, "PUT", "/_admin/tenants/copy/file", &image, adm);
    assert_eq!(r.0, 201, "{}", r.1);
    let copy = call(port, "GET", "/_admin/tenants/copy/digest", b"", adm);
    assert_eq!(copy, (200, want));
    let _ = std::fs::remove_dir_all(&dir);
}
