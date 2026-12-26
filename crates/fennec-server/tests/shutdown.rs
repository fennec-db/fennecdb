//! The shutdown path and the syncer -- against a real process.
//!
//! These behaviours cannot be exercised *inside* the process: shutdown ends
//! in `process::exit` and the shutdown flag belongs to the whole process.
//! So the test runs the `fennec-server` binary, sends SIGTERM and inspects
//! the file left behind -- exactly what `docker stop` does.

use crate::support::{documents, json_string, start, tmp, SIGKILL};
#[cfg(unix)]
use crate::support::{try_listen, without_tokens, Server};
use std::time::{Duration, Instant};

/// `--sync off`: nothing reaches the disk except on shutdown. So every row
/// found in the file went through the shutdown path -- a write lost between
/// `sync` and `exit` shows up as missing here.
#[test]
fn sigterm_flushes_pending_writes() {
    let path = tmp("shutdown", "drain.fennec");
    let server = start(&["--file", path.to_str().unwrap(), "--sync", "off"]);

    let mut c = server.http();
    c.run("create collection t (name text)");
    c.run(r#"put t {name: "one"}"#);
    c.run(r#"put t {name: "two"}"#);

    let before = std::fs::metadata(&path).unwrap().len();
    let (code, log) = server.terminate();

    assert_eq!(code, 0, "expected a clean exit\n{log}");
    assert!(
        log.contains("shutting down"),
        "the shutdown hook did not run\n{log}"
    );
    let after = std::fs::metadata(&path).unwrap().len();
    assert!(
        after > before,
        "writes did not reach the disk on shutdown ({before} -> {after} bytes)"
    );
    assert_eq!(documents(&path, "t"), 2, "a write was lost");
}

/// A server with no file has nowhere to push its writes, and says so as it
/// stops: `writes were pushed to disk` told its operator of a file there
/// never was. Nor does its first line name a sync.
#[test]
fn a_server_in_memory_says_its_writes_go_with_it() {
    let server = start(&[]);
    server.http().run("create collection t (name text)");
    let (code, log) = server.terminate();
    assert_eq!(code, 0, "{log}");
    assert!(
        log.contains("shutting down: the database was in memory, and its writes go with it"),
        "{log}"
    );
    assert!(!log.contains("pushed to disk"), "{log}");
    let first = format!("fennec-server {}: in memory\n", env!("CARGO_PKG_VERSION"));
    assert!(log.contains(&first), "{log}");
}

/// A server whose files may each grow by a few KiB, a write past them
/// failing as a full disk's does.
#[cfg(unix)]
fn start_limited(args: &[&str]) -> Server {
    let mut sh = std::process::Command::new("sh");
    // Blocks of 512 bytes or 1 KiB, by the shell; the signal a write past
    // the limit raises is ignored, which leaves the error.
    let limited = "trap '' XFSZ; ulimit -f 16; exec \"$0\" \"$@\"";
    sh.args(["-c", limited, env!("CARGO_BIN_EXE_fennec-server")])
        .args(["--http", "127.0.0.1:0"])
        .args(args);
    try_listen(without_tokens(&mut sh)).unwrap()
}

/// A last sync that fails says the writes are not on disk, and ends the
/// server with a failure's code: `writes were pushed to disk` stood under
/// its error, and a supervisor read a clean stop. One write waits in its
/// buffer for the stop.
#[cfg(unix)]
#[test]
fn a_failed_last_sync_is_not_said_to_have_pushed_the_writes() {
    let path = tmp("shutdown", "full.fennec");
    let server = start_limited(&["--sync", "off", "--file", path.to_str().unwrap()]);
    let mut c = server.http();
    c.run("create collection t (body text)");
    c.run(&format!("put t {{body: \"{}\"}}", "x".repeat(40 << 10)));
    let (code, log) = server.terminate();
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("sync error: "), "{log}");
    assert!(
        log.contains("shutting down: the last writes are not on disk"),
        "{log}"
    );
    assert!(!log.contains("pushed to disk"), "{log}");
}

/// So does one an earlier sync failed, nothing waiting in its buffer: the
/// write it could not make was refused, and none was made after it.
#[cfg(unix)]
#[test]
fn a_stop_after_a_storage_error_is_no_clean_one() {
    let path = tmp("shutdown", "failed.fennec");
    let server = start_limited(&["--sync", "always", "--file", path.to_str().unwrap()]);
    let mut c = server.http();
    c.run("create collection t (body text)");
    let (status, why) = c
        .query(&format!("put t {{body: \"{}\"}}", "x".repeat(40 << 10)))
        .unwrap_err();
    assert_eq!(status, 500, "{why}");
    let (code, log) = server.terminate();
    assert_eq!(code, 1, "{log}");
    let said = "shutting down: the last writes are not on disk";
    assert!(log.contains(said), "{log}");
}

/// A node says how many of its tenants' last syncs failed, and exits as a
/// file's server does: `2 open tenant(s) synced` stood under the one's
/// error, with 0.
#[cfg(unix)]
#[test]
fn a_node_whose_tenant_s_last_sync_fails_exits_with_a_failure() {
    let dir = tmp("shutdown", "full-tenants");
    let dir = dir.to_str().unwrap();
    let args = ["--sync", "off", "--admin-token", "adm", "--dir", dir];
    let server = start_limited(&args);
    let mut admin = server.http().with_token("adm");
    let mut c = server.http();
    for (t, bytes) in [("full", 40 << 10), ("fits", 10)] {
        let target = format!("/_admin/tenants/{t}");
        assert_eq!(admin.ask("PUT", &target, "").status, 201);
        let body = "x".repeat(bytes);
        for q in [
            "create collection t (body text)",
            &format!("put t {{body: \"{body}\"}}"),
        ] {
            c.query_at(&format!("/t/{t}"), q).unwrap();
        }
    }
    let (code, log) = server.terminate();
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("sync error (full): "), "{log}");
    let said = "shutting down: the last writes of 1 of 2 open tenant(s) are not on disk";
    assert!(log.contains(said), "{log}");
    assert!(!log.contains("sync error (fits)"), "{log}");
}

/// `--sync <ms>`: the syncer pushes what was written to disk within its
/// interval, with no shutdown and no further write. Read as a looking tool
/// reads a file, writing nothing to it ([`documents`]): a look may meet the
/// write half appended, and passes it over until it is whole.
#[test]
fn interval_sync_flushes_in_background() {
    let path = tmp("shutdown", "interval.fennec");
    let server = start(&["--file", path.to_str().unwrap(), "--sync", "50"]);
    let mut c = server.http();
    c.run("create collection t (name text)");
    c.run(r#"put t {name: "delayed"}"#);

    let deadline = Instant::now() + Duration::from_secs(5);
    while documents(&path, "t") == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        documents(&path, "t"),
        1,
        "the periodic syncer did not push the write to disk"
    );
}

/// A look at a live server's file leaves it as it was, byte for byte, and
/// the server goes on writing it whole: what the polls above hold
/// [`documents`] to. Opened to write, every look wrote a fork of the
/// history into the file -- a running server has not marked it closed --
/// and one meeting a record half appended cut it.
#[test]
fn a_look_at_a_live_servers_file_leaves_it_as_it_was() {
    let path = tmp("shutdown", "looked.fennec");
    let server = start(&["--file", path.to_str().unwrap(), "--sync", "always"]);
    let mut c = server.http();
    c.run("create collection t (name text)");
    c.run(r#"put t {name: "one"}"#);
    // Answered under `--sync always`, the write is in the file, and nothing
    // writes the file again until the next request.
    let before = std::fs::read(&path).unwrap();
    for _ in 0..3 {
        assert_eq!(documents(&path, "t"), 1);
    }
    assert!(
        std::fs::read(&path).unwrap() == before,
        "a look wrote to the file the server serves"
    );
    c.run(r#"put t {name: "two"}"#);
    let (code, log) = server.terminate();
    assert_eq!(code, 0, "expected a clean exit\n{log}");
    assert_eq!(documents(&path, "t"), 2, "a write was lost\n{log}");
}

/// `--sync <ms>` on a node: each tenant is synced on a thread of its own
/// (`Tenants::sync_every`), started with the node, and every tenant's
/// writes leave the node's buffer for its file within the interval, with
/// no shutdown and no further write. Read as a looking tool reads a file,
/// writing nothing to it.
#[test]
fn a_nodes_interval_sync_flushes_each_tenant_in_background() {
    let dir = tmp("shutdown", "interval-node");
    std::fs::create_dir_all(&dir).unwrap();
    let server = start(&[
        "--admin-token",
        "adm",
        "--dir",
        dir.to_str().unwrap(),
        "--sync",
        "50",
    ]);
    let names = ["a", "b", "c"];
    let mut c = server.http();
    for n in names {
        let made = server
            .http()
            .with_token("adm")
            .ask("PUT", &format!("/_admin/tenants/{n}"), "");
        assert_eq!(made.status, 201, "{}", made.body);
        for q in [
            "create collection t (name text)",
            r#"put t {name: "delayed"}"#,
        ] {
            c.query_at(&format!("/t/{n}"), q)
                .unwrap_or_else(|e| panic!("{n}: {q}: {e:?}"));
        }
    }
    let in_file = |n: &str| {
        fennec_core::fs::open_read_only(dir.join(format!("{n}.fennec")))
            .map(|db| {
                db.stats()
                    .iter()
                    .find(|s| s.name == "t")
                    .map_or(0, |s| s.documents)
            })
            .unwrap_or(0)
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while names.iter().any(|n| in_file(n) == 0) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    for n in names {
        assert_eq!(
            in_file(n),
            1,
            "tenant `{n}`'s write never left the node's buffer"
        );
    }
    let (code, out) = server.terminate();
    assert_eq!(code, 0, "expected a clean exit\n{out}");
}

/// Killed, a server holds every batch it answered, whole, and nothing of
/// one cut short: a batch's writes reach the file as one record, after
/// its last statement ran.
#[test]
fn a_killed_server_holds_every_batch_it_answered_whole() {
    let path = tmp("shutdown", "killed-batch.fennec");
    let server = start(&["--file", path.to_str().unwrap(), "--sync", "always"]);
    let mut c = server.http();
    c.run("create collection t (name text)");
    c.run("create collection u (n int)");
    let line = |q: &str| format!("{{\"query\": {}}}", json_string(q));
    let batch = [
        line(r#"put t {name: "a"}"#),
        line("put u {n: 1}"),
        line(r#"put t {name: "b"}"#),
    ]
    .join("\n");
    let a = c.ask("POST", "/batch", &batch);
    assert_eq!(a.status, 200, "{}", a.body);
    // One that fails at its last statement leaves nothing.
    let failed = [
        line(r#"put t {name: "never"}"#),
        line("put u {n: 2}"),
        line("put nowhere {n: 3}"),
    ]
    .join("\n");
    let a = c.ask("POST", "/batch", &failed);
    assert_ne!(a.status, 200, "{}", a.body);

    let (code, _) = server.signal(SIGKILL);
    assert_ne!(code, 0, "the server was not killed");
    assert_eq!(documents(&path, "t"), 2);
    assert_eq!(documents(&path, "u"), 1);
}

/// Checkpoint on shutdown: the HNSW graph lands in the file. With
/// `--no-checkpoint` it does not -- the difference shows in the file size,
/// not only in the log.
#[test]
fn checkpoint_on_exit_writes_the_graph() {
    let rows: Vec<String> = (0..64)
        .map(|i| {
            let a = (i % 8) as f32 / 8.0;
            let b = (i % 5) as f32 / 5.0;
            format!("{{name: \"d{i}\", e: [{a}, {b}, 0.5, 0.25]}}")
        })
        .collect();
    let put = format!("put t [{}]", rows.join(", "));

    let mut size = [0u64; 2];
    for (i, extra) in [Vec::new(), vec!["--no-checkpoint"]].iter().enumerate() {
        let path = tmp(
            "shutdown",
            if i == 0 {
                "cp-on.fennec"
            } else {
                "cp-off.fennec"
            },
        );
        let mut args = vec!["--file", path.to_str().unwrap()];
        args.extend(extra);
        let server = start(&args);
        let mut c = server.http();
        c.run("create collection t (name text, e vector<4> @hnsw(cosine))");
        c.run(&put);

        let (code, log) = server.terminate();
        assert_eq!(code, 0, "expected a clean exit\n{log}");
        assert_eq!(
            log.contains("checkpoint written"),
            i == 0,
            "the checkpoint behaved unexpectedly (--no-checkpoint: {})\n{log}",
            i == 1
        );
        // The data is durable either way; only the graph differs.
        assert_eq!(documents(&path, "t"), 64, "a write was lost");
        size[i] = std::fs::metadata(&path).unwrap().len();
    }

    assert!(
        size[0] > size[1],
        "the graph was not written to the file: {} bytes with a checkpoint, {} without",
        size[0],
        size[1]
    );
}

/// Where a server keeps a sync log beside each file it writes
/// (`fennec-core`'s `synclog.rs`): elsewhere the tests below find none
/// before the stop, and hold the stop to leaving none all the same.
const KEEPS_SYNC_LOG: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// Waits for the first sync to begin the sync log beside `file`, where one
/// is kept: answered under `--sync always`, the syncer's first pass under
/// an interval.
fn log_begun(file: &std::path::Path, what: &str) -> std::path::PathBuf {
    let log = fennec_core::fs::beside(file, "sync");
    if KEEPS_SYNC_LOG {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !log.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            log.exists(),
            "{what}: no sync log was begun to be let go of"
        );
    }
    log
}

/// A clean stop leaves no sync log beside the file: the server exits
/// holding its database, never dropping it, and the drop was what let the
/// log go -- 0.2.0 left its 260 KB beside every file it served, under every
/// `--sync`. The shutdown lets it go itself (`Database::close_log`), and
/// the file holds every row without it.
#[test]
fn a_clean_stop_leaves_no_sync_log() {
    for sync in ["always", "250"] {
        let path = tmp("shutdown", &format!("log-{sync}.fennec"));
        let server = start(&["--file", path.to_str().unwrap(), "--sync", sync]);
        let mut c = server.http();
        c.run("create collection t (name text)");
        c.run(r#"put t {name: "one"}"#);
        c.run(r#"put t {name: "two"}"#);
        let log = log_begun(&path, &format!("--sync {sync}"));

        let (code, out) = server.terminate();
        assert_eq!(code, 0, "--sync {sync}: expected a clean exit\n{out}");
        assert!(
            !log.exists(),
            "--sync {sync}: the clean stop left {}\n{out}",
            log.display()
        );
        assert_eq!(documents(&path, "t"), 2, "--sync {sync}: a write was lost");
    }
}

/// A node's clean stop leaves no sync log beside a tenant it had open: its
/// tenants are synced and kept locked to the exit, never closed.
#[test]
fn a_nodes_clean_stop_leaves_no_sync_log() {
    let dir = tmp("shutdown", "log-node");
    std::fs::create_dir_all(&dir).unwrap();
    let server = start(&["--admin-token", "adm", "--dir", dir.to_str().unwrap()]);
    let made = server
        .http()
        .with_token("adm")
        .ask("PUT", "/_admin/tenants/acme", "");
    assert_eq!(made.status, 201, "{}", made.body);
    let mut c = server.http();
    for q in [
        "create collection t (name text)",
        r#"put t {name: "one"}"#,
        r#"put t {name: "two"}"#,
    ] {
        c.query_at("/t/acme", q)
            .unwrap_or_else(|e| panic!("{q}: {e:?}"));
    }
    let file = dir.join("acme.fennec");
    let log = log_begun(&file, "a node's tenant");

    let (code, out) = server.terminate();
    assert_eq!(code, 0, "expected a clean exit\n{out}");
    assert!(
        !log.exists(),
        "the node's clean stop left {}\n{out}",
        log.display()
    );
    assert_eq!(documents(&file, "t"), 2, "a write was lost");
}

/// `--ping` asks `GET /_health` at the `--http` address: 0 while a server
/// answers there, 1 once none does -- whatever the environment it inherits
/// from the server's container would configure, which a probe never names
/// the rest of on its command line.
#[test]
fn ping_asks_the_http_listener() {
    let server = start(&[]);
    let addr = format!("127.0.0.1:{}", server.port);
    let ping = |env: &[(&str, &str)]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_fennec-server"))
            .args(["--ping", "--http", &addr])
            .envs(env.iter().copied())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .code()
    };
    let secret = [("FENNEC_JWT_SECRET", "a secret of at least thirty-two bytes")];
    assert_eq!(ping(&[]), Some(0));
    assert_eq!(
        ping(&secret),
        Some(0),
        "a JWT secret with no --policy failed the probe"
    );
    let _ = server.terminate();
    assert_eq!(ping(&[]), Some(1));
    assert_eq!(ping(&secret), Some(1));
}

/// Claims held until a job comes (`Fennec-Wait`) are answered at SIGTERM,
/// with the nothing they found, before the process ends: a worker learns
/// of the shutdown from an answer, not from a broken connection. A file's
/// server and a node of tenants alike.
#[test]
fn sigterm_answers_held_claims_at_once() {
    for dir in [false, true] {
        let path = tmp("shutdown", if dir { "held-dir" } else { "held.fennec" });
        let flag = if dir { "--dir" } else { "--file" };
        let server = start(&[
            flag,
            path.to_str().unwrap(),
            "--sync",
            "off",
            "--admin-token",
            "adm",
        ]);
        let prefix = if dir { "/t/acme" } else { "" };
        let mut c = server.http().with_token("adm");
        if dir {
            let a = c.ask("PUT", "/_admin/tenants/acme", "");
            assert!(a.status < 300, "{}", a.body);
        }
        c.query_at(
            prefix,
            "create collection jobs (run_at timestamp @sorted, owner text)",
        )
        .unwrap();
        let port = server.port;
        let target = format!("{prefix}/query");
        let held: Vec<_> = (0..10)
            .map(|w| {
                let target = target.clone();
                std::thread::spawn(move || {
                    let claim = format!(
                        "set jobs {{owner: \\\"w{w}\\\", run_at: now() + 60000}} \
                         where run_at <= now() order run_at limit 1 returning id"
                    );
                    let body = format!("{{\"query\": \"{claim}\"}}");
                    let mut c = crate::support::Http::open(port);
                    let a = c
                        .try_ask("POST", &target, &body, &[("Fennec-Wait", "30000")])
                        .expect("answered before the process ended");
                    (a.status, a.body, Instant::now())
                })
            })
            .collect();
        // Held: the metric says so.
        let t = Instant::now();
        loop {
            let m = c.ask("GET", "/_metrics", "").body;
            if m.contains("fennec_held_requests 10") {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "{m}");
            std::thread::sleep(Duration::from_millis(5));
        }
        let signalled = Instant::now();
        let (code, log) = server.terminate();
        assert_eq!(code, 0, "{log}");
        for h in held {
            let (status, body, at) = h.join().unwrap();
            assert_eq!((status, body.as_str()), (200, "[]"));
            // Answered by the shutdown, not by its 30 s wait running out.
            // Bounded at a second, it measured the system: under `taskpolicy
            // -c background` one was answered 1.75 s after the signal.
            let after = at - signalled;
            assert!(
                after < Duration::from_secs(15),
                "answered {after:?} after SIGTERM"
            );
        }
    }
}
