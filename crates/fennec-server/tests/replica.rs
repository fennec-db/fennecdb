//! A primary and a replica as `fennec-server` processes: what a client sees
//! of each over HTTP, a primary killed outright, and the replica promoted.

// A stand-in for a 0.2.0 primary, which the router's tests ask too.
mod older;
#[path = "support.rs"]
mod support;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{count, start, tmp, try_start, Http, Server, SIGKILL, SIGTERM};

const TOKEN: &str = "repl-token";

/// One sample of the scrape, by its exact name.
fn metric(node: &Server, name: &str) -> Option<f64> {
    let a = node.http().ask("GET", "/_metrics", "");
    a.body
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
}

fn post(node: &Server, path: &str) -> (u16, String) {
    let a = node.http().with_token(TOKEN).ask("POST", path, "");
    (a.status, a.body)
}

/// What `/_replication/status` says the node is.
fn role(node: &Server) -> String {
    let a = node
        .http()
        .with_token(TOKEN)
        .ask("GET", "/_replication/status", "");
    assert_eq!(a.status, 200, "{}", a.body);
    support::column(&a.body, "role")[0].clone()
}

fn items(c: &mut Http) -> i64 {
    count(&c.run("get items count"))
}

/// Waits until `c` sees `n` items.
fn sees(c: &mut Http, n: i64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let got = c.query("get items count").ok().map(|b| count(&b));
        if got == Some(n) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the replica stayed at {got:?} of {n}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_replica_serves_reads_refuses_writes_and_takes_over_when_promoted() {
    let (pf, rf) = (
        tmp("replica", "primary.fennec"),
        tmp("replica", "replica.fennec"),
    );
    let (pf, rf) = (pf.to_str().unwrap(), rf.to_str().unwrap());
    let primary = start(&[
        "--file",
        pf,
        "--replication-token",
        TOKEN,
        "--sync",
        "always",
    ]);
    let mut p = primary.http();
    p.run("create collection items (name text, n int @hash)");
    for i in 0..50 {
        p.run(&format!("put items {{name: \"i{i}\", n: {i}}}"));
    }

    let upstream = format!("http://127.0.0.1:{}", primary.port);
    let replica = start(&[
        "--file",
        rf,
        "--replication-token",
        TOKEN,
        "--replica-of",
        &upstream,
        "--sync",
        "always",
    ]);
    let mut r = replica.http();
    sees(&mut r, 50);
    assert_eq!(
        support::column(&r.run("get items select name where n = 7"), "name"),
        ["i7"]
    );

    // What a client asks to tell the two apart, and what a write gets.
    assert_eq!(role(&primary), "primary");
    assert_eq!(role(&replica), "replica");
    let refused = r.query(r#"put items {name: "no"}"#).unwrap_err();
    assert_eq!(refused.0, 403, "{}", refused.1);

    // Every write the primary acknowledged under `--sync always` reached
    // its disk; killed outright, it takes nothing on with it that the
    // replica was sent and could not keep.
    for i in 50..60 {
        p.run(&format!("put items {{name: \"i{i}\", n: {i}}}"));
    }
    sees(&mut r, 60);
    // What a dashboard watches of the two: the primary feeding one replica,
    // the replica connected and caught up to the same sequence.
    assert_eq!(metric(&primary, "fennec_replicas"), Some(1.0));
    assert_eq!(metric(&replica, "fennec_replica_connected"), Some(1.0));
    let deadline = Instant::now() + Duration::from_secs(20);
    while metric(&replica, "fennec_replica_behind") != Some(0.0) {
        assert!(Instant::now() < deadline, "the replica stayed behind");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        metric(&replica, "fennec_change_sequence"),
        metric(&primary, "fennec_change_sequence")
    );
    // The primary's durable writes wait for the replica's stream, keeping
    // up, and the replica's disk holds what it applied: its `seq` applied,
    // its `durable` synced, under `--sync always` a message at a time.
    // Each polled: the replica can hold a write before the primary's stream
    // notes it sent it, and applies a message before it syncs it.
    let said = |node: &Server, field: &str| {
        let a = node
            .http()
            .with_token(TOKEN)
            .ask("GET", "/_replication/status", "");
        assert_eq!(a.status, 200, "{}", a.body);
        support::column(&a.body, field)
    };
    while said(&primary, "waited") != ["true"] {
        assert!(
            Instant::now() < deadline,
            "the primary's writes wait for no stream: {:?}",
            said(&primary, "waited")
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    while said(&replica, "durable") != said(&replica, "seq")[..1] {
        assert!(
            Instant::now() < deadline,
            "the replica's disk stayed behind"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(metric(&primary, "fennec_replication_sent_waits_timed_out_total").is_some());
    let _ = primary.signal(SIGKILL);

    let (status, body) = post(&replica, "/_replication/promote");
    assert_eq!(status, 200, "{body}");
    assert_eq!(role(&replica), "primary");
    r.run(r#"put items {name: "after", n: 60}"#);
    assert_eq!(items(&mut r), 61);

    // Promoted, the file is a primary's: it opens without flags.
    let _ = replica.signal(SIGTERM);
    let reopened = start(&["--file", rf]);
    assert_eq!(items(&mut reopened.http()), 61);
    let _ = reopened.signal(SIGTERM);
}

#[test]
fn a_replicas_file_opens_only_to_follow_or_to_be_promoted() {
    let (pf, rf) = (tmp("replica", "p2.fennec"), tmp("replica", "r2.fennec"));
    let (pf, rf) = (pf.to_str().unwrap(), rf.to_str().unwrap());
    let primary = start(&["--file", pf, "--replication-token", TOKEN, "--sync", "50"]);
    let mut p = primary.http();
    p.run("create collection items (name text)");
    p.run(r#"put items [{name: "a"}, {name: "b"}]"#);
    let upstream = format!("http://127.0.0.1:{}", primary.port);
    let replica = start(&[
        "--file",
        rf,
        "--replication-token",
        TOKEN,
        "--replica-of",
        &upstream,
    ]);
    sees(&mut replica.http(), 2);
    let _ = replica.signal(SIGTERM);

    // Opened as a plain file, it would take writes on the primary's history.
    let err = match try_start(&["--file", rf]) {
        Ok(_) => panic!("a replica's file opened as a plain one"),
        Err(log) => log,
    };
    assert!(err.contains("is a replica's file"), "{err}");

    // `--promote` opens it to writes.
    let promoted = start(&["--file", rf, "--promote"]);
    let mut c = promoted.http();
    c.run(r#"put items {name: "c"}"#);
    assert_eq!(items(&mut c), 3);
    let _ = promoted.signal(SIGTERM);
    let _ = primary.signal(SIGTERM);
}

#[test]
fn replication_refuses_what_it_cannot_do() {
    let path = tmp("replica", "refuse.fennec");
    for (args, says) in [
        (
            vec!["--replication-token", TOKEN, "--sync", "off"],
            "--sync off",
        ),
        (
            vec!["--replica-of", "http://127.0.0.1:1"],
            "--replication-token",
        ),
        (
            vec!["--replication-token", TOKEN, "--replica-of", "ftp://x:1"],
            "no http:// or https:// URL",
        ),
        (
            vec![
                "--replication-token",
                TOKEN,
                "--replica-of",
                "https://x:1/t/a",
            ],
            "not a path on one",
        ),
        (vec!["--tls-ca", "/nowhere/ca.pem"], "/nowhere/ca.pem"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_fennec-server"))
            .args(["--http", "127.0.0.1:0", "--file"])
            .arg(&path)
            .args(&args)
            .output()
            .unwrap();
        assert_ne!(out.status.code(), Some(0), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(says), "{args:?}: {err}");
    }
}

/// A server whose stderr is gone -- the pipe's reader exited, a log
/// collector restarted -- still stops on SIGTERM. `eprintln!` panics on a
/// closed stderr, and the thread that acts on the signal died printing
/// "shutting down", leaving the process up for good.
#[test]
fn a_server_with_no_stderr_still_stops() {
    use std::io::BufRead;
    let path = tmp("replica", "deaf.fennec");
    let mut child = support::own_group(&mut Command::new(env!("CARGO_BIN_EXE_fennec-server")))
        .args(["--http", "127.0.0.1:0", "--file"])
        .arg(&path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("could not start fennec-server");
    let mut err = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("listening on: http://") {
        line.clear();
        assert!(err.read_line(&mut line).unwrap() > 0, "it never listened");
    }
    // Nobody reads its stderr any more.
    drop(err);
    support::ask_to_stop(&mut child);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            return;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("still running 10 s after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The change `node` stands at, as `/_replication/status` says it.
fn seq_of(node: &Server) -> u64 {
    let a = node
        .http()
        .with_token(TOKEN)
        .ask("GET", "/_replication/status", "");
    number_after(&a.body, "\"seq\":").unwrap_or_else(|| panic!("no seq in {}", a.body))
}

fn number_after(text: &str, key: &str) -> Option<u64> {
    let at = text.find(key)? + key.len();
    text[at..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The last comparison with its primary `/_replication/status` shows: its
/// change and result.
fn compared(node: &Server) -> Option<(u64, String)> {
    let a = node
        .http()
        .with_token(TOKEN)
        .ask("GET", "/_replication/status", "");
    let at = a.body.find("\"compared\":{")?;
    let part = &a.body[at..];
    let result = part.split("\"result\":\"").nth(1)?.split('"').next()?;
    Some((number_after(part, "\"seq\":")?, result.to_string()))
}

/// Waits for `replica` to stand where `primary` does, the change it waited
/// for.
fn caught_up(replica: &Server, primary: &Server) -> u64 {
    let want = seq_of(primary);
    let deadline = Instant::now() + Duration::from_secs(30);
    while seq_of(replica) != want {
        assert!(
            Instant::now() < deadline,
            "the replica stayed behind {want}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    want
}

/// Waits for a comparison at `seq` to end: its result.
fn compared_at(replica: &Server, seq: u64) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some((s, r)) = compared(replica) {
            if s == seq {
                return r;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no comparison at {seq}: {:?}\n{}",
            compared(replica),
            replica.log.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn replica_of(file: &str, primary: &Server, compare: &str) -> Server {
    let upstream = format!("http://127.0.0.1:{}", primary.port);
    start(&[
        "--file",
        file,
        "--replication-token",
        TOKEN,
        "--replica-of",
        &upstream,
        "--replica-compare",
        compare,
    ])
}

/// A replica seeded by an image, then fed its primary's writes -- the rows
/// written in descending order, set, deleted, a field added -- and its
/// primary compacted: the two compare equal at one change, a comparison a
/// second, none counted as a difference. With the answer's lineage read as
/// another's, every comparison is passed over and none ends at the change.
#[test]
fn a_replica_compares_equal_with_its_primary_compacted_or_not() {
    let (pf, rf) = (tmp("compare-eq", "p.fennec"), tmp("compare-eq", "r.fennec"));
    let (pf, rf) = (pf.to_str().unwrap(), rf.to_str().unwrap());
    let primary = start(&["--file", pf, "--replication-token", TOKEN]);
    let mut p = primary.http();
    p.run("create collection notes (title text, n int, gone text)");
    for i in (1..=40).rev() {
        p.run(&format!(
            r#"put notes {{id: {i}, title: "t{i}", n: {i}, gone: "g{i}"}}"#
        ));
    }
    let replica = replica_of(rf, &primary, "1");
    caught_up(&replica, &primary);
    p.run(r#"set notes {title: "set"} where n < 5"#);
    p.run("del notes where n > 35");
    p.run("alter collection notes drop field gone");
    p.run("alter collection notes add field more int");
    for i in [44, 41, 43, 42] {
        p.run(&format!(
            r#"put notes {{id: {i}, title: "t{i}", more: {i}}}"#
        ));
    }
    p.run("compact");
    let at = caught_up(&replica, &primary);
    assert_eq!(compared_at(&replica, at), "equal");
    assert!(metric(&replica, "fennec_replica_comparisons_total").unwrap() >= 1.0);
    assert_eq!(
        metric(&replica, "fennec_replica_comparisons_mismatched_total"),
        Some(0.0)
    );
    assert!(!replica.log.lock().unwrap().contains("differs"));
}

/// A replica's copy changed underneath it after it applied its primary's
/// writes -- one row's document altered in its file while it was down,
/// the file's sums made again -- stands at its primary's change holding
/// another row: the comparison says so in an error line naming both
/// digests, the change and the collection, counts it and shows it in the
/// status, and the replica follows on, nothing repaired.
#[test]
fn a_replica_whose_copy_changed_underneath_says_so_and_follows_on() {
    let (pf, rf) = (tmp("compare-ne", "p.fennec"), tmp("compare-ne", "r.fennec"));
    let (pf, rf) = (pf.to_str().unwrap(), rf.to_str().unwrap());
    let primary = start(&["--file", pf, "--replication-token", TOKEN]);
    let mut p = primary.http();
    p.run("create collection notes (title text)");
    for i in 1..=5 {
        let title = if i == 3 {
            "marker-aaaa".to_string()
        } else {
            format!("t{i}")
        };
        p.run(&format!(r#"put notes {{title: "{title}"}}"#));
    }
    let replica = replica_of(rf, &primary, "0");
    let at = caught_up(&replica, &primary);
    let (code, log) = replica.terminate();
    assert_eq!(code, 0, "{log}");

    let mut bytes = std::fs::read(rf).unwrap();
    let mut changed = 0;
    let at_marker = |b: &[u8]| b.windows(11).position(|w| w == b"marker-aaaa");
    while let Some(i) = at_marker(&bytes) {
        bytes[i + 7..i + 11].copy_from_slice(b"bbbb");
        changed += 1;
    }
    assert!(changed > 0, "no marker in the replica's file");
    fennec_core::engine::resum_all(&mut bytes);
    std::fs::write(rf, &bytes).unwrap();

    let replica = replica_of(rf, &primary, "1");
    assert!(
        replica.logged(
            "error: this replica differs from its primary",
            Duration::from_secs(60)
        ),
        "{}",
        replica.log.lock().unwrap()
    );
    let line = replica
        .log
        .lock()
        .unwrap()
        .lines()
        .find(|l| l.contains("error: this replica differs"))
        .unwrap()
        .to_string();
    assert!(line.contains(&format!("at change {at}:")), "{line}");
    assert!(line.contains("the primary holds 5 rows, digest "), "{line}");
    assert!(line.contains("this replica 5 rows, digest "), "{line}");
    assert!(line.contains("\"notes\": 5 rows, digest "), "{line}");
    assert!(line.contains(" there, 5 rows, digest "), "{line}");
    assert_eq!(compared_at(&replica, at), "differs");
    assert!(metric(&replica, "fennec_replica_comparisons_mismatched_total").unwrap() >= 1.0);

    p.run(r#"put notes {title: "after"}"#);
    caught_up(&replica, &primary);
}

/// `--replica-compare 0` asks its primary nothing, while a replica beside
/// it started after it asks within its second; a primary answering 404 is
/// said once, and the replica goes on, answering.
#[test]
fn a_replica_told_0_asks_nothing_and_an_older_primary_is_said_once() {
    let (port, asked) = older::primary();
    let upstream = format!("http://127.0.0.1:{port}");
    let (off, on) = (
        tmp("compare-old", "off.fennec"),
        tmp("compare-old", "on.fennec"),
    );
    let replica = |file: &std::path::Path, token: &str, every: &str| {
        start(&[
            "--file",
            file.to_str().unwrap(),
            "--replication-token",
            token,
            "--replica-of",
            &upstream,
            "--replica-compare",
            every,
        ])
    };
    let quiet = replica(&off, "token-of-the-replica-told-0", "0");
    let asking = replica(&on, "token-of-the-replica-told-1", "1");
    assert!(
        asking.logged("answers no digest (404", Duration::from_secs(60)),
        "{}",
        asking.log.lock().unwrap()
    );
    assert_eq!(
        *asked.lock().unwrap(),
        ["token-of-the-replica-told-1"],
        "asked by the replica told 0, or twice"
    );
    let a = asking.http().with_token("token-of-the-replica-told-1").ask(
        "GET",
        "/_replication/status",
        "",
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert!(a.body.contains(r#""result":"unanswered""#), "{}", a.body);
    assert_eq!(quiet.http().ask("GET", "/_health", "").status, 200);
    assert_eq!(
        asking
            .log
            .lock()
            .unwrap()
            .matches("answers no digest")
            .count(),
        1
    );
}

/// The images `node` says it took, as `/_replication/status` says it.
fn images_of(node: &Server) -> u64 {
    let a = node
        .http()
        .with_token(TOKEN)
        .ask("GET", "/_replication/status", "");
    number_after(&a.body, "\"images\":").unwrap_or_else(|| panic!("no images in {}", a.body))
}

/// A primary whose file holds an `@hnsw` graph, stopped cleanly and started
/// again, sends a replica behind the stop the writes it lacks as records,
/// as a primary holding no graph does. Its stop appends the graph to the
/// file (`keep_graphs`); it rewrote the file as a checkpoint's image, which
/// took those records out of it, and the replica took a whole image though
/// every write had its time. The primary opened again links nothing: the
/// graph is restored from its record. Where a file keeps no times --
/// Windows, 32-bit -- the replica takes its image as after any restart.
#[test]
fn a_replica_behind_a_primary_stopped_holding_a_graph_is_sent_its_writes() {
    let (pf, rf) = (tmp("graph-stop", "p.fennec"), tmp("graph-stop", "r.fennec"));
    let (pf, rf) = (pf.to_str().unwrap(), rf.to_str().unwrap());
    let args = [
        "--file",
        pf,
        "--replication-token",
        TOKEN,
        "--sync",
        "always",
    ];
    let put = |c: &mut Http, i: i64| {
        c.run(&format!(
            "put items {{v: [{i}, 1, 0.5, {}], n: {i}}}",
            i % 3
        ));
    };
    let primary = start(&args);
    let mut p = primary.http();
    p.run("create collection items (v vector<4> @hnsw(cosine), n int)");
    for i in 0..20 {
        put(&mut p, i);
    }
    let replica = replica_of(rf, &primary, "0");
    caught_up(&replica, &primary);
    let (code, log) = replica.terminate();
    assert_eq!(code, 0, "{log}");
    for i in 20..25 {
        put(&mut p, i);
    }
    drop(p);
    let (code, log) = primary.terminate();
    assert_eq!(code, 0, "{log}");
    assert!(
        log.contains("checkpoint written: 1 HNSW graph(s) appended to the file"),
        "{log}"
    );

    let primary = start(&args);
    let replica = replica_of(rf, &primary, "0");
    assert_eq!(caught_up(&replica, &primary), 26);
    // Where the file keeps its records' times (64-bit Unix): Windows and
    // 32-bit builds keep none, and send a replica behind any restart an
    // image, a graph in the file or not.
    let images = match cfg!(all(unix, target_pointer_width = "64")) {
        true => 0,
        false => 1,
    };
    assert_eq!(
        images_of(&replica),
        images,
        "{}",
        replica.log.lock().unwrap()
    );
    let mut r = replica.http();
    sees(&mut r, 25);
    let log = primary.log.lock().unwrap().clone();
    assert!(!log.contains("vectors into the graph"), "{log}");
}
