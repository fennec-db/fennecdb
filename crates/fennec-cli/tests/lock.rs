//! `<file>.lock` from the shell's side. The shell took none: beside a
//! `fennec-server --file`, its `put` printed "1 records" and exited 0, the
//! server's next writes were appended over it, and what was left of its
//! body behind them made a file no open read again (`corrupt: unknown
//! record kind 120`). Every way the shell writes a file now takes the lock
//! first (`fennec_abi::lock`, as the server, `fennec mcp --file` and the
//! native library do), and is refused, naming the holder, exit 1, while
//! another process has the file open; `--read-only` reads it beside them
//! and takes none.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const BIN: &str = env!("CARGO_BIN_EXE_fennec");

/// A directory of its own, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fennec-cli-lock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `fennec <args>`, its stdin empty.
fn fennec(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// `fennec <args>` with `input` piped in.
fn piped(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A shell refused at the start may be gone before its input is
    // written: a broken pipe then is the refusal, told by the exit.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

/// The ids of the table a `get ... select id` printed.
fn ids(out: &Output) -> Vec<i64> {
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    text(&out.stdout)
        .lines()
        .skip_while(|l| !l.starts_with("--"))
        .skip(1)
        .take_while(|l| !l.starts_with('('))
        .map(|l| l.trim().parse().unwrap())
        .collect()
}

/// Refused as a held file is: exit 1, the file and its holder named, and
/// nothing written.
fn refused(out: &Output, path: &str, holder: &str, what: &str) {
    let why = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{what}: {why}");
    assert!(
        why.contains(&format!("{path} is open in another process (")),
        "{what}: {why}"
    );
    assert!(why.contains(holder), "{what}: {holder} in {why}");
    assert!(!text(&out.stdout).contains("records"), "{what}: wrote");
}

/// A symbolic link at `at` to the file `to`. On Windows a file's link needs
/// `SeCreateSymbolicLinkPrivilege`, which CI's account holds and a
/// developer's without Developer Mode may not: there the test says so and
/// passes over, `false` (docs/design/windows.md, 7c).
fn symlink(to: &str, at: &str) -> bool {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(to, at) {
        // ERROR_PRIVILEGE_NOT_HELD
        assert_eq!(e.raw_os_error(), Some(1314), "{e}");
        eprintln!("passed over: no symbolic link made here, the privilege not held: {e}");
        return false;
    }
    true
}

/// `fennec-server`, built beside the shell by a `cargo test` of the
/// workspace, as CI's, or of both crates. A test of this crate alone may
/// find none: the test says so and passes over the server's half, the
/// rest of this file holding the lock with a process of its own.
fn server_bin() -> Option<PathBuf> {
    let bin =
        Path::new(BIN).with_file_name(format!("fennec-server{}", std::env::consts::EXE_SUFFIX));
    bin.is_file().then_some(bin)
}

/// A `fennec-server --file` on a port the system picks, found by its
/// `listening on:` line, every write fsynced before it is answered (so a
/// read-only open after the answer finds it in the file), and stopped by
/// the end of its stdin: the one shutdown, its lock let go.
struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    addr: String,
    log: Arc<Mutex<String>>,
}

impl Server {
    fn start(bin: &Path, file: &str) -> Server {
        Server::spawn(bin, &["--file", file])
    }

    /// A `--dir` node over `dir`, its admin token `adm`.
    fn node(bin: &Path, dir: &str) -> Server {
        Server::spawn(bin, &["--dir", dir, "--admin-token", "adm"])
    }

    fn spawn(bin: &Path, args: &[&str]) -> Server {
        let mut child = Command::new(bin)
            .args(args)
            .args(["--http", "127.0.0.1:0", "--sync", "always"])
            .arg("--exit-on-stdin-close")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let log = Arc::new(Mutex::new(String::new()));
        let addr = loop {
            let mut line = String::new();
            if err.read_line(&mut line).unwrap_or(0) == 0 {
                panic!(
                    "fennec-server ended before it listened:\n{}",
                    log.lock().unwrap()
                );
            }
            log.lock().unwrap().push_str(&line);
            if let Some((_, rest)) = line.split_once("listening on: http://") {
                break rest.split_whitespace().next().unwrap().to_string();
            }
        };
        let sink = Arc::clone(&log);
        std::thread::spawn(move || {
            let mut line = String::new();
            while err.read_line(&mut line).unwrap_or(0) > 0 {
                sink.lock().unwrap().push_str(&line);
                line.clear();
            }
        });
        Server {
            child,
            stdin,
            addr,
            log,
        }
    }

    /// `POST /query`, the answer's body.
    fn query(&self, q: &str) -> String {
        self.run("/query", q).1
    }

    /// `POST <path>` of a statement: the status and the body.
    fn run(&self, path: &str, q: &str) -> (u16, String) {
        let body = format!(
            "{{\"query\":\"{}\"}}",
            q.replace('\\', "\\\\").replace('"', "\\\"")
        );
        self.ask("POST", path, &body, None)
    }

    /// A request: the status and the body.
    fn ask(&self, method: &str, path: &str, body: &str, token: Option<&str>) -> (u16, String) {
        let (head, body) = self.answer(method, path, body, token);
        let status = head.split_whitespace().nth(1);
        (status.and_then(|c| c.parse().ok()).unwrap_or(0), body)
    }

    /// A request: the answer's head and its body.
    fn answer(
        &self,
        method: &str,
        path: &str,
        body: &str,
        token: Option<&str>,
    ) -> (String, String) {
        let mut s = TcpStream::connect(&self.addr).unwrap();
        let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
             {auth}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.addr,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        match answer.split_once("\r\n\r\n") {
            Some((head, body)) => (head.to_string(), body.to_string()),
            None => (answer.clone(), answer),
        }
    }

    /// Its stdin ended, the exit code once it is down.
    fn stop(mut self) -> i32 {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        assert!(
            status.success(),
            "fennec-server: {status}\n{}",
            self.log.lock().unwrap()
        );
        status.code().unwrap()
    }
}

/// The reported write, against a real server. Taken by nothing, the
/// shell's write -- longer than the server's two after it -- landed past
/// the server's end, the server's two landed over its first bytes, and the
/// rest of it, left behind them, was read as a record: the file opened no
/// more. Now the shell is refused while the server holds the file, reads it
/// `--read-only` beside it, and writes once the server is gone, the file
/// whole.
#[test]
fn a_shell_beside_a_server_is_refused_and_the_file_stays_whole() {
    let Some(bin) = server_bin() else {
        eprintln!(
            "passed over: no fennec-server beside {BIN} (cargo test -p fennec-cli -p fennec-server)"
        );
        return;
    };
    let d = Dir::new("server");
    let p = d.file("x.fennec");
    let server = Server::start(&bin, &p);
    assert!(server
        .query("create collection notes (body text)")
        .contains("created"));
    assert!(server
        .query(r#"put notes {id: 1, body: "server one"}"#)
        .contains("\"affected\":1"));
    let pid = format!("pid {})", server.child.id());

    let put = format!(r#"put notes {{id: 2, body: "{}"}}"#, "x".repeat(300));
    let out = fennec(&[&p, "-c", &put]);
    refused(&out, &p, &pid, "-c");
    // Told what to do by what holds it: a server is asked over HTTP.
    let why = text(&out.stderr);
    assert!(why.contains("(fennec-server, pid "), "{why}");
    assert!(why.contains("query it over HTTP"), "{why}");
    assert!(why.contains(&format!("fennec --read-only {p}")), "{why}");
    refused(&piped(&[&p], &format!("{put}\n")), &p, &pid, "piped");
    refused(&fennec(&[&p, "-c", "get notes"]), &p, &pid, "a read");
    // So is a second server, the holder named. Let in, as on Windows before
    // it had a lock, it would have served the file beside the first, and
    // checkpointed its own image over it as its stdin ended.
    let second = Command::new(&bin)
        .args(["--file", &p, "--http", "127.0.0.1:0"])
        .arg("--exit-on-stdin-close")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let why = text(&second.stderr);
    assert_eq!(second.status.code(), Some(1), "{why}");
    assert!(why.contains("it is open already"), "{why}");
    assert!(
        why.contains(&format!("(held by fennec-server, {pid}")),
        "{why}"
    );

    // Read-only, beside it: the file as it stands, and no write.
    assert_eq!(
        ids(&fennec(&["--read-only", &p, "-c", "get notes select id"])),
        [1]
    );
    let out = fennec(&["--read-only", &p, "-c", &put]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("--read-only"));
    // A call whose statement reads is a read there; one that writes, not.
    for def in [
        "create statement noted() as get notes select id",
        "create statement stamp() public as insert notes {body: 'x'}",
    ] {
        let (status, body) = server.run("/query", def);
        assert_eq!(status, 200, "{def}: {body}");
    }
    assert_eq!(ids(&fennec(&["--read-only", &p, "-c", "call noted"])), [1]);
    let out = fennec(&["--read-only", &p, "-c", "call stamp"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("--read-only"));

    for id in [3, 4] {
        let a = server.query(&format!(r#"put notes {{id: {id}, body: "server"}}"#));
        assert!(a.contains("\"affected\":1"), "{a}");
    }
    // A compact renames its image over the file the server has open, as the
    // checkpoint at the stop does: on Windows too, where a rename that
    // refused a target open elsewhere would have stopped every write.
    let (status, body) = server.run("/query", "compact");
    assert_eq!(status, 200, "{body}");
    assert_eq!(server.stop(), 0);

    // Let go with the server: the shell writes, and the file opens whole.
    let out = fennec(&[&p, "-c", &put]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("1 records"));
    assert_eq!(
        ids(&fennec(&[&p, "-c", "get notes select id order id"])),
        [1, 2, 3, 4]
    );
    // And a server opens it again.
    let again = Server::start(&bin, &p);
    assert!(again.query("get notes count").contains('4'));
    assert_eq!(again.stop(), 0);
}

/// A file served through a symbolic link, as #420's reviewer found it: a
/// compact and a checkpoint renamed their image over the link, which was a
/// file of its own from then on, so a shell over the link took that file's
/// lock beside the server, wrote, and the file ended `corrupt: unknown
/// record kind 120`. Each renames over the file the link leads to now: the
/// link stays a link, the shell is refused through it and by the file's
/// own name after a compact, and a checkpoint at the server's stop and the
/// shell's `.checkpoint` keep it so, every row in the one file.
#[test]
fn a_file_served_through_a_link_stays_one_file_across_a_compact() {
    let Some(bin) = server_bin() else {
        eprintln!("passed over: no fennec-server beside {BIN}");
        return;
    };
    let d = Dir::new("served-link");
    let (real, link) = (d.file("real.fennec"), d.file("link.fennec"));
    if !symlink("real.fennec", &link) {
        return;
    }
    let is_link = || {
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    };
    let server = Server::start(&bin, &link);
    for q in [
        "create collection notes (body text, e vector<2> @hnsw)",
        r#"put notes {id: 1, body: "one", e: [1, 0]}"#,
        r#"put notes {id: 2, body: "two", e: [0, 1]}"#,
        "del notes where id = 1",
        "compact",
    ] {
        let (status, body) = server.run("/query", q);
        assert_eq!(status, 200, "{q}: {body}");
    }
    assert!(is_link(), "the compact renamed over the link");
    let pid = format!("(fennec-server, pid {})", server.child.id());
    let put = r#"put notes {id: 9, body: "shell", e: [1, 1]}"#;
    refused(
        &fennec(&[&link, "-c", put]),
        &link,
        &pid,
        "through the link",
    );
    refused(
        &fennec(&[&real, "-c", put]),
        &real,
        &pid,
        "by the file's name",
    );
    let (status, body) = server.run("/query", r#"put notes {id: 3, body: "three", e: [1, 1]}"#);
    assert_eq!(status, 200, "{body}");
    // Its stop checkpoints the graph: another rewrite.
    assert_eq!(server.stop(), 0);
    assert!(is_link(), "the checkpoint renamed over the link");
    let out = piped(&[&link], ".checkpoint\n");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(is_link(), "the shell's checkpoint renamed over the link");
    for p in [&link, &real] {
        assert_eq!(
            ids(&fennec(&[p, "-c", "get notes select id order id"])),
            [2, 3]
        );
    }
}

/// A `--dir` node's tenant file, as #414's reviewer found it: the node took
/// no lock, so `fennec T/acme.fennec -c 'put ...'` beside it wrote, and the
/// node's next writes left the file unreadable (`corrupt: unknown record
/// kind 120`). Each open tenant holds its file's lock now, released with its
/// database: the shell is refused while the node has the tenant open --
/// through a link to the file too -- and the node is refused the tenant, an
/// open and a delete, while a shell has it; each goes on once the other let
/// go, the file whole. The node's refusal is a 503 naming its wait, in its
/// head and its body, since nothing ran and the holder ends without the
/// caller -- as a node started over one still syncing on its way out meets
/// the tenants that one had open, each answered 500 until it was gone -- and
/// its log says so once, whoever asks.
#[test]
fn a_tenant_s_file_is_held_by_its_node_and_refused_to_it() {
    let Some(bin) = server_bin() else {
        eprintln!("passed over: no fennec-server beside {BIN}");
        return;
    };
    let d = Dir::new("node");
    let tenants = d.file("T");
    std::fs::create_dir_all(&tenants).unwrap();
    let p = format!("{tenants}/acme.fennec");
    let node = Server::node(&bin, &tenants);
    let (status, body) = node.ask("PUT", "/_admin/tenants/acme", "", Some("adm"));
    assert_eq!(status, 201, "{body}");
    let (status, body) = node.run("/t/acme/query", "create collection notes (body text)");
    assert_eq!(status, 200, "{body}");
    let (status, body) = node.run("/t/acme/query", r#"put notes {id: 1, body: "node"}"#);
    assert_eq!(status, 200, "{body}");

    let pid = format!("(fennec-server, pid {})", node.child.id());
    let put = format!(r#"put notes {{id: 2, body: "{}"}}"#, "x".repeat(300));
    refused(&fennec(&[&p, "-c", &put]), &p, &pid, "-c");
    let link = d.file("acme-link.fennec");
    if !symlink(&p, &link) {
        return;
    }
    refused(&fennec(&[&link, "-c", &put]), &link, &pid, "through a link");
    for id in [3, 4] {
        let (status, body) = node.run("/t/acme/query", &format!("put notes {{id: {id}}}"));
        assert_eq!(status, 200, "{body}");
    }
    assert_eq!(node.stop(), 0);

    // The other way round: a shell has the file, and a node started over
    // the directory is refused the tenant -- named -- but serves the rest.
    let mut shell = Command::new(BIN)
        .arg(&p)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = shell.stdin.take().unwrap();
    let mut stdout = BufReader::new(shell.stdout.take().unwrap());
    writeln!(stdin, ".tables").unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "notes");
    let node = Server::node(&bin, &tenants);
    let held = format!("open in another process (fennec, pid {})", shell.id());
    let query = r#"{"query":"get notes"}"#;
    for (method, path, body, token) in [
        ("POST", "/t/acme/query", query, None),
        ("GET", "/t/acme/notes", "", None),
        ("GET", "/t/acme/notes/changes", "", None),
        ("DELETE", "/_admin/tenants/acme", "", Some("adm")),
    ] {
        let (head, body) = node.answer(method, path, body, token);
        assert!(head.starts_with("HTTP/1.1 503 "), "{method} {path}: {head}");
        assert!(head.contains("\r\nRetry-After: 1\r\n"), "{path}: {head}");
        assert!(body.contains(&held), "{path}: {body}");
        assert!(body.ends_with(r#","retry_after":1}"#), "{path}: {body}");
    }
    assert!(Path::new(&p).exists(), "deleted from under the shell");
    let log = node.log.lock().unwrap().clone();
    assert_eq!(log.matches(&held).count(), 1, "{log}");
    let (status, body) = node.ask("PUT", "/_admin/tenants/beta", "", Some("adm"));
    assert_eq!(status, 201, "{body}");

    // The shell writes and quits: the node opens the tenant, every row in.
    writeln!(stdin, "{put};").unwrap();
    drop(stdin);
    let out = shell.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let (status, body) = node.run("/t/acme/query", "get notes select id order id");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, r#"[{"id":1},{"id":2},{"id":3},{"id":4}]"#);
    assert_eq!(node.stop(), 0);
    assert_eq!(
        ids(&fennec(&[&p, "-c", "get notes select id order id"])),
        [1, 2, 3, 4]
    );
}

/// Two shells over one file: the second is refused while the first has it
/// open, whichever way it is started, and opens it once the first quit.
#[test]
fn a_second_shell_is_refused_until_the_first_has_quit() {
    let d = Dir::new("two");
    let p = d.file("two.fennec");
    let mut first = Command::new(BIN)
        .arg(&p)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = first.stdin.take().unwrap();
    let mut stdout = BufReader::new(first.stdout.take().unwrap());
    // A `.` command with nothing waiting runs at once: answered, the file
    // is open, and held.
    writeln!(stdin, ".tables").unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "(no collections)");
    let holder = format!("(fennec, pid {})", first.id());

    let put = r#"put notes {body: "second"}"#;
    let out = fennec(&[&p, "-c", put]);
    refused(&out, &p, &holder, "-c");
    // A session is quit, not queried over HTTP.
    let why = text(&out.stderr);
    assert!(
        why.contains("quit that fennec session first") && !why.contains("HTTP"),
        "{why}"
    );
    refused(&piped(&[&p], &format!("{put}\n")), &p, &holder, "piped");
    let out = fennec(&["--read-only", &p, "-c", "collections"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));

    // `.save` over the file the session has open is refused too: written
    // in place, it cut short the file the session maps. Piped, both run at
    // the end of the input, the `.save` behind the statement, and the
    // refusal is the script's exit.
    writeln!(stdin, "create collection notes (body text)\n.save {p}").unwrap();
    drop(stdin);
    let out = first.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let why = text(&out.stderr);
    assert!(
        why.contains(&format!("{p} is open in this process")),
        "{why}"
    );

    let out = fennec(&[&p, "-c", put]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("1 records"));
}

/// What a crash left beside a file -- a compact's image -- goes as the
/// shell opens the file to write it, and a file there with a lock file
/// beside it, a database a user named so, stays: each said on the shell's
/// stderr in the line a server logs, once an open, the kept one at every
/// open. A `--read-only` open removes nothing, and says nothing.
#[test]
fn the_shell_says_what_its_open_removed_or_kept_beside_the_file() {
    let d = Dir::new("swept");
    let p = d.file("swept.fennec");
    let out = fennec(&[&p, "-c", "create collection notes (body text)"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let (beside, named) = (format!("{p}.beside"), format!("{p}.saving"));
    std::fs::write(&beside, vec![7u8; 4096]).unwrap();
    std::fs::write(&named, b"a database a user named so").unwrap();
    std::fs::write(format!("{named}.lock"), b"").unwrap();
    let out = fennec(&["--read-only", &p, "-c", "collections"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "", "a read-only open");
    assert!(Path::new(&beside).exists(), "a read-only open removed it");
    let removed =
        format!("{beside}: removed, 4096 bytes a process writing {p} left beside it as it ended");
    let kept = format!(
        "{named}: kept: a lock file beside it, as a database of that name has; \
         26 bytes beside {p}, to delete with its lock if it is no database"
    );
    let out = fennec(&[&p, "-c", "collections"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), format!("{removed}\n{kept}\n"));
    assert!(!Path::new(&beside).exists(), "the shell's open left it");
    assert!(
        Path::new(&named).exists(),
        "a file beside its lock file removed"
    );
    let out = fennec(&[&p, "-c", "collections"]);
    assert_eq!(text(&out.stderr), format!("{kept}\n"), "the open after");
}

/// Every way the program writes a database file meets the lock: the shell
/// with `-c`, piped or with nothing to read, a read too (the lock is taken
/// at the open), `fennec import`, `backup` and `restore` into it, `fennec mcp
/// --file`, and `.save` over it. The holder here is this test's process,
/// which another process's refusal names by its id. Let go, each opens it.
#[test]
fn every_way_the_program_writes_a_held_file_is_refused() {
    let d = Dir::new("ways");
    let p = d.file("held.fennec");
    let made = fennec(&[&p, "-c", "create collection notes (body text)"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    let held = fennec_abi::lock::hold(&p).unwrap();
    let me = format!("pid {})", std::process::id());
    let put = r#"put notes {body: "a"}"#;

    refused(&fennec(&[&p, "-c", put]), &p, &me, "-c");
    refused(&fennec(&[&p, "-c", "get notes"]), &p, &me, "a read");
    refused(&piped(&[&p], &format!("{put}\n")), &p, &me, "piped");
    refused(&fennec(&[&p]), &p, &me, "nothing to read");
    if cfg!(feature = "import") {
        let source = d.file("none.sqlite");
        let out = fennec(&["import", &source, "--table", "t", "--file", &p]);
        refused(&out, &p, &me, "import");
    }
    if cfg!(feature = "backup") {
        let archive = d.file("no-archive");
        refused(&fennec(&["restore", &archive, &p]), &p, &me, "restore");
        let out = fennec(&["backup", "http://127.0.0.1:9", &p, "--token", "t"]);
        refused(&out, &p, &me, "backup");
    }
    if cfg!(feature = "mcp") {
        refused(&fennec(&["mcp", "--file", &p]), &p, &me, "mcp");
    }
    // `.save` from a session in memory: told, and the file left as it is.
    let out = piped(
        &[],
        &format!("create collection other (x int)\n.save {p}\n"),
    );
    let why = text(&out.stderr);
    assert!(why.contains(&format!("{p} is open in another process (")) && why.contains(&me));
    // Read-only takes no lock, and reads it.
    let out = fennec(&["--read-only", &p, "-c", "collections"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("notes") && !text(&out.stdout).contains("other"));
    // ... and writes nothing to it, a `.checkpoint` and a `.save` over it
    // neither; a copy elsewhere is a file of its own.
    let copy = d.file("copy.fennec");
    let out = piped(
        &["--read-only", &p],
        &format!(".checkpoint\n.save {p}\n.save {copy}\n"),
    );
    let why = text(&out.stderr);
    assert_eq!(why.matches("opened --read-only").count(), 2, "{why}");
    assert!(
        text(&out.stdout).contains(&format!("{copy} written")),
        "{why}"
    );
    let out = fennec(&[&copy, "-c", "collections"]);
    assert!(text(&out.stdout).contains("notes"), "{}", text(&out.stderr));

    drop(held);
    let out = fennec(&[&p, "-c", put]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    // `.save` writes a file that opens as the session's database.
    let q = d.file("saved.fennec");
    let out = piped(
        &[],
        &format!("create collection other (x int)\n.save {q}\n"),
    );
    assert!(
        text(&out.stdout).contains("written"),
        "{}",
        text(&out.stderr)
    );
    let out = fennec(&[&q, "-c", "collections"]);
    assert!(text(&out.stdout).contains("other"), "{}", text(&out.stderr));
}

/// A file in a directory this user may only read: the lock file cannot be
/// made, so the shell says so and names `--read-only`, which reads it
/// without one, as a read there did before the lock. Run as root, the
/// directory refuses nothing and there is nothing to show.
#[cfg(unix)]
#[test]
fn a_file_whose_lock_cannot_be_made_is_read_with_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new("readonly-dir");
    let inner = d.0.join("ro");
    std::fs::create_dir_all(&inner).unwrap();
    let p = inner.join("ro.fennec").to_str().unwrap().to_string();
    let made = fennec(&[&p, "-c", "create collection notes (body text)"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    std::fs::remove_file(format!("{p}.lock")).unwrap();
    let mode = |m| std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    let out = fennec(&[&p, "-c", "collections"]);
    let ro = fennec(&["--read-only", &p, "-c", "collections"]);
    mode(0o755);
    if out.status.success() {
        eprintln!("passed over: the directory refused nothing (run as root?)");
        return;
    }
    let why = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{why}");
    assert!(why.contains(&format!("could not take {p}.lock")), "{why}");
    assert!(
        why.contains(&format!("`fennec --read-only {p}` reads it without a lock")),
        "{why}"
    );
    assert_eq!(ro.status.code(), Some(0), "{}", text(&ro.stderr));
    assert!(text(&ro.stdout).contains("notes"));
}

/// `fennec restore` renamed its file over whatever had the name, a
/// database written since included, and exited 0; a backup into a file did
/// the same. Each refuses a file there already now (exit 2, the file left
/// as it was) unless `--force` says to replace it.
#[cfg(feature = "backup")]
#[test]
fn a_restore_or_a_backup_never_writes_over_a_database_unasked() {
    let d = Dir::new("restore");
    let archive = d.file("archive");
    let mut db = fennec_core::prelude::Database::new();
    for q in [
        "create collection notes (body text)",
        r#"put notes {body: "archived"}"#,
    ] {
        db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
    }
    fennec_archive::archive::Archive::with_key(&archive, None)
        .unwrap()
        .add_image(db.change_seq(), &db.snapshot())
        .unwrap();
    let out = d.file("out.fennec");
    let restored = fennec(&["restore", &archive, &out]);
    assert_eq!(
        restored.status.code(),
        Some(0),
        "{}",
        text(&restored.stderr)
    );
    let wrote = fennec(&[&out, "-c", r#"put notes {body: "written since"}"#]);
    assert!(wrote.status.success(), "{}", text(&wrote.stderr));
    let before = std::fs::read(&out).unwrap();

    let again = fennec(&["restore", &archive, &out]);
    let why = text(&again.stderr);
    assert_eq!(again.status.code(), Some(2), "{why}");
    assert!(
        why.contains("is there already") && why.contains("--force"),
        "{why}"
    );
    assert_eq!(std::fs::read(&out).unwrap(), before, "the file was written");
    // A backup into the name: refused before the primary is asked, which
    // here is no one.
    let backup = fennec(&["backup", "http://127.0.0.1:9", &out, "--token", "t"]);
    let why = text(&backup.stderr);
    assert_eq!(backup.status.code(), Some(2), "{why}");
    assert!(why.contains("is there already"), "{why}");
    assert_eq!(std::fs::read(&out).unwrap(), before);

    // Forced, the restore replaces it: the archive's row alone.
    let forced = fennec(&["restore", &archive, &out, "--force"]);
    assert_eq!(forced.status.code(), Some(0), "{}", text(&forced.stderr));
    let rows = text(&fennec(&[&out, "-c", "get notes select body"]).stdout);
    assert!(
        rows.contains("archived") && !rows.contains("written since"),
        "{rows}"
    );
    // `--force` belongs to those two alone.
    let verify = fennec(&["verify", &archive, "--force"]);
    assert_eq!(verify.status.code(), Some(2), "{}", text(&verify.stderr));
}

/// Every name under `dir`, a subdirectory's as `sub/name`, sorted.
fn listed(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(sub) = todo.pop() {
        for e in std::fs::read_dir(dir.join(&sub)).unwrap() {
            let e = e.unwrap();
            let name = sub.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                todo.push(name.clone());
            }
            names.push(name.to_string_lossy().replace('\\', "/"));
        }
    }
    names.sort();
    names
}

/// A verify, a prune or a restore of an archive at a name with nothing at
/// it makes nothing there and fails (1), each with or without `--tenants`.
/// Opened as an archiver opens one, the name became an empty directory,
/// which a verify and a restore then failed as an archive with no image and
/// a prune let go of nothing in, exiting 0; a node's restore made its
/// output directory before it read the root.
#[cfg(feature = "backup")]
#[test]
fn a_read_of_an_archive_not_there_makes_nothing() {
    let d = Dir::new("archive-not-there");
    let (gone, out, outs) = (d.file("gone"), d.file("out.fennec"), d.file("out"));
    for args in [
        vec!["verify", &gone],
        vec!["prune", &gone, "--keep", "1d"],
        vec!["restore", &gone, &out],
        vec!["verify", "--tenants", &gone],
        vec!["prune", "--tenants", &gone, "--keep", "1d"],
        vec!["restore", "--tenants", &gone, &outs],
    ] {
        let o = fennec(&args);
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {err}");
        assert!(!err.is_empty(), "{args:?} said nothing");
        assert_eq!(
            listed(&d.0),
            Vec::<String>::new(),
            "{args:?} made something: {err}"
        );
    }
}

/// A backup, a restore and an import into a name with nothing at it ask
/// their source first, and take the name's lock only once nothing there
/// refused them, `--force` given or not: a source that refuses -- a primary
/// not there, an archive with no image or without the change or the moment
/// asked for, a sealed backup or a sealed archive's image that the key
/// given, or none, does not open, a tenant's line with no image, a SQLite
/// file or a PostgreSQL not there, followed or not -- leaves the directory
/// as it found it. Taken
/// first, the lock made `<file>.lock` beside no file each time, and a lock
/// file is never removed: removed, a process that opened it before the
/// removal and locked it after would hold a lock no later opener sees
/// (docs/design/engine.md#single-writer).
#[cfg(any(feature = "backup", feature = "import"))]
#[test]
fn a_write_its_source_refuses_leaves_no_lock_file() {
    let d = Dir::new("source-refused");
    let mut cases: Vec<(&str, Vec<String>)> = Vec::new();
    let mut case =
        |what, args: &[&str]| cases.push((what, args.iter().map(|a| a.to_string()).collect()));
    #[cfg(feature = "backup")]
    {
        let empty = d.file("empty-archive");
        std::fs::create_dir(&empty).unwrap();
        // An image at change 2, taken now, and no write after it.
        let archive = d.file("archive");
        let mut db = fennec_core::prelude::Database::new();
        for q in [
            "create collection notes (body text)",
            r#"put notes {body: "archived"}"#,
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        fennec_archive::archive::Archive::with_key(&archive, None)
            .unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
        // A sealed file's head and nothing a key opens.
        let sealed = d.file("sealed.backup");
        let mut bytes = fennec_archive::seal::MAGIC.to_vec();
        bytes.extend([0u8; 56]);
        std::fs::write(&sealed, bytes).unwrap();
        let key = d.file("backup.key");
        std::fs::write(&key, format!("{}\n", "ab".repeat(32))).unwrap();
        // An archive sealed with another key, its one image and no segment:
        // no segment is read with the key before the image is.
        let locked = d.file("sealed-archive");
        let other = fennec_archive::seal::Key::from_hex(&"cd".repeat(32)).unwrap();
        fennec_archive::archive::Archive::with_key(&locked, Some(other))
            .unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
        // A node's root whose one tenant's line holds nothing.
        let root = d.file("root");
        std::fs::create_dir_all(Path::new(&root).join("acme")).unwrap();
        let tenants = d.file("tenants");
        std::fs::create_dir(&tenants).unwrap();
        let b = d.file("b.fennec");
        let r = d.file("r.fennec");
        case(
            "a backup from a primary not there",
            &["backup", "http://127.0.0.1:9", &b, "--token", "t"],
        );
        case(
            "a backup from a primary not there, given --force",
            &[
                "backup",
                "http://127.0.0.1:9",
                &b,
                "--token",
                "t",
                "--force",
            ],
        );
        case(
            "a restore from an archive with no image",
            &["restore", &empty, &r],
        );
        case(
            "a restore from an archive with no image, given --force",
            &["restore", &empty, &r, "--force"],
        );
        case(
            "a restore to a change the archive does not hold",
            &["restore", &archive, &r, "--to-change", "99"],
        );
        case(
            "a restore to a moment before the archive began",
            &["restore", &archive, &r, "--to", "2000-01-01T00:00:00Z"],
        );
        case(
            "a sealed backup the key does not open",
            &["restore", &sealed, &r, "--key-file", &key],
        );
        case(
            "a sealed archive's image the key does not open",
            &["restore", &locked, &r, "--key-file", &key],
        );
        case(
            "a sealed archive's image restored with no key",
            &["restore", &locked, &r],
        );
        case(
            "a tenant whose line holds no image",
            &["restore", "--tenants", &root, &tenants],
        );
    }
    #[cfg(feature = "import")]
    {
        let i = d.file("i.fennec");
        let none = d.file("none.sqlite");
        case(
            "an import of a SQLite file not there",
            &["import", &none, "--table", "t", "--file", &i],
        );
        case(
            "an import from a PostgreSQL not there",
            &[
                "import",
                "postgres://u@127.0.0.1:9/db",
                "--table",
                "t",
                "--file",
                &i,
            ],
        );
        case(
            "a follower of a PostgreSQL not there",
            &[
                "import",
                "postgres://u@127.0.0.1:9/db",
                "--table",
                "t",
                "--file",
                &i,
                "--follow",
            ],
        );
    }
    // Each judged alone: what one left is said, then taken away -- no other
    // process has this directory -- so the next meets the directory as the
    // first did.
    let before = listed(&d.0);
    let mut left = Vec::new();
    for (what, args) in &cases {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = fennec(&args);
        assert_eq!(out.status.code(), Some(1), "{what}: {}", text(&out.stderr));
        let made: Vec<String> = listed(&d.0)
            .into_iter()
            .filter(|n| !before.contains(n))
            .collect();
        for n in &made {
            let at = d.0.join(n);
            let _ = std::fs::remove_file(&at).or_else(|_| std::fs::remove_dir_all(&at));
        }
        if !made.is_empty() {
            left.push(format!("{what}: {made:?}"));
        }
    }
    assert!(left.is_empty(), "left beside no file:\n{}", left.join("\n"));
}

/// A database at a name a copy goes through -- `<file>.copying`, a restore's
/// `<file>.restoring` and the `<file>.saving` it is renamed to once done, a
/// lock file beside it since it was opened to be written -- refuses the copy
/// (`Swept::said`'s words), stays as it was, and leaves nothing beside it:
/// refused under the lock, as the copy began, a backup into a name with
/// nothing at it, given `--force` or not, a restore from an archive and from
/// a sealed backup, and a tenant's in `restore --tenants` left `<file>.lock`
/// beside no file; and at `.saving` each restore took the database's place,
/// which went with all it held.
#[cfg(feature = "backup")]
#[test]
fn a_copy_refused_for_a_database_at_its_side_name_leaves_no_lock_file() {
    let d = Dir::new("side-taken");
    let mut db = fennec_core::prelude::Database::new();
    for q in [
        "create collection notes (body text)",
        r#"put notes {body: "archived"}"#,
    ] {
        db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
    }
    let image = |a: std::io::Result<fennec_archive::archive::Archive>| {
        a.unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
    };
    let archive = d.file("archive");
    image(fennec_archive::archive::Archive::with_key(&archive, None));
    let root = d.file("root");
    let acme = Path::new(&root).join("acme");
    image(fennec_archive::archive::Archive::of_tenant(
        acme, None, "acme",
    ));
    let tenants = d.file("tenants");
    std::fs::create_dir(&tenants).unwrap();
    let mut cases: Vec<(&str, String, Vec<String>)> = Vec::new();
    let mut case = |what, side: String, args: &[&str]| {
        cases.push((what, side, args.iter().map(|a| a.to_string()).collect()))
    };
    let r = d.file("r.fennec");
    let acme = Path::new(&tenants).join("acme.fennec");
    for name in ["restoring", "saving"] {
        let restored = format!("{r}.{name}");
        case(
            "a restore from an archive",
            restored.clone(),
            &["restore", &archive, &r],
        );
        case(
            "a restore from an archive, given --force",
            restored,
            &["restore", &archive, &r, "--force"],
        );
        case(
            "a tenant's restore",
            format!("{}.{name}", acme.display()),
            &["restore", "--tenants", &root, &tenants],
        );
    }
    // A backup, and a sealed one to restore, are a server's to give, its
    // file in a directory of its own.
    let of_primary = Dir::new("side-taken-primary");
    let primary = server_bin().map(|bin| {
        let file = of_primary.file("primary.fennec");
        Server::spawn(&bin, &["--file", &file, "--replication-token", "repl"])
    });
    if let Some(primary) = &primary {
        let url = format!("http://{}", primary.addr);
        let (sealed, key) = (d.file("sealed.backup"), d.file("backup.key"));
        assert_eq!(fennec(&["key", &key]).status.code(), Some(0));
        let made = fennec(&[
            "backup",
            &url,
            &sealed,
            "--token",
            "repl",
            "--key-file",
            &key,
        ]);
        assert_eq!(made.status.code(), Some(0), "{}", text(&made.stderr));
        let b = d.file("b.fennec");
        let copying = format!("{b}.copying");
        let backup = ["backup", &url, &b, "--token", "repl", "--force"];
        case("a backup", copying.clone(), &backup[..5]);
        case("a backup given --force", copying, &backup);
        for name in ["restoring", "saving"] {
            case(
                "a restore from a sealed backup",
                format!("{r}.{name}"),
                &["restore", &sealed, &r, "--key-file", &key],
            );
        }
    } else {
        eprintln!("the backup passed over: no fennec-server built beside the shell");
    }
    for (what, side, args) in &cases {
        let out = fennec(&[side, "-c", "create collection mine (x int)"]);
        assert_eq!(out.status.code(), Some(0), "{what}: {}", text(&out.stderr));
        let (bytes, before) = (std::fs::read(side).unwrap(), listed(&d.0));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = fennec(&args);
        let why = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{what}: {why}");
        let kept = format!("{side}: kept: a lock file beside it");
        assert!(why.contains(&kept), "{what}: {why}");
        assert_eq!(listed(&d.0), before, "{what}: something left");
        assert_eq!(std::fs::read(side).unwrap(), bytes, "{what}");
        std::fs::remove_file(side).unwrap();
        std::fs::remove_file(format!("{side}.lock")).unwrap();
    }
    if let Some(primary) = primary {
        primary.stop();
    }
}

/// Asked first, the source does not take the lock's place: a name with
/// nothing at it whose lock another process holds -- here this test's,
/// as a shell's or an app's open holds it the moment before it makes its
/// file -- is refused once the source is open, naming the holder, and
/// nothing is made at it: a restore's, a tenant's in `restore --tenants`,
/// an import's.
#[cfg(any(feature = "backup", feature = "import"))]
#[test]
fn a_name_held_with_nothing_at_it_is_refused_once_its_source_is_asked() {
    let d = Dir::new("held-nothing");
    let me = format!("pid {})", std::process::id());
    #[cfg(feature = "backup")]
    {
        let mut db = fennec_core::prelude::Database::new();
        for q in [
            "create collection notes (body text)",
            r#"put notes {body: "archived"}"#,
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        let archive = d.file("archive");
        fennec_archive::archive::Archive::with_key(&archive, None)
            .unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
        let r = d.file("r.fennec");
        let held = fennec_abi::lock::hold(&r).unwrap();
        refused(&fennec(&["restore", &archive, &r]), &r, &me, "restore");
        assert!(!Path::new(&r).exists(), "the restore made its file");
        drop(held);

        let root = d.file("root");
        fennec_archive::archive::Archive::of_tenant(Path::new(&root).join("acme"), None, "acme")
            .unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
        let tenants = d.file("tenants");
        std::fs::create_dir(&tenants).unwrap();
        let acme = Path::new(&tenants).join("acme.fennec");
        let held = fennec_abi::lock::hold(&acme).unwrap();
        let out = fennec(&["restore", "--tenants", &root, &tenants]);
        let why = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{why}");
        assert!(why.contains("it is open already"), "{why}");
        assert!(!acme.exists(), "the tenant's file made");
        drop(held);
    }
    #[cfg(feature = "import")]
    {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fennec-import/tests/sqlite-files/names.sqlite");
        let source = source.to_str().unwrap();
        let i = d.file("i.fennec");
        let held = fennec_abi::lock::hold(&i).unwrap();
        let out = fennec(&["import", source, "--table", "comments", "--file", &i]);
        refused(&out, &i, &me, "import");
        assert!(!Path::new(&i).exists(), "the import made its file");
        drop(held);
        // Let go, the same import writes it.
        let out = fennec(&["import", source, "--table", "comments", "--file", &i]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    }
}

/// While a backup into a name with nothing at it asks its primary, it holds
/// no lock: a shell opens the name meanwhile and writes it, where the
/// backup's lock refused the shell before. The backup then meets the file
/// under the lock as one there before -- refused, exit 2 -- and the shell's
/// database stays as the shell left it, never written over unasked; given
/// `--force`, which replaces what was at the name when it began, and
/// nothing was, refused alike. The window is the test's: a relay between
/// the backup and its primary holds the primary's answer until the shell
/// is done.
#[cfg(feature = "backup")]
#[test]
fn a_file_made_while_a_backup_asks_its_primary_is_never_written_over() {
    let Some(bin) = server_bin() else {
        eprintln!("passed over: no fennec-server built beside the shell");
        return;
    };
    let d = Dir::new("backup-window");
    let primary = Server::spawn(
        &bin,
        &[
            "--file",
            &d.file("primary.fennec"),
            "--replication-token",
            "repl",
        ],
    );
    for (name, force, said) in [
        ("out.fennec", false, "is there already"),
        (
            "forced.fennec",
            true,
            "was made while the backup read its source",
        ),
    ] {
        let relay = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let via = format!("http://{}", relay.local_addr().unwrap());
        let to = primary.addr.clone();
        let (asked, asking) = std::sync::mpsc::channel();
        let (go, going) = std::sync::mpsc::channel::<()>();
        let relayed = std::thread::spawn(move || {
            let (mut backup, _) = relay.accept().unwrap();
            let mut server = TcpStream::connect(&to).unwrap();
            let (mut from, mut into) = (backup.try_clone().unwrap(), server.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut into);
            });
            asked.send(server.try_clone().unwrap()).unwrap();
            // The primary's answer, held until the shell is done.
            going.recv().unwrap();
            let _ = std::io::copy(&mut server, &mut backup);
        });
        let out = d.file(name);
        let mut args = vec!["backup", &via, &out, "--token", "repl"];
        if force {
            args.push("--force");
        }
        let backup = Command::new(BIN)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let upstream = asking.recv().unwrap();
        for q in [
            "create collection notes (body text)",
            r#"put notes {body: "made meanwhile"}"#,
        ] {
            let wrote = fennec(&[&out, "-c", q]);
            assert_eq!(wrote.status.code(), Some(0), "{q}: {}", text(&wrote.stderr));
        }
        let made = std::fs::read(&out).unwrap();
        go.send(()).unwrap();
        let done = backup.wait_with_output().unwrap();
        let why = text(&done.stderr);
        assert_eq!(done.status.code(), Some(2), "{name}: {why}");
        assert!(why.contains(said), "{name}: {why}");
        assert_eq!(
            std::fs::read(&out).unwrap(),
            made,
            "{name}: the shell's file written over"
        );
        // The stream the backup left: cut, so the relay ends.
        let _ = upstream.shutdown(std::net::Shutdown::Both);
        relayed.join().unwrap();
    }
    primary.stop();
}

/// A name a power cut left half swapped -- the database's file gone, side
/// files beside it -- is met by `restore` and `backup` without `--force` as
/// the database's open meets it: a swap's image that reads whole is the
/// database there, the swap finished and said, then refused as a file there
/// (exit 2); a part, or two images that read whole, refuse them in the
/// open's words, each side file byte for byte, and so does every open after
/// -- none removes what a refusal kept -- until `--force` replaces it, the
/// next open saying each side file it removes. A restore cut in its own
/// rename, its file whole beside the name gone, is finished by the shell's
/// next open and by a server's start, said. Before, each put its file at
/// the name, and the next open removed what was beside it; a restore's
/// `.restoring`, which no open looked at, stayed beside an empty database.
#[cfg(feature = "backup")]
#[test]
fn a_restore_meets_a_name_a_cut_left_half_swapped() {
    let d = Dir::new("restore-half");
    let archive = d.file("archive");
    let mut db = fennec_core::prelude::Database::new();
    for q in [
        "create collection notes (body text)",
        r#"put notes {body: "archived"}"#,
    ] {
        db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
    }
    fennec_archive::archive::Archive::with_key(&archive, None)
        .unwrap()
        .add_image(db.change_seq(), &db.snapshot())
        .unwrap();
    let out = d.file("out.fennec");
    let side = |s: &str| format!("{out}.{s}");
    let restored = fennec(&["restore", &archive, &out]);
    assert_eq!(
        restored.status.code(),
        Some(0),
        "{}",
        text(&restored.stderr)
    );
    let image = std::fs::read(&out).unwrap();
    let taken = format!(
        "{}: renamed to {out}, which was not there: the swap a cut left half done, finished \
         with its image, {} bytes read whole",
        side("saving"),
        image.len()
    );
    let rows = || text(&fennec(&[&out, "-c", "get notes select body"]).stdout);

    // A restore cut in its rename: finished by the shell's next open.
    std::fs::rename(&out, side("saving")).unwrap();
    let opened = fennec(&[&out, "-c", "get notes select body"]);
    assert_eq!(opened.status.code(), Some(0), "{}", text(&opened.stderr));
    assert_eq!(text(&opened.stderr), format!("{taken}\n"));
    assert!(text(&opened.stdout).contains("archived"));
    assert!(!Path::new(&side("saving")).exists());

    // Met by a restore without --force: the database there.
    std::fs::rename(&out, side("saving")).unwrap();
    let again = fennec(&["restore", &archive, &out]);
    let why = text(&again.stderr);
    assert_eq!(again.status.code(), Some(2), "{why}");
    assert!(
        why.starts_with(&taken) && why.contains("is there already"),
        "{why}"
    );
    assert!(rows().contains("archived"));

    // What an open refuses, refused in its words and kept.
    // What is beside the name, each side file's name and bytes, and what
    // the refusal says.
    type Case<'a> = (&'a str, Vec<(&'a str, Vec<u8>)>, &'a str);
    let cases: [Case; 2] = [
        (
            "a part",
            vec![("saving", image[..image.len() / 2].to_vec())],
            "does not read whole",
        ),
        (
            "two images",
            vec![("beside", image.clone()), ("compacting", image.clone())],
            "never two",
        ),
    ];
    for (what, left, words) in &cases {
        std::fs::remove_file(&out).unwrap();
        for (s, bytes) in left {
            std::fs::write(side(s), bytes).unwrap();
        }
        let restore = fennec(&["restore", &archive, &out]);
        let backup = fennec(&["backup", "http://127.0.0.1:9", &out, "--token", "t"]);
        for (how, o) in [("restore", &restore), ("backup", &backup)] {
            let why = text(&o.stderr);
            assert_eq!(o.status.code(), Some(2), "{what}, {how}: {why}");
            assert!(
                why.contains(words) && why.contains("--force"),
                "{what}, {how}: {why}"
            );
            for (s, _) in left {
                assert!(why.contains(&side(s)), "{what}, {how}: {why}");
            }
        }
        let open = fennec(&[&out, "-c", "collections"]);
        assert_eq!(
            open.status.code(),
            Some(1),
            "{what}: {}",
            text(&open.stderr)
        );
        for (s, bytes) in left {
            assert_eq!(&std::fs::read(side(s)).unwrap(), bytes, "{what}: .{s}");
        }
        assert!(!Path::new(&out).exists(), "{what}: a file made");

        let forced = fennec(&["restore", &archive, &out, "--force"]);
        assert_eq!(
            forced.status.code(),
            Some(0),
            "{what}: {}",
            text(&forced.stderr)
        );
        let opened = fennec(&[&out, "-c", "get notes select body"]);
        let said = text(&opened.stderr);
        assert!(text(&opened.stdout).contains("archived"), "{what}");
        for (s, _) in left.iter().filter(|(s, _)| *s != "saving") {
            assert!(
                said.contains(&format!("{}: removed", side(s))),
                "{what}: {said}"
            );
            assert!(!Path::new(&side(s)).exists(), "{what}: .{s}");
        }
    }

    // A restore cut before it was done -- as it wrote, or written and not
    // yet renamed to `.saving` -- leaves `.restoring`, which reads whole
    // long before it is done: refused by the shell's open and a server's
    // start, nothing made, in words that say to run the restore again --
    // and the restore run again, with no --force, writes it anew, where it
    // is all that is beside the name; beside a part of an image, which a
    // refusal keeps for a person, it is refused until given --force.
    // Written at `.saving`, the review's restore killed at 1.5 MB was
    // taken in as the database, "finished".
    let cut = std::fs::read(&out).unwrap();
    std::fs::rename(&out, side("restoring")).unwrap();
    let left = format!(
        "{} ({} bytes): a restore's file, cut before it was done",
        side("restoring"),
        cut.len()
    );
    let opened = fennec(&[&out, "-c", "collections"]);
    let why = text(&opened.stderr);
    assert_eq!(opened.status.code(), Some(1), "{why}");
    assert!(
        why.contains(&left) && why.contains("run the restore again"),
        "{why}"
    );
    if let Some(bin) = server_bin() {
        let started = Command::new(&bin)
            .args(["--file", &out, "--http", "127.0.0.1:0"])
            .arg("--exit-on-stdin-close")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let log = text(&started.stderr);
        assert!(!started.status.success(), "{log}");
        assert!(log.contains(&left), "{log}");
    }
    // Beside a part of an image the restore's file is not alone: refused.
    std::fs::write(side("beside"), &cut[..cut.len() / 2]).unwrap();
    let beside_a_part = fennec(&["restore", &archive, &out]);
    let why = text(&beside_a_part.stderr);
    assert_eq!(beside_a_part.status.code(), Some(2), "{why}");
    assert!(why.contains(&left) && why.contains("--force"), "{why}");
    assert_eq!(std::fs::read(side("restoring")).unwrap(), cut);
    assert_eq!(
        std::fs::read(side("beside")).unwrap(),
        &cut[..cut.len() / 2]
    );
    assert!(!Path::new(&out).exists(), "a file made beside a restore's");
    std::fs::remove_file(side("beside")).unwrap();
    // Alone, it is the restore's own to write anew, as the open said.
    let again = fennec(&["restore", &archive, &out]);
    let said = text(&again.stderr);
    assert_eq!(again.status.code(), Some(0), "{said}");
    // One line says it: said by the shell and by the archive both, the
    // archive's was in the words of a file a process left as it ended.
    let of_it: Vec<&str> = (said.lines())
        .filter(|l| l.contains(".restoring"))
        .collect();
    assert_eq!(
        of_it,
        [format!(
            "{}: a restore's file, cut before it was done ({} bytes): written anew",
            side("restoring"),
            cut.len()
        )],
        "{said}"
    );
    assert!(!Path::new(&side("restoring")).exists());
    assert!(rows().contains("archived"));
    // And `--force` writes over one too, whatever is beside it.
    std::fs::rename(&out, side("restoring")).unwrap();
    std::fs::write(side("beside"), &cut[..cut.len() / 2]).unwrap();
    let forced = fennec(&["restore", &archive, &out, "--force"]);
    assert_eq!(forced.status.code(), Some(0), "{}", text(&forced.stderr));
    assert!(!Path::new(&side("restoring")).exists());
    assert!(rows().contains("archived"));

    // A server's start finishes a restore cut in its rename too.
    let Some(bin) = server_bin() else {
        return;
    };
    std::fs::rename(&out, side("saving")).unwrap();
    let server = Server::start(&bin, &out);
    assert!(server.query("get notes select body").contains("archived"));
    let log = server.log.lock().unwrap().clone();
    assert!(log.contains(&taken), "{log}");
    server.stop();
}

/// `.save <file>` over a name a power cut left half swapped meets it as
/// the database's open does: a swap's image that reads whole is the
/// database there, finished and said, and written over as `.save` writes
/// over a file there; what the open refuses -- two images that read whole
/// -- refuses the `.save` in its words, every side file byte for byte, no
/// file made, and the open after refuses as before. Written by the name
/// alone, the save put its file there, and the next open removed both
/// images (#782's review).
#[test]
fn a_save_meets_a_name_a_cut_left_half_swapped() {
    let d = Dir::new("save-half");
    let x = d.file("x.fennec");
    let side = |s: &str| format!("{x}.{s}");
    // An image, as a swap renames one in: a `.save`'s snapshot.
    let made = piped(
        &[],
        &format!("create collection kept (n int)\nput kept {{n: 1}}\n.save {x}\n"),
    );
    assert!(
        text(&made.stdout).contains("written"),
        "{}",
        text(&made.stderr)
    );
    let image = std::fs::read(&x).unwrap();
    std::fs::rename(&x, side("compacting")).unwrap();
    std::fs::write(side("beside"), &image).unwrap();
    let save = format!("create collection saved (n int)\n.save {x}\n");

    let out = piped(&[], &save);
    let why = text(&out.stderr);
    assert!(
        why.contains("could not write it") && why.contains("never two"),
        "{why}"
    );
    for s in ["compacting", "beside"] {
        assert!(
            why.contains(&format!("{} ({} bytes): reads whole", side(s), image.len())),
            "{why}"
        );
        assert_eq!(std::fs::read(side(s)).unwrap(), image, ".{s}");
    }
    assert!(!Path::new(&x).exists(), "a file made");
    let open = fennec(&[&x, "-c", "collections"]);
    assert_eq!(open.status.code(), Some(1), "{}", text(&open.stderr));
    for s in ["compacting", "beside"] {
        assert_eq!(
            std::fs::read(side(s)).unwrap(),
            image,
            ".{s}, the open after"
        );
    }

    // One image: the database there, finished and said, then saved over.
    std::fs::remove_file(side("beside")).unwrap();
    let out = piped(&[], &save);
    let said = text(&out.stderr);
    assert!(
        said.contains(&format!(
            "{}: renamed to {x}, which was not there: the swap a cut left half done, \
             finished with its image, {} bytes read whole",
            side("compacting"),
            image.len()
        )),
        "{said}"
    );
    assert!(
        text(&out.stdout).contains(&format!("{x} written")),
        "{said}"
    );
    let open = fennec(&[&x, "-c", "collections"]);
    assert_eq!(open.status.code(), Some(0), "{}", text(&open.stderr));
    assert!(text(&open.stdout).contains("saved"), "the save there");
    assert_eq!(text(&open.stderr), "", "the open after");
}

/// A database a user named `<file>.saving`, its lock file beside it, refuses
/// a `.save` into `<file>` in the words it refuses a backup or a restore in,
/// exit 1: into a name with nothing at it, which leaves no lock file either,
/// over a file there, which stays as it was, and from the session that has
/// that database open. Up to 1.0.0-rc.1 each save removed it as its own, exit
/// 0. With no lock file beside it what is at the name is a cut save's, and
/// the save goes over it.
#[test]
fn a_save_refused_for_a_database_at_its_side_name_leaves_it() {
    let d = Dir::new("save-taken");
    let (x, side) = (d.file("x.fennec"), d.file("x.fennec.saving"));
    let made = fennec(&[&side, "-c", "create collection mine (n int)"]);
    assert_eq!(made.status.code(), Some(0), "{}", text(&made.stderr));
    let bytes = std::fs::read(&side).unwrap();
    let kept = format!("could not write it: {side}: kept: a lock file beside it");
    let save = format!("create collection saved (n int)\n.save {x}\n");
    let refused = |what: &str, args: &[&str], input: &str| {
        let before = listed(&d.0);
        let out = piped(args, input);
        let why = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{what}: {why}");
        assert!(why.contains(&kept), "{what}: {why}");
        assert_eq!(listed(&d.0), before, "{what}: something left");
        assert_eq!(std::fs::read(&side).unwrap(), bytes, "{what}");
    };
    refused("a new name", &[], &save);
    refused("its own session", &[&side], &format!(".save {x}\n"));
    std::fs::write(&x, b"a file there").unwrap();
    refused("a file there", &[], &save);
    assert_eq!(std::fs::read(&x).unwrap(), b"a file there");

    std::fs::remove_file(format!("{side}.lock")).unwrap();
    let out = piped(&[], &save);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(!Path::new(&side).exists());
    let open = fennec(&[&x, "-c", "collections"]);
    assert!(
        text(&open.stdout).contains("saved"),
        "{}",
        text(&open.stderr)
    );
}

/// What the program makes -- a database the shell opens, its lock, a
/// `.save`, a restore -- is its owner's alone under a umask of 022 and of
/// 000, set by `sh` for the program alone, and a file there keeps the mode
/// an operator gave it through a `.save` and a `restore --force` over it.
/// Up to 0.2.0 each took the umask's mode, and a replacement the umask's
/// in place of its own.
#[cfg(all(unix, feature = "backup"))]
#[test]
fn what_the_program_makes_is_its_owners_alone_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    fn mode(p: &str) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }
    fn chmod(p: &str, mode: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    for mask in ["022", "000"] {
        let d = Dir::new(&format!("modes-{mask}"));
        // `fennec <args>` under `mask`, `input` piped in.
        let under = |args: &[&str], input: &str| {
            let mut child = Command::new("/bin/sh")
                .args(["-c", "umask \"$0\" && exec \"$@\"", mask, BIN])
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
            // Its output once it exits, or killed past two minutes: one
            // that hangs fails the test with what it printed.
            let pid = child.id().to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(child.wait_with_output().unwrap()));
            let out = rx
                .recv_timeout(std::time::Duration::from_secs(120))
                .unwrap_or_else(|_| {
                    let _ = Command::new("kill").args(["-KILL", &pid]).status();
                    let out = rx.recv().unwrap();
                    panic!("{args:?} killed past two minutes: {}", text(&out.stderr))
                });
            assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        };
        let (p, saved) = (d.file("made.fennec"), d.file("saved.fennec"));
        under(
            &[&p],
            &format!("create collection notes (body text)\n.save {saved}\n"),
        );
        for (file, what) in [(&p, "a database"), (&saved, "a .save")] {
            assert_eq!(mode(file), 0o600, "{what} under umask {mask}");
            assert_eq!(mode(&format!("{file}.lock")), 0o600, "{what}'s lock");
        }
        chmod(&saved, 0o640);
        under(
            &[],
            &format!("create collection other (x int)\n.save {saved}\n"),
        );
        assert_eq!(mode(&saved), 0o640, "a .save over a file, umask {mask}");

        let archive = d.file("archive");
        let mut db = fennec_core::prelude::Database::new();
        db.execute(&fennec_ql::parse_one("create collection notes (body text)").unwrap())
            .unwrap();
        fennec_archive::archive::Archive::with_key(&archive, None)
            .unwrap()
            .add_image(db.change_seq(), &db.snapshot())
            .unwrap();
        let out = d.file("restored.fennec");
        under(&["restore", &archive, &out], "");
        assert_eq!(mode(&out), 0o600, "a restore under umask {mask}");
        chmod(&out, 0o640);
        under(&["restore", &archive, &out, "--force"], "");
        assert_eq!(mode(&out), 0o640, "a restore --force over a file");
    }
}
