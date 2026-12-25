//! A start that fails: what it leaves behind.
//!
//! A server is restarted by its supervisor as often as its start fails
//! (`Restart=on-failure`), so a failed start must leave the files as it
//! found them. A port that cannot be had is found before anything runs
//! beside the database -- no graph linked, no follower, no mirror -- and
//! the process exits there, with nothing to sync and no checkpoint to
//! rewrite a file of vectors with.

use crate::api_dump::{self, Scratch};
use crate::support::{command, count, documents, ended, start, tmp, Http};
use std::path::Path;
use std::time::Duration;

/// Long enough for a loaded machine; the exit is waited for, not slept
/// through.
const EXIT: Duration = Duration::from_secs(30);

/// A thousand vectors with a graph, written by a server over `args` (a
/// file, or a node whose tenant `acme` they go into) and checkpointed by
/// its SIGTERM.
fn vectors(args: &[&str], node: bool) {
    let server = start(args);
    let prefix = if node { "/t/acme" } else { "" };
    if node {
        let made = server
            .http()
            .with_token("admin")
            .ask("PUT", "/_admin/tenants/acme", "");
        assert_eq!(made.status, 201, "{}", made.body);
    }
    let mut c = server.http();
    let run = |c: &mut Http, q: &str| {
        c.query_at(prefix, q)
            .unwrap_or_else(|e| panic!("{q}: {e:?}"))
    };
    run(&mut c, "create collection v (e vector<8> @hnsw)");
    for block in 0..4 {
        let rows: Vec<String> = (0..250)
            .map(|i| {
                let x = (block * 250 + i) as f32;
                let e: Vec<String> = (0..8).map(|k| (x + k as f32).sin().to_string()).collect();
                format!("{{e: [{}]}}", e.join(", "))
            })
            .collect();
        run(&mut c, &format!("put v [{}]", rows.join(", ")));
    }
    let (code, log) = server.terminate();
    assert_eq!(code, 0, "{log}");
}

/// A file's identity -- its inode, on Windows its volume's serial and its
/// index there -- and bytes: a rewrite renames a new file into the name.
fn as_it_is(path: &std::path::Path) -> (u128, Vec<u8>) {
    (identity(path), std::fs::read(path).unwrap())
}

#[cfg(unix)]
fn identity(path: &std::path::Path) -> u128 {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).unwrap();
    (u128::from(m.dev()) << 64) | u128::from(m.ino())
}

/// `GetFileInformationByHandle`'s: std's own reading of it
/// (`MetadataExt::file_index`) is not stable. A file's creation time would
/// not do: NTFS gives a name made again within 15 s the time of the file
/// that had it (tunneling), as a rename over the file does.
#[cfg(windows)]
fn identity(path: &std::path::Path) -> u128 {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        attributes: u32,
        // Three `FILETIME`s, each two `DWORD`s: aligned to 4, not 8.
        times: [u32; 6],
        serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut Info) -> i32;
    }
    let f = std::fs::File::open(path).unwrap();
    let mut info = Info::default();
    // SAFETY: an open file's handle, and room for the answer.
    let read = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) };
    assert_ne!(read, 0, "{}", std::io::Error::last_os_error());
    (u128::from(info.serial) << 64)
        | (u128::from(info.index_high) << 32)
        | u128::from(info.index_low)
}

/// A port this test holds, so a server asked to listen there cannot.
fn held_port() -> (std::net::TcpListener, String) {
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap().to_string();
    (held, addr)
}

/// A server that cannot have its port exits 1 at once, its lock let go,
/// and its file of vectors as it was, to the inode and the byte.
#[test]
fn a_server_that_cannot_listen_leaves_its_file_as_it_was() {
    let path = tmp("start", "unlistened.fennec");
    let p = path.to_str().unwrap();
    vectors(&["--file", p], false);
    let before = as_it_is(&path);

    let (_held, addr) = held_port();
    let (code, log) = ended(command(&["--file", p, "--http", &addr]), EXIT);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("could not open the HTTP endpoint"), "{log}");
    assert!(!log.contains("checkpoint"), "{log}");
    assert!(as_it_is(&path) == before, "the file changed\n{log}");
    // Its lock is free: a server opens the file and serves it.
    let again = start(&["--file", p]);
    assert!(again.http().run("get v count").contains("1000"));
    drop(again);
    assert_eq!(documents(&path, "v"), 1000);
}

/// The ports come before the history is settled: a file's first start as
/// a primary, which gives it a history of its own and syncs it, writes
/// nothing when its port cannot be had.
#[test]
fn a_first_replicated_start_that_cannot_listen_settles_no_history() {
    let path = tmp("start", "unlistened-primary.fennec");
    let p = path.to_str().unwrap();
    vectors(&["--file", p], false);
    let before = as_it_is(&path);

    let (_held, addr) = held_port();
    let args = ["--file", p, "--replication-token", "r", "--http", &addr];
    let (code, log) = ended(command(&args), EXIT);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("could not open the HTTP endpoint"), "{log}");
    assert!(as_it_is(&path) == before, "the file changed\n{log}");
}

/// A standby node that cannot have its port opens none of its tenants,
/// which every standby opens to follow them: their files stay as they were.
#[test]
fn a_standby_that_cannot_listen_opens_no_tenant() {
    let dir = tmp("start", "unlistened-node");
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    let node = [
        "--dir",
        d,
        "--admin-token",
        "admin",
        "--replication-token",
        "r",
    ];
    vectors(&node, true);
    let tenant = dir.join("acme.fennec");
    let before = as_it_is(&tenant);

    let (_held, addr) = held_port();
    let mut args = node.to_vec();
    args.extend(["--replica-of", "http://127.0.0.1:1", "--http", &addr]);
    let (code, log) = ended(command(&args), EXIT);
    assert_eq!(code, 2, "{log}");
    assert!(log.contains("could not open the HTTP endpoint"), "{log}");
    assert!(
        as_it_is(&tenant) == before,
        "the tenant's file changed\n{log}"
    );
}

/// A server that stops on a failure once it served writes no checkpoint:
/// `--follow` to a PostgreSQL that drops it serves first, then its mirror
/// fails, at every try a supervisor makes -- and each rewrote the whole
/// file while it checkpointed. The "PostgreSQL" is a listener this test
/// holds, which drops the mirror's connection only once the server says it
/// listens: the failure comes after the server served, every run.
#[test]
fn a_server_that_stops_on_a_failure_writes_no_checkpoint() {
    let path = tmp("start", "dropped-source.fennec");
    let p = path.to_str().unwrap();
    vectors(&["--file", p], false);
    let before = as_it_is(&path);

    let source = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("postgres://fennec@{}/none", source.local_addr().unwrap());
    let mut server = start(&["--file", p, "--follow", &url, "--follow-table", "t"]);
    // `start` returned on the `listening on` line; the mirror connects, if
    // it has not yet, and waits for an answer it never gets until this
    // drops it. The shutdown that follows runs on the thread that marked
    // the server serving, after the mark.
    source.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + EXIT;
    let mirror = loop {
        match source.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the mirror never came"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    };
    drop(mirror);
    let (code, log) = server.exited(EXIT).expect("the server went on");
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("the mirror of t stopped"), "{log}");
    assert!(
        log.contains("no checkpoint: the server stops on a failure"),
        "{log}"
    );
    assert!(
        as_it_is(&path).0 == before.0,
        "the file was rewritten\n{log}"
    );
    assert_eq!(documents(&path, "v"), 1000);
}

/// An endpoint on an open network with no token is refused with the flags,
/// exit 2, before the file is even made.
#[test]
fn an_open_endpoint_without_a_token_is_refused_before_the_open() {
    let path = tmp("start", "exposed.fennec");
    let p = path.to_str().unwrap();
    let (code, log) = ended(command(&["--file", p, "--http", "0.0.0.0:0"]), EXIT);
    assert_eq!(code, 2, "{log}");
    assert!(log.contains("not a loopback address"), "{log}");
    assert!(!path.exists(), "the file was opened");
}

/// What the server says of `args`, which it refuses (2) with nothing made:
/// run in an empty directory, `tag`'s, on a port of its own where it would
/// serve them after all.
fn refused(tag: &str, args: &[&str]) -> String {
    let dir = Scratch::new(tmp("start", tag));
    let args = [&["--http", "127.0.0.1:0"], args].concat();
    let exe = Path::new(env!("CARGO_BIN_EXE_fennec-server"));
    let (code, said) = api_dump::run_clean(exe, &args, &dir.0);
    assert_eq!(code, 2, "{args:?}: {said}");
    api_dump::touched_nothing(&args, &dir.0, &said);
    said
}

/// A flag that holds one thing is refused a second time, with why: the first
/// given was dropped in silence, and with it a policy's rules, a hook, a
/// key, a CA, the archive somebody counted on, the line to start from, an
/// origin -- of two logs the second, which stayed empty. The later of any
/// other flag stands for the one before: the deploy kit's units put a
/// deployment's flags after theirs, and examples/collab gives a node another
/// `--idempotency-ttl`.
#[test]
fn a_flag_that_holds_one_thing_is_refused_a_second_time() {
    for (flag, why) in [
        ("--policy", "one file holds every rule"),
        ("--hooks", "one file holds every hook"),
        ("--jwt-keys", "one file holds every key, in its `keys` list"),
        (
            "--archive-to",
            "a server archives into one place, a directory or a bucket",
        ),
        ("--restore-from", "a server starts from one line"),
        ("--audit", "one file takes the log"),
        ("--http-cors", "it takes one origin, or * for every one"),
        ("--studio-connect", "it takes one origin"),
        ("--tls-ca", "one file holds every CA"),
    ] {
        let args = [
            "--file", "x.fennec", flag, "one", "--sync", "1", flag, "two",
        ];
        let said = refused("twice", &args);
        assert!(
            said.contains(&format!("{flag} a second time: {why}")),
            "{said}"
        );
    }
    let path = tmp("start", "later.fennec");
    let p = path.to_str().unwrap();
    let server = start(&["--file", p, "--sync", "250", "--sync", "always"]);
    let log = server.log.lock().unwrap().clone();
    assert!(log.contains(&format!("{p}  [sync=every write]")), "{log}");
}

/// `--dir "$DATA"` with DATA unset: the tenants' files went into the
/// directory the server was started in, off the volume meant for them.
#[test]
fn an_empty_dir_is_refused() {
    let said = refused("no-dir", &["--dir", "", "--admin-token", "adm"]);
    assert!(
        said.contains("--dir is empty: give the directory"),
        "{said}"
    );
}

/// A file, an address or a table that is none is refused with the line.
/// Empty, as `--file "$DATA"` is with DATA unset, or an address with no
/// port, each was refused after something was made, `.lock` or the database,
/// and the start ended 1, as one whose port another holds; and SQLite's
/// `:memory:` was a file so named, the last run's rows in it. A file so named
/// by its path is one still.
#[test]
fn a_file_or_an_address_that_is_none_is_refused() {
    let address = ": give <host>:<port>, as 127.0.0.1:8080";
    for (flag, value, whys) in [
        ("--file", "", ["is empty -- a variable given it unset?", ""]),
        ("--http", "", ["is empty -- a variable given it unset?", ""]),
        ("--metrics", "", ["is empty -- a variable given it", ""]),
        ("--http", "localhost", ["localhost: ", address]),
        ("--http", "127.0.0.1:http", ["127.0.0.1:http: ", address]),
        ("--metrics", "9090", ["9090: ", address]),
        (
            "--follow-table",
            "",
            ["is empty -- a variable given it", ""],
        ),
        ("--follow-into", "", ["is empty -- a variable given it", ""]),
        ("--follow-slot", "", ["is empty -- a variable given it", ""]),
        ("--follow-publication", "", ["is empty -- a variable", ""]),
        (
            "--file",
            ":memory:",
            [
                ":memory: would be a file of that name: ",
                "leave --file out for a database in memory",
            ],
        ),
    ] {
        let said = refused("no-name", &["--file", "x.fennec", flag, value]);
        assert!(
            said.contains(&format!("{flag} {}", whys[0])) && said.contains(whys[1]),
            "{flag} {value:?}: {said}"
        );
    }
    // Windows has no file named with a colon.
    #[cfg(unix)]
    {
        let path = tmp("start", ":memory:");
        let server = start(&["--file", path.to_str().unwrap()]);
        server.http().run("create collection t (n int)");
        assert!(path.exists());
    }
}

/// What the whole line says wrong is refused before the file it has a start
/// make: the audit log was made for each of these, whose refusals came after
/// it -- and for a variable that is not text (`tokens.rs`). A log that
/// cannot be opened is refused before the exporter's thread starts.
#[test]
fn a_refused_line_makes_no_audit_log() {
    let file = ["--file", "x.fennec"];
    let node = ["--dir", "node"];
    for (store, more, why) in [
        (file, &["--lease"][..], "--lease is a tenant node's"),
        (file, &["--tenant-max-rows", "3"], "quotas hold a node's"),
        (file, &["--dir", "node"], "--dir and --file are exclusive"),
        (file, &["--follow-table", "t"], "belong to --follow"),
        (file, &["--archive-keep", "7d"], "belongs to --archive-to"),
        (
            file,
            &["--studio-connect", "https://a.example"],
            "add --studio",
        ),
        (
            file,
            &["--mcp-write", "--http-read-only"],
            "takes no writes",
        ),
        (
            file,
            &["--replica-of", "http://127.0.0.1:1"],
            "--replica-of needs --replication-token",
        ),
        (file, &["--http", "0.0.0.0:0"], "not a loopback address"),
        (file, &["--http", "localhost"], "give <host>:<port>"),
        (node, &["--promote"], "a tenant is promoted one at a time"),
        (node, &["--metrics", "127.0.0.1:0"], "serves /_metrics"),
        (node, &["--hooks", "hooks.txt"], "--hooks takes a file's"),
    ] {
        let said = refused(
            "no-log",
            &[&["--audit", "audit.log"], &store[..], more].concat(),
        );
        assert!(said.contains(why), "{more:?}: {said}");
    }
    let dir = Scratch::new(tmp("start", "no-exporter"));
    let args = [
        "--file",
        "x.fennec",
        "--audit",
        "missing/audit.log",
        "--otlp-endpoint",
        "http://127.0.0.1:1",
    ];
    let exe = Path::new(env!("CARGO_BIN_EXE_fennec-server"));
    let (code, said) = api_dump::run_clean(exe, &args, &dir.0);
    assert_eq!(code, 2, "{said}");
    assert!(
        said.contains("could not open missing/audit.log: "),
        "{said}"
    );
    assert!(!said.contains("tracing:"), "{said}");
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "{said}");
}

/// `--sync` promises writes on disk. 0 ms reads as no delay, and was the
/// 200 ms a syncer waits with no interval; and with no file there is
/// nothing to sync: `docker run <image> --http ... --sync always`, whose
/// arguments stand in place of the image's own, left its `--file` out and
/// served a database that was gone at the stop. `--sync off` promises
/// nothing, and is taken over one.
#[test]
fn a_sync_that_keeps_nothing_is_refused() {
    let said = refused("sync", &["--file", "x.fennec", "--sync", "0"]);
    assert!(
        said.contains("--sync expects off | always | <ms>, 1 at least, got `0`: `always`"),
        "{said}"
    );
    // And before the audit log the line names is made.
    for policy in ["always", "1"] {
        let said = refused("sync", &["--sync", policy, "--audit", "audit.log"]);
        assert!(
            said.contains("--sync puts writes on disk, and with neither --file nor --dir"),
            "--sync {policy}: {said}"
        );
    }
    let off = start(&["--sync", "off"]);
    off.http().run("create collection t (n int)");

    let path = tmp("start", "every-ms.fennec");
    let p = path.to_str().unwrap();
    let server = start(&["--file", p, "--sync", "1"]);
    let log = server.log.lock().unwrap().clone();
    assert!(log.contains(&format!("{p}  [sync=1 ms]")), "{log}");
}

/// A number is read as it is written, or refused naming its range: read as
/// another, a ceiling of 16 EiB was one of 1 MiB, 50 000 rows were 10 000,
/// and a key kept past an `i64` of milliseconds was kept for no time, as
/// one kept for 0 s was -- each sending of its write wrote again. A
/// duration ending in a letter of two bytes was a panic (101).
#[test]
fn a_number_past_its_range_is_refused_naming_the_range() {
    let most = usize::MAX >> 20;
    let mib = format!("expects MiB, {most} at most, got `{}`", most + 1);
    let past = (most + 1).to_string();
    for (flag, value, why) in [
        (
            "--idempotency-ttl",
            "0",
            "expects seconds, 1 to 9223372036854775, got `0`: a key kept for no time makes no \
             write once",
        ),
        (
            "--idempotency-ttl",
            "9223372036854776",
            "expects seconds, 1 to 9223372036854775, got `9223372036854776`",
        ),
        ("--max-memory", &past, &mib),
        ("--replication-buffer", &past, &mib),
        ("--mcp-max-rows", "0", "expects rows, 1 to 10000, got `0`"),
        (
            "--mcp-max-rows",
            "10001",
            "expects rows, 1 to 10000, got `10001`",
        ),
        (
            "--archive-keep",
            "7ü",
            "expects a duration like 24h or 7d, 36500d at most, got `7ü`",
        ),
    ] {
        let said = refused("range", &["--file", "x.fennec", flag, value]);
        assert!(said.contains(&format!("{flag} {why}")), "{said}");
    }

    // The most of each is taken, and a key kept that long makes its write
    // once.
    let path = tmp("start", "most.fennec");
    let most = most.to_string();
    let server = start(&[
        "--file",
        path.to_str().unwrap(),
        "--idempotency-ttl",
        "9223372036854775",
        "--max-memory",
        &most,
        "--mcp-max-rows",
        "10000",
    ]);
    let mut c = server.http();
    c.run("create collection t (n int)");
    for _ in 0..2 {
        let put = c.ask_with(
            "POST",
            "/query",
            r#"{"query": "put t {n: 1}"}"#,
            &[("Idempotency-Key", "one")],
        );
        assert_eq!(put.status, 200, "{}", put.body);
    }
    assert_eq!(count(&c.run("get t count")), 1, "written again");
}

/// An argument that is not text ended the process in a panic (101): it is
/// refused with the line by the flag it follows, and nothing of it is said,
/// since it may be a secret. macOS keeps no file named so, and passes one on
/// a command line all the same.
#[cfg(unix)]
#[test]
fn an_argument_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let dir = Scratch::new(tmp("start", "no-text"));
    for (flag, given) in [
        ("--file", &b"hunter\xe9.fennec"[..]),
        ("--jwt-secret", b"\xffhunter2"),
    ] {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_fennec-server"));
        cmd.args(["--http", "127.0.0.1:0", flag])
            .arg(std::ffi::OsStr::from_bytes(given))
            .current_dir(&dir.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let (code, said) = ended(cmd.spawn().unwrap(), EXIT);
        assert_eq!(code, 2, "{said}");
        assert!(
            said.contains(&format!("the argument after {flag} is not text (UTF-8): ")),
            "{said}"
        );
        assert!(!said.contains("hunter"), "{said}");
        api_dump::touched_nothing(&[flag], &dir.0, &said);
    }
}
