//! fennec studio (`--studio`): off unless asked for, every answer under its
//! path held to a strict content security policy, its files served as they
//! are in the repository, as the gzip the build made where it is taken --
//! and `/_whoami`, which it shows a token by.

use crate::support::{start, tmp};

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; \
                   font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; \
                   form-action 'none'; frame-ancestors 'none'";

#[test]
fn the_studio_is_off_unless_asked_for() {
    let s = start(&["--http-token", "root"]);
    let mut http = s.http();
    // No token: still 404, not 401 -- the path is no more than an unknown one.
    for target in ["/_studio/", "/_studio", "/_studio/app.js"] {
        let a = http.ask("GET", target, "");
        assert_eq!(a.status, 404, "{target}: {}", a.body);
        assert!(a.body.contains("--studio"), "{}", a.body);
        assert_eq!(a.header("content-security-policy"), None);
    }
    let a = http.with_token("root").ask("GET", "/_studio/", "");
    assert_eq!(a.status, 404);
}

#[test]
fn the_studio_is_served_with_its_headers() {
    let s = start(&["--studio", "--http-token", "root"]);
    let mut http = s.http();

    // The page, with no token: the token is pasted into it.
    let page = http.ask("GET", "/_studio/", "");
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.header("content-security-policy"), Some(CSP));
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert_eq!(page.header("etag"), None);
    assert_eq!(page.body, include_str!("../../../studio/index.html"));
    // No inline script for the policy to have to allow.
    assert!(!page.body.contains("<script>") && !page.body.contains("<script type=\"module\">"));

    // `/_studio` is sent to the directory its imports resolve against.
    let bare = http.ask("GET", "/_studio", "");
    assert_eq!(bare.status, 308);
    assert_eq!(bare.header("location"), Some("/_studio/"));

    // Every module the page imports, the client's among them, as it is in
    // the repository, kept and asked about again.
    for (path, file, kind) in [
        (
            "app.js",
            include_str!("../../../studio/app.js"),
            "text/javascript; charset=utf-8",
        ),
        (
            "statements.js",
            include_str!("../../../studio/statements.js"),
            "text/javascript; charset=utf-8",
        ),
        (
            "app.css",
            include_str!("../../../studio/app.css"),
            "text/css; charset=utf-8",
        ),
        (
            "client.js",
            include_str!("../../../web/client.js"),
            "text/javascript; charset=utf-8",
        ),
        (
            "http.js",
            include_str!("../../../web/http.js"),
            "text/javascript; charset=utf-8",
        ),
        (
            "builder.js",
            include_str!("../../../web/builder.js"),
            "text/javascript; charset=utf-8",
        ),
    ] {
        let a = http.ask("GET", &format!("/_studio/{path}"), "");
        assert_eq!(a.status, 200, "{path}");
        assert_eq!(a.header("content-type"), Some(kind), "{path}");
        assert_eq!(a.header("cache-control"), Some("no-cache"), "{path}");
        assert_eq!(a.header("content-security-policy"), Some(CSP), "{path}");
        assert_eq!(a.body, file, "{path}");
        let tag = a.header("etag").expect("an etag").to_string();
        let again = http.ask_with(
            "GET",
            &format!("/_studio/{path}"),
            "",
            &[("If-None-Match", &tag)],
        );
        assert_eq!(again.status, 304, "{path}");
        assert_eq!(again.body, "");
    }
    let font = http.ask("GET", "/_studio/plex-mono-400.woff2", "");
    assert_eq!(
        (font.status, font.header("content-type")),
        (200, Some("font/woff2"))
    );

    // Nothing else is under the path, and nothing is written there.
    assert_eq!(http.ask("GET", "/_studio/../data.fennec", "").status, 404);
    assert_eq!(http.ask("GET", "/_studio/nope.js", "").status, 404);
    assert_eq!(http.ask("POST", "/_studio/app.js", "x").status, 405);
    // The data still asks for the token.
    assert_eq!(http.ask("GET", "/collections", "").status, 401);
}

/// Every file as the build embedded it (studio/CLAUDE.md): its gzip as it
/// is, where the request takes gzip -- `--http-gzip off` and a client on
/// this host notwithstanding -- under the gzip's own tag; the file itself,
/// inflated by the server, where it takes none, never a 406, under the
/// file's tag; a conditional request answered by the tag of the
/// representation its `Accept-Encoding` selects. A file gzip does not
/// shrink goes as it is to both. Every gzip is held to the file by an
/// inflater not ours (Python's zlib), and the first load to 80 000 bytes.
#[test]
fn the_studio_sends_each_file_as_its_gzip_or_itself() {
    use fennec_http::studio::ASSETS;
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let takes = [("Accept-Encoding", "gzip, deflate, br")];
    let refuses = [("Accept-Encoding", "gzip;q=0, identity")];
    for args in [&["--studio"][..], &["--studio", "--http-gzip", "off"]] {
        let s = start(args);
        let mut http = s.http();
        let mut gzips = Vec::new();
        let mut sent = std::collections::HashMap::new();
        for a in ASSETS {
            let file = std::fs::read(repo.join(a.from)).unwrap();
            assert_eq!(file.len(), a.size, "{}", a.from);
            let target = format!("/_studio/{}", a.path);
            let html = a.path == "index.html";
            let plain = http.ask("GET", &target, "");
            let gz = http.ask_with("GET", &target, "", &takes);
            let not = http.ask_with("GET", &target, "", &refuses);
            for r in [&plain, &gz, &not] {
                assert_eq!(r.status, 200, "{target}");
                assert_eq!(r.header("content-type"), Some(a.content_type), "{target}");
                assert_eq!(r.header("content-security-policy"), Some(CSP), "{target}");
                let vary = a.gzip.then_some("Accept-Encoding");
                assert_eq!(r.header("vary"), vary, "{target}");
            }
            for r in [&plain, &not] {
                assert!(r.bytes == file, "{target}: the identity is the file");
                assert_eq!(r.header("content-encoding"), None, "{target}");
            }
            if a.gzip {
                assert_eq!(gz.header("content-encoding"), Some("gzip"), "{target}");
                assert!(gz.bytes.len() < file.len(), "{target}");
                assert!(gz.bytes == a.body, "{target}: the gzip is sent as embedded");
                gzips.push((gz.bytes.clone(), file.clone(), target.clone()));
            } else {
                assert_eq!(gz.header("content-encoding"), None, "{target}");
                assert!(gz.bytes == file, "{target}");
            }
            sent.insert(a.path, gz.bytes.len());
            // A HEAD is its GET's head: the gzip's length where it is taken.
            let head = http.ask_with("HEAD", &target, "", &takes);
            let length = head
                .header("content-length")
                .map(|l| l.parse::<usize>().unwrap());
            assert_eq!(length, Some(gz.bytes.len()), "{target}");
            assert_eq!(
                head.header("content-encoding"),
                gz.header("content-encoding")
            );
            if html {
                // Never kept, so never tagged.
                assert_eq!(gz.header("etag"), None);
                assert_eq!(plain.header("etag"), None);
                continue;
            }
            let (own, zipped) = (plain.header("etag").unwrap(), gz.header("etag").unwrap());
            assert_eq!(not.header("etag"), Some(own), "{target}");
            assert_eq!(
                (own != zipped),
                a.gzip,
                "{target}: one tag a representation"
            );
            let ask = |http: &mut crate::support::Http, tag: &str, gzip: bool| {
                let mut h = vec![("If-None-Match", tag)];
                if gzip {
                    h.push(takes[0]);
                }
                http.ask_with("GET", &target, "", &h)
            };
            // Each tag is its own representation's: 304 there, the other's
            // whole answer elsewhere.
            let same = ask(&mut http, zipped, true);
            assert_eq!((same.status, same.bytes.len()), (304, 0), "{target}");
            assert_eq!(same.header("etag"), Some(zipped));
            assert_eq!(same.header("vary"), a.gzip.then_some("Accept-Encoding"));
            assert_eq!(
                same.header("content-encoding"),
                None,
                "{target}: a 304 names no coding"
            );
            let same = ask(&mut http, own, false);
            assert_eq!(
                (same.status, same.header("etag")),
                (304, Some(own)),
                "{target}"
            );
            if a.gzip {
                let other = ask(&mut http, own, true);
                assert_eq!(other.status, 200, "{target}");
                assert!(other.bytes == gz.bytes);
                let other = ask(&mut http, zipped, false);
                assert_eq!(other.status, 200, "{target}");
                assert!(other.bytes == file);
            }
        }
        assert!(gzips.len() >= 20, "{}", gzips.len());
        inflated_by_zlib(&gzips);
        // The first load: the page, and every stylesheet and module it
        // names, as a browser is sent them.
        let page = std::fs::read_to_string(repo.join("studio/index.html")).unwrap();
        let mut first = sent["index.html"];
        for line in page.lines() {
            for kind in ["stylesheet", "modulepreload"] {
                let open = format!("<link rel=\"{kind}\" href=\"");
                if let Some(rest) = line.trim().strip_prefix(&open) {
                    let name = &rest[..rest.find('"').unwrap()];
                    first += sent[name];
                }
            }
        }
        eprintln!("the studio's first load: {first} bytes sent");
        assert!(first <= 80_000, "the studio's first load: {first} bytes");
    }
}

/// Each `(gzip, file, what)` inflated by Python's zlib, an inflater not
/// ours, to the file; skipped where no python3 runs, never under CI.
fn inflated_by_zlib(members: &[(Vec<u8>, Vec<u8>, String)]) {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    const SCRIPT: &str = "
import sys, zlib, struct
data = sys.stdin.buffer.read()
i = 0
while i < len(data):
    (n,) = struct.unpack_from('<I', data, i)
    i += 4
    d = zlib.decompressobj(31)
    raw = d.decompress(data[i:i + n]) + d.flush()
    i += n
    if not d.eof or d.unused_data:
        sys.exit('not one whole member')
    sys.stdout.buffer.write(struct.pack('<I', len(raw)) + raw)
";
    let mut child = match Command::new("python3")
        .args(["-I", "-c", SCRIPT])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            assert!(
                std::env::var_os("CI").is_none_or(|v| v.is_empty()),
                "no python3 to inflate with under CI ({e}): the test would check nothing"
            );
            eprintln!("no python3 to inflate with ({e}): skipped");
            return;
        }
    };
    let mut framed = Vec::new();
    for (gz, _, _) in members {
        framed.extend_from_slice(&(gz.len() as u32).to_le_bytes());
        framed.extend_from_slice(gz);
    }
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&framed));
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    writer.join().unwrap().unwrap();
    assert!(
        child.wait().unwrap().success(),
        "python's zlib refused a member"
    );
    let mut at = 0;
    for (_, file, what) in members {
        let n = u32::from_le_bytes(out[at..at + 4].try_into().unwrap()) as usize;
        assert!(
            out[at + 4..at + 4 + n] == file[..],
            "{what}: zlib inflates it otherwise"
        );
        at += 4 + n;
    }
    assert_eq!(at, out.len());
}

#[test]
fn the_studio_may_also_reach_one_origin_given() {
    let s = start(&[
        "--studio",
        "--studio-connect",
        "https://router.example:8443",
    ]);
    let a = s.http().ask("GET", "/_studio/", "");
    let csp = a.header("content-security-policy").unwrap();
    assert!(
        csp.contains("connect-src 'self' https://router.example:8443;"),
        "{csp}"
    );

    // An origin is all the policy takes: a directive smuggled in is refused
    // at startup.
    let bad = crate::support::try_start(&[
        "--studio",
        "--studio-connect",
        "https://a.example; script-src *",
    ]);
    assert!(bad.is_err_and(|log| log.contains("--studio-connect takes an origin")));
    let alone = crate::support::try_start(&["--studio-connect", "https://a.example"]);
    assert!(alone.is_err_and(|log| log.contains("add --studio")));
}

#[test]
fn whoami_says_whom_the_server_takes_a_token_for() {
    let dir = tmp("studio", "whoami");
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("policy.txt");
    std::fs::write(
        &policy,
        "notes read,write where owner = $jwt.sub\nboard read\nboard update(title) for mod\nlog insert\nlog append-only\n",
    )
    .unwrap();
    let secret = "thirty-two bytes and a few more, for HS256";
    let s = start(&[
        "--http-token",
        "root",
        "--jwt-secret",
        secret,
        "--policy",
        policy.to_str().unwrap(),
        "--auth-delay",
        "0",
    ]);
    let mut http = s.http();
    let full = http.ask_with("GET", "/_whoami", "", &[("Authorization", "Bearer root")]);
    assert_eq!(full.status, 200);
    assert_eq!(
        full.body,
        r#"{"node":"single","tenant":null,"read_only":false,"kind":"full"}"#
    );
    assert_eq!(http.ask("GET", "/_whoami", "").status, 401);

    let access = fennec_http::access::Access::new(secret.as_bytes(), "").unwrap();
    let alice = access.mint(r#"{"sub":"alice"}"#).unwrap();
    let a = http.ask_with(
        "GET",
        "/_whoami",
        "",
        &[("Authorization", &format!("Bearer {alice}"))],
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(
        a.body,
        r#"{"node":"single","tenant":null,"read_only":false,"kind":"scoped","sub":"alice","roles":[],"tenants":null,"unbound":false,"append_only":["log"],"calls":[],"wakes":[],"rules":[{"collection":"notes","grants":["read","insert","update","delete"],"fields":null,"read_fields":null,"rows":"owner = $jwt.sub"},{"collection":"board","grants":["read"],"fields":null,"read_fields":null,"rows":null},{"collection":"log","grants":["insert"],"fields":null,"read_fields":null,"rows":null}]}"#
    );
    // A rule for a role the token does not hold is not shown to it.
    assert!(!a.body.contains("title"));
    let m = access.mint(r#"{"sub":"bo","role":"mod"}"#).unwrap();
    let b = http.ask_with(
        "GET",
        "/_whoami",
        "",
        &[("Authorization", &format!("Bearer {m}"))],
    );
    assert!(
        b.body.contains(
            r#"{"collection":"board","grants":["update"],"fields":["title"],"read_fields":null,"rows":null}"#
        ),
        "{}",
        b.body
    );
    // The roles the server read from its role claim, which the studio shows.
    assert!(
        b.body.contains(r#""sub":"bo","roles":["mod"],"#),
        "{}",
        b.body
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn whoami_on_a_tenant_node_names_the_tenants_a_token_reaches() {
    let dir = tmp("studio-node", "tenants");
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.with_extension("policy");
    std::fs::write(&policy, "notes read\n").unwrap();
    let secret = "thirty-two bytes and a few more, for HS256";
    let s = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--admin-token",
        "admin",
        "--http-token",
        "root",
        "--jwt-secret",
        secret,
        "--policy",
        policy.to_str().unwrap(),
        "--auth-delay",
        "0",
    ]);
    let mut http = s.http();
    for t in ["acme", "globex"] {
        let a = http.ask_with(
            "PUT",
            &format!("/_admin/tenants/{t}"),
            "",
            &[("Authorization", "Bearer admin")],
        );
        assert_eq!(a.status, 201, "{}", a.body);
    }
    let access = fennec_http::access::Access::new(secret.as_bytes(), "").unwrap();
    let alice = access.mint(r#"{"sub":"alice","tenant":"acme"}"#).unwrap();
    let auth = format!("Bearer {alice}");
    let root = http.ask_with("GET", "/_whoami", "", &[("Authorization", &auth)]);
    assert_eq!(root.status, 200, "{}", root.body);
    assert!(root.body.starts_with(r#"{"node":"tenants","tenant":null,"read_only":false,"kind":"scoped","sub":"alice","roles":[],"tenants":["acme"]"#), "{}", root.body);
    let here = http.ask_with("GET", "/t/acme/_whoami", "", &[("Authorization", &auth)]);
    assert!(
        here.body
            .starts_with(r#"{"node":"tenants","tenant":"acme","#),
        "{}",
        here.body
    );
    // Another tenant's is refused as every route under its prefix is.
    assert_eq!(
        http.ask_with("GET", "/t/globex/_whoami", "", &[("Authorization", &auth)])
            .status,
        403
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}
