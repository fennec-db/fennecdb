//! A tenant node: `fennec-server --dir`, the real binary.
//!
//! The tenant is the path's (`/t/<tenant>/`), looked up again for every
//! request -- so a tenant created after a connection opened is there for
//! it, one frozen for a move refuses writes while its reads go on, and one
//! deleted meanwhile is gone.

#[path = "support.rs"]
mod support;

use fennec_http::crypto::hmac_sha256;
use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};
use support::{column, count, start, tmp, Http, Server, SIGKILL};

const ADMIN: &str = "admin-token";

struct Node {
    server: Server,
    dir: std::path::PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.server.child.kill();
        let _ = self.server.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(name: &str) -> Node {
    let dir = tmp("tenants", name);
    std::fs::create_dir_all(&dir).unwrap();
    let server = start(&["--admin-token", ADMIN, "--dir", dir.to_str().unwrap()]);
    Node { server, dir }
}

impl Node {
    fn http(&self) -> Http {
        self.server.http()
    }

    /// An `/_admin/` request: create, freeze, thaw or delete a tenant.
    fn admin(&self, method: &str, path: &str) -> u16 {
        self.http().with_token(ADMIN).ask(method, path, "").status
    }
}

/// `prefix`'s statement, which must be answered.
fn run(c: &mut Http, prefix: &str, q: &str) -> String {
    c.query_at(prefix, q)
        .unwrap_or_else(|e| panic!("{prefix} {q}: {e:?}"))
}

#[test]
fn the_path_names_the_tenant() {
    let n = node("two");
    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    assert_eq!(n.admin("PUT", "/_admin/tenants/beta"), 201);

    let mut c = n.http();
    run(&mut c, "/t/acme", "create collection notes (title text)");
    run(&mut c, "/t/acme", r#"put notes {title: "acme's"}"#);
    run(&mut c, "/t/beta", "create collection notes (title text)");
    run(&mut c, "/t/beta", r#"put notes {title: "beta's"}"#);

    // One file each: the same collection name, the same ids, other rows.
    let title = |c: &mut Http, t: &str| column(&run(c, t, "get notes select title"), "title");
    assert_eq!(title(&mut c, "/t/acme"), ["acme's"]);
    assert_eq!(title(&mut c, "/t/beta"), ["beta's"]);

    // A tenant this node does not have is a 404, and a name that is no
    // tenant's is refused before it reaches a path.
    let (status, body) = c.query_at("/t/nobody", "collections").unwrap_err();
    assert_eq!(status, 404, "{body}");
    assert!(body.contains("nobody"), "{body}");
    let (status, _) = c.query_at("/t/..", "collections").unwrap_err();
    assert!(status >= 400);
}

#[test]
fn a_tenant_created_after_the_connection_is_there_for_it() {
    // The registry is asked again for every request, so a keep-alive
    // connection outlives a tenant being created, closed as idle, or
    // deleted.
    let n = node("later");
    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    let mut c = n.http();
    run(&mut c, "/t/acme", "create collection notes (title text)");

    assert_eq!(n.admin("DELETE", "/_admin/tenants/acme"), 204);
    let (status, body) = c.query_at("/t/acme", "get notes count").unwrap_err();
    assert_eq!(status, 404, "{body}");

    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    run(&mut c, "/t/acme", "create collection notes (title text)");
    assert_eq!(count(&run(&mut c, "/t/acme", "get notes count")), 0);
}

#[test]
fn a_frozen_tenant_refuses_writes_and_answers_reads() {
    let n = node("frozen");
    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    let mut c = n.http();
    run(&mut c, "/t/acme", "create collection notes (title text)");
    run(&mut c, "/t/acme", r#"put notes {title: "before"}"#);

    assert_eq!(n.admin("POST", "/_admin/tenants/acme/freeze"), 200);
    for q in [
        r#"put notes {title: "during"}"#,
        "create index on notes (title) @sorted",
    ] {
        let (status, body) = c.query_at("/t/acme", q).unwrap_err();
        assert!(status >= 400, "{q}: {status}");
        assert!(body.contains("moved"), "{q}: {body}");
    }
    assert_eq!(
        column(&run(&mut c, "/t/acme", "get notes select title"), "title"),
        ["before"]
    );

    assert_eq!(n.admin("POST", "/_admin/tenants/acme/thaw"), 200);
    run(&mut c, "/t/acme", r#"put notes {title: "after"}"#);
    assert_eq!(count(&run(&mut c, "/t/acme", "get notes count")), 2);
}

/// A `name`d value of a JSON answer, its text.
fn text_of(body: &str, name: &str) -> String {
    let rest = body.split(&format!("\"{name}\":\"")).nth(1);
    let value = rest.and_then(|r| r.split('"').next());
    value
        .unwrap_or_else(|| panic!("no `{name}` in {body}"))
        .to_string()
}

/// A tenant's file keeps its identity through a kill, whatever its node
/// renamed over it: a copy that took its primary's image follows over that
/// file, named, once its node is back, and so does an old primary its node
/// had compacted, while a file put at the place by hand is refused and kept
/// as it is. Bound to the node's renames at a close alone, the identity went
/// with every kill after one, and a router's replica and an old primary were
/// each an operator's to remove.
#[test]
fn a_tenants_file_keeps_its_identity_through_a_kill() {
    let repl = "r".repeat(32);
    let dir = |name: &str| {
        let dir = tmp("tenants", name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let (one, two) = (dir("killed-1"), dir("killed-2"));
    let serve = |dir: &std::path::Path| {
        let dir = dir.to_str().unwrap();
        let token = ["--replication-token", &repl];
        start(&["--admin-token", ADMIN, "--dir", dir, token[0], token[1]])
    };
    let ask = |s: &Server, method: &str, path: &str, body: &str| {
        s.http().with_token(ADMIN).ask(method, path, body)
    };
    // What the router's attach asks: a follow of the node at `from`, over
    // the file carrying `id` alone.
    let follow = |s: &Server, from: &Server, id: &str| {
        let body = format!(
            r#"{{"from":"http://127.0.0.1:{}","instances":["{id}"]}}"#,
            from.port
        );
        ask(s, "POST", "/_admin/tenants/acme/follow", &body)
    };
    let title = "get notes select title";
    let reads = |s: &Server, want: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let got = s.http().query_at("/t/acme", title);
            if got.as_ref().is_ok_and(|b| b.contains(want)) {
                return;
            }
            assert!(Instant::now() < deadline, "never read {want}: {got:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let (primary, copy) = (serve(&one), serve(&two));
    let made = ask(&primary, "PUT", "/_admin/tenants/acme", "");
    assert_eq!(made.status, 201, "{}", made.body);
    let first = text_of(&made.body, "instance");
    let mut c = primary.http();
    run(&mut c, "/t/acme", "create collection notes (title text)");
    run(&mut c, "/t/acme", r#"put notes {title: "one"}"#);
    let made = ask(&copy, "PUT", "/_admin/tenants/acme", "");
    assert_eq!(made.status, 201, "{}", made.body);
    let told = follow(&copy, &primary, &text_of(&made.body, "instance"));
    assert_eq!(told.status, 200, "{}", told.body);
    let id = text_of(&told.body, "instance");
    // Its rows are in the image, renamed over the file the create made.
    reads(&copy, "one");

    copy.signal(SIGKILL);
    let copy = serve(&two);
    let told = follow(&copy, &primary, &id);
    assert_eq!(told.status, 200, "the copy killed: {}", told.body);
    run(&mut c, "/t/acme", r#"put notes {title: "two"}"#);
    reads(&copy, "two");

    // The primary's, compacted, its node killed and the copy promoted.
    run(&mut c, "/t/acme", "compact");
    primary.signal(SIGKILL);
    let promoted = ask(&copy, "POST", "/_admin/tenants/acme/promote", "");
    assert_eq!(promoted.status, 200, "{}", promoted.body);
    run(&mut copy.http(), "/t/acme", r#"put notes {title: "three"}"#);
    let primary = serve(&one);
    let told = follow(&primary, &copy, &first);
    assert_eq!(told.status, 200, "the old primary killed: {}", told.body);
    let id = text_of(&told.body, "instance");
    reads(&primary, "three");

    // Another file put at the place by hand, the sidecar kept.
    primary.signal(SIGKILL);
    let file = one.join("acme.fennec");
    std::fs::copy(&file, one.join("by-hand")).unwrap();
    std::fs::rename(one.join("by-hand"), &file).unwrap();
    let held = std::fs::read(&file).unwrap();
    let primary = serve(&one);
    let told = follow(&primary, &copy, &id);
    assert_eq!(told.status, 409, "a file by hand: {}", told.body);
    assert!(told.body.contains(r#""instance":null"#), "{}", told.body);
    let kept = std::fs::read(&file).unwrap();
    assert!(kept.starts_with(&held), "the file put by hand, kept");
    drop((primary, copy));
    for dir in [one, two] {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A tenant's hook secrets are its file's through a kill, whatever its node
/// renamed over that file: a signed event is taken by the node started
/// again after a compact, and by a copy sent its set before its primary's
/// image came, killed once it held the image, and promoted. One whose file
/// was replaced by hand while the node was down is still armed by none.
/// Carried to the new file at the node's tick alone, or its stream's hello,
/// a kill in between had the set set aside and every event answered 401.
#[test]
fn a_tenants_hook_secrets_are_its_files_through_a_kill() {
    const SECRET: &str = "whsec_of_a_tenant_whose_node_is_killed";
    let repl = "r".repeat(32);
    let dir = |name: &str| {
        let dir = tmp("tenants", name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let (one, two) = (dir("hooks-killed-1"), dir("hooks-killed-2"));
    let serve = |dir: &std::path::Path, sync: &str| {
        let dir = dir.to_str().unwrap();
        let args = ["--dir", dir, "--replication-token", &repl, "--sync", sync];
        start(&[&["--admin-token", ADMIN], &args[..]].concat())
    };
    // No tick within the test: what carries the set is the swap alone.
    let never = "600000";
    let ask = |s: &Server, method: &str, path: &str, body: &str| {
        let path = format!("/_admin/tenants/acme{path}");
        let r = s.http().with_token(ADMIN).ask(method, &path, body);
        assert!(matches!(r.status, 200 | 201), "{path}: {}", r.body);
        r.body
    };
    let event = |s: &Server, id: &str| {
        let body = format!(r#"{{"id":"{id}","order":"o-1"}}"#);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let t = now.unwrap().as_secs();
        let mac = hmac_sha256(SECRET.as_bytes(), format!("{t}.{body}").as_bytes());
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        let sig = format!("t={t},v1={hex}");
        let headers = [("Content-Type", "application/json")];
        let headers = [&headers[..], &[("Stripe-Signature", sig.as_str())]].concat();
        let path = "/t/acme/_hooks/stripe";
        s.http().ask_with("POST", path, &body, &headers)
    };
    let killed = |s: Server| {
        let (_, log) = s.signal(SIGKILL);
        assert!(!log.contains(SECRET), "a secret logged: {log}");
    };

    let node = serve(&one, never);
    ask(&node, "PUT", "", "");
    for q in [
        "create collection orders (ref text @hash, status text)",
        "put orders {ref: 'o-1', status: 'open'}",
        "create statement paid($order text from event.order) on hook stripe as set orders \
         {status: 'paid'} where ref = $order require 1",
    ] {
        run(&mut node.http(), "/t/acme", q);
    }
    let hook = format!(r#"{{"scheme":"stripe","secrets":["{SECRET}"]}}"#);
    ask(&node, "PUT", "/hooks/stripe", &hook);
    run(&mut node.http(), "/t/acme", "compact");
    killed(node);
    let primary = serve(&one, "250");
    let taken = event(&primary, "evt_1");
    assert_eq!(taken.status, 200, "after a compact: {}", taken.body);

    // The copy's stream is let through once the copy holds its set: the
    // image is renamed over the file the set was sent for.
    let copy = serve(&two, never);
    ask(&copy, "PUT", "", "");
    let gate = TcpListener::bind("127.0.0.1:0").unwrap();
    let from = format!(
        r#"{{"from":"http://127.0.0.1:{}"}}"#,
        gate.local_addr().unwrap().port()
    );
    ask(&copy, "POST", "/follow", &from);
    let set = ask(&primary, "GET", "/hook-secrets", "");
    ask(&copy, "PUT", "/hook-secrets", &set);
    let to = primary.port;
    std::thread::spawn(move || {
        for theirs in gate.incoming().flatten() {
            let Ok(ours) = TcpStream::connect(("127.0.0.1", to)) else {
                return;
            };
            let halves = [
                (theirs.try_clone().unwrap(), ours.try_clone().unwrap()),
                (ours, theirs),
            ];
            for (mut from, mut to) in halves {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                    let _ = to.shutdown(Shutdown::Write);
                });
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let got = (copy.http()).query_at("/t/acme", "get orders select status");
        if got.as_ref().is_ok_and(|b| b.contains("paid")) {
            break;
        }
        assert!(Instant::now() < deadline, "never took its image: {got:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    killed(copy);
    let copy = serve(&two, never);
    ask(&copy, "POST", "/promote", "");
    let taken = event(&copy, "evt_2");
    assert_eq!(taken.status, 200, "after its image: {}", taken.body);

    // Compacted and killed again, and another file put at the place.
    run(&mut copy.http(), "/t/acme", "compact");
    killed(copy);
    let file = two.join("acme.fennec");
    std::fs::copy(&file, two.join("by-hand")).unwrap();
    std::fs::rename(two.join("by-hand"), &file).unwrap();
    let copy = serve(&two, never);
    let refused = event(&copy, "evt_3");
    assert_eq!(refused.status, 401, "a file by hand: {}", refused.body);
    let aside = std::fs::read_to_string(two.join("acme.hooks.unread")).unwrap();
    assert!(aside.contains(SECRET), "set aside whole");
    killed(primary);
    killed(copy);
    for dir in [one, two] {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A client that stops reading a large answer does not hold its tenant:
/// the request lets go of it before writing. The socket has no write
/// timeout, so a tenant held through the write would keep a freeze waiting
/// for as long as the client did not read, and every request for the
/// tenant queued behind the freeze.
#[test]
fn a_client_that_stops_reading_does_not_hold_the_tenant() {
    let n = node("stalled");
    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    let mut c = n.http();
    run(&mut c, "/t/acme", "create collection notes (body text)");
    // Some 4 MB of rows: more than the socket buffers between us hold.
    let body = "x".repeat(1_000);
    let batch: Vec<String> = (0..200).map(|_| format!("{{body: \"{body}\"}}")).collect();
    for _ in 0..20 {
        run(
            &mut c,
            "/t/acme",
            &format!("put notes [{}]", batch.join(", ")),
        );
    }
    let mut stalled = TcpStream::connect(("127.0.0.1", n.server.port)).unwrap();
    stalled
        .write_all(b"GET /t/acme/notes HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));

    let t = Instant::now();
    assert_eq!(n.admin("POST", "/_admin/tenants/acme/freeze"), 200);
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!(n.admin("POST", "/_admin/tenants/acme/thaw"), 200);
    assert_eq!(count(&run(&mut c, "/t/acme", "get notes count")), 4000);
    drop(stalled);
}

/// A tenant's statements are its own: `/t/<tenant>/_stats/statements`
/// holds them alone -- their text names the tenant's collections -- and the
/// node's `/_stats/statements`, every tenant's with its name, is the
/// admin's alone.
#[test]
fn a_tenant_sees_its_own_statements() {
    let n = node("stats");
    assert_eq!(n.admin("PUT", "/_admin/tenants/acme"), 201);
    assert_eq!(n.admin("PUT", "/_admin/tenants/beta"), 201);
    let mut c = n.http();
    run(
        &mut c,
        "/t/acme",
        "create collection acme_notes (title text)",
    );
    run(
        &mut c,
        "/t/beta",
        "create collection beta_notes (title text)",
    );
    run(&mut c, "/t/beta", r#"put beta_notes {title: "x"}"#);

    let a = n.http().ask("GET", "/t/beta/_stats/statements", "");
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(
        a.body.contains("beta_notes") && !a.body.contains("acme_notes"),
        "{}",
        a.body
    );

    // The node's own lists every tenant's, named, to its admin alone.
    assert_eq!(n.http().ask("GET", "/_stats/statements", "").status, 401);
    let a = n
        .http()
        .with_token(ADMIN)
        .ask("GET", "/_stats/statements", "");
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(
        a.body.contains("\"tenant\":\"acme\"") && a.body.contains("\"tenant\":\"beta\""),
        "{}",
        a.body
    );
}

/// A subscription opened on `prefix`, or the status it was refused with.
fn subscribe(port: u16, prefix: &str) -> Result<TcpStream, String> {
    use std::io::Read;
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "GET {prefix}/notes/changes HTTP/1.1\r\nHost: localhost\r\n\r\n"
    )
    .unwrap();
    let mut seen = String::new();
    let mut buf = [0u8; 4096];
    while !seen.contains("event: seed") {
        let k = s.read(&mut buf).unwrap();
        seen.push_str(&String::from_utf8_lossy(&buf[..k]));
        if k == 0 || (seen.len() >= 12 && !seen.starts_with("HTTP/1.1 200")) {
            return Err(seen);
        }
    }
    Ok(s)
}

/// A node that sets no quota of streams or held writes holds each tenant
/// to a quarter of its connections of each: a tenant's dashboards and
/// workers cannot take every connection its neighbours share, where
/// `--http-max-streams` counts each tenant's own and nothing counted a
/// tenant's held writes. Two of eight here; the other tenant opens its
/// own beside.
#[test]
fn a_tenants_waits_are_a_share_of_the_nodes_connections() {
    let dir = tmp("tenants", "share");
    std::fs::create_dir_all(&dir).unwrap();
    let server = start(&[
        "--admin-token",
        ADMIN,
        "--dir",
        dir.to_str().unwrap(),
        "--max-connections",
        "8",
    ]);
    let n = Node { server, dir };
    assert!(n.server.logged(
        "each tenant may hold 2 streams and 2 held writes of the node's 8 connections",
        Duration::from_secs(5)
    ));
    let mut c = n.http();
    for t in ["acme", "beta"] {
        assert_eq!(n.admin("PUT", &format!("/_admin/tenants/{t}")), 201);
        run(
            &mut c,
            &format!("/t/{t}"),
            "create collection notes (title text)",
        );
    }
    drop(c);
    let acme = [
        subscribe(n.server.port, "/t/acme").unwrap(),
        subscribe(n.server.port, "/t/acme").unwrap(),
    ];
    let refused = subscribe(n.server.port, "/t/acme").unwrap_err();
    assert!(refused.starts_with("HTTP/1.1 429"), "{refused}");
    let beta = subscribe(n.server.port, "/t/beta").unwrap();
    // A held write is counted apart, and to the same share.
    let held = n.http().ask_with(
        "POST",
        "/t/acme/query",
        "{\"query\": \"del notes where title = \\\"none\\\"\"}",
        &[("Fennec-Wait", "20")],
    );
    assert_eq!(held.status, 200, "{}", held.body);
    drop((acme, beta));
}

/// A tenant's hook secrets naming another file than the tenant's -- its
/// file replaced by hand while the node was down -- are set aside as the
/// node starts, and the line saying so asks its operator to set them again
/// only onto a file that is the tenant's own: the node cannot tell a copy
/// of the tenant's own file from another owner's file of the name, whose
/// database the secrets would arm. A set that does not read asks nothing
/// of the kind.
#[test]
fn a_set_naming_another_file_is_set_aside_asking_whose_the_file_is() {
    let dir = tmp("tenants", "aside");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.to_str().unwrap();
    let args = ["--admin-token", ADMIN, "--dir", path];
    let server = start(&args);
    let mut admin = server.http().with_token(ADMIN);
    for t in ["acme", "beta"] {
        let r = admin.ask("PUT", &format!("/_admin/tenants/{t}"), "");
        assert_eq!(r.status, 201, "{t}: {}", r.body);
        let mut c = server.http();
        for q in [
            "create collection orders (ref text @hash, status text)",
            "create statement paid($order text from event.order) on hook stripe as set orders \
             {status: 'paid'} where ref = $order and status = 'open' require 1",
        ] {
            run(&mut c, &format!("/t/{t}"), q);
        }
        let r = admin.ask(
            "PUT",
            &format!("/_admin/tenants/{t}/hooks/stripe"),
            &format!(r#"{{"scheme":"stripe","secrets":["whsec_{t}"],"tolerance":"5m"}}"#),
        );
        assert_eq!(r.status, 200, "{t}: {}", r.body);
    }
    let _ = server.terminate();
    // acme's file replaced by a copy, another file; beta's set cut short.
    let file = dir.join("acme.fennec");
    let copy = dir.join("acme.copy");
    std::fs::copy(&file, &copy).unwrap();
    std::fs::rename(&copy, &file).unwrap();
    std::fs::write(dir.join("beta.hooks"), "1").unwrap();
    let server = start(&args);
    let asked = "set them again from it only if the file there is the tenant's own";
    // The line of `t`'s set aside, which the start writes before it
    // listens.
    let said = |t: &str| {
        let log = server.log.lock().unwrap();
        let line = log.lines().find(|l| {
            l.starts_with(&format!("tenant `{t}`'s hook secrets ")) && l.contains("set aside as")
        });
        line.unwrap_or_else(|| panic!("{t}: {log}")).to_string()
    };
    let acme = said("acme");
    assert!(
        acme.contains("name another file than the tenant's") && acme.contains(asked),
        "{acme}"
    );
    let beta = said("beta");
    assert!(!beta.contains(asked), "{beta}");
    let kept = std::fs::read_to_string(dir.join("acme.hooks.unread")).unwrap();
    assert!(kept.contains("whsec_acme"), "set aside whole: {kept}");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}
