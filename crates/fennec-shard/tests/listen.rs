//! The binary on port 0 says where it listens. Every harness that starts a
//! router -- the examples' clusters, the studio's tests -- asks for a port
//! the system picks rather than a fixed one, which met "Address already in
//! use" beside any other suite on the machine, and reads the port off this
//! line: it has to name the port bound, not the 0 asked for.

use crate::api_dump::{self, Scratch};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn a_router_on_port_0_names_the_port_it_took() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-listen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
        .args(["--listen", "127.0.0.1:0", "--directory"])
        .arg(dir.join("shard.fennec"))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    // "fennec-shard 0.1.10 listening on: http://127.0.0.1:54321  [0 node(s), 0 tenant(s)]"
    let addr = loop {
        let line = lines
            .next()
            .expect("fennec-shard ended before it listened")
            .unwrap();
        if let Some((_, rest)) = line.split_once("listening on: http://") {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    let port: u16 = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    assert_ne!(port, 0, "{addr}");

    // And it is the router there: its directory, empty, with no token asked.
    let mut s = TcpStream::connect(&addr).unwrap();
    s.write_all(b"GET /_shard/nodes HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with("[]"), "{answer}");

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A second router over one directory file is refused, naming the first
/// -- as a second `fennec-server --file` is -- and the file is its once the
/// first is gone: two routers, or a shell beside one, wrote over each
/// other's records in it.
#[test]
fn a_second_router_over_the_directory_is_refused() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shard.fennec");
    let start = || {
        Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
            .args(["--listen", "127.0.0.1:0", "--directory"])
            .arg(&file)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    // Its stderr read on, kept open while it runs: a log line written to a
    // pipe closed would be a write refused.
    let listening = |child: &mut std::process::Child| {
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        loop {
            let line = lines.next().expect("fennec-shard ended before it listened");
            if line.unwrap().contains("listening on: http://") {
                return std::thread::spawn(move || lines.for_each(drop));
            }
        }
    };
    let mut first = start();
    let _first_log = listening(&mut first);
    let second = start().wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(1), "{said}");
    assert!(said.contains("could not open the directory"), "{said}");
    let holder = format!("(held by fennec-shard, pid {})", first.id());
    assert!(said.contains(&holder), "{said}");
    let _ = first.kill();
    let _ = first.wait();
    // Let go with the process, however it ended.
    let mut again = start();
    let _again_log = listening(&mut again);
    let _ = again.kill();
    let _ = again.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A directory whose lock file cannot be made -- its folder missing -- is a
/// path that cannot be opened, refused at the start (2) as a directory file
/// that cannot be opened is, never the held lock's 1: a supervisor reads 1
/// as another router running.
#[test]
fn a_lock_file_that_cannot_be_made_is_refused_with_2() {
    let missing = std::env::temp_dir()
        .join(format!("fennec-shard-no-dir-{}", std::process::id()))
        .join("shard.fennec");
    let out = Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
        .args(["--listen", "127.0.0.1:0", "--directory"])
        .arg(&missing)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(said.contains("could not open the directory"), "{said}");
    assert!(said.contains("its lock file"), "{said}");
    assert!(!missing.parent().unwrap().exists());
}

/// A `--tls-ca` that cannot be read and an `--audit` that cannot be opened
/// are refused (2) before tracing starts: started first, the router said
/// `tracing: OTLP/HTTP JSON to ...` and ran its exporter's thread before
/// it was refused, where fennec-server reads both before it starts tracing.
/// Nothing is made: not the directory, nor its lock file.
#[test]
fn a_ca_or_an_audit_log_is_refused_before_tracing_starts() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-no-trace-{}", std::process::id()));
    let directory = dir.join("shard.fennec");
    let missing = dir.join("missing");
    for (flag, value, refusal) in [
        ("--tls-ca", missing.join("ca.pem"), "--tls-ca: "),
        ("--audit", missing.join("audit.log"), "could not open "),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
            .args(["--listen", "127.0.0.1:0", "--directory"])
            .arg(&directory)
            .args(["--otlp-endpoint", "http://127.0.0.1:1/v1/traces", flag])
            .arg(&value)
            .env_remove("OTEL_SDK_DISABLED")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag}: {said}");
        assert!(said.contains(refusal), "{flag}: {said}");
        assert!(!said.contains("tracing:"), "{flag}: {said}");
        assert!(!dir.exists(), "{flag}: {said}");
    }
}

/// A router refusing `args` (2) with nothing made, run in an empty directory:
/// what it said.
fn refused(tag: &str, args: &[&str]) -> String {
    let dir = Scratch::new(
        std::env::temp_dir().join(format!("fennec-shard-{tag}-{}", std::process::id())),
    );
    let args = [&["--listen", "127.0.0.1:0"], args].concat();
    let exe = Path::new(env!("CARGO_BIN_EXE_fennec-shard"));
    let (code, said) = api_dump::run_clean(exe, &args, &dir.0);
    assert_eq!(code, 2, "{args:?}: {said}");
    api_dump::touched_nothing(&args, &dir.0, &said);
    said
}

/// The flags that hold one thing, as fennec-server's: the first `--audit`
/// took the log and the second stayed empty, and of two origins the last
/// alone was allowed. The later of any other stands for the one before,
/// which the kit's units rest on, a deployment's flags put after theirs.
#[test]
fn a_flag_that_holds_one_thing_is_refused_a_second_time() {
    for (flag, why) in [
        ("--audit", "one file takes the log"),
        ("--http-cors", "it takes one origin, or * for every one"),
        ("--tls-ca", "one file holds every CA"),
    ] {
        let said = refused("twice", &[flag, "one", "--max-body", "1", flag, "two"]);
        assert!(
            said.contains(&format!("{flag} a second time: {why}")),
            "{said}"
        );
    }
    // `--max-body` twice goes on to the start, here refused by the flag after.
    let said = refused(
        "later",
        &["--max-body", "1", "--max-body", "2", "--no-such-flag"],
    );
    assert!(said.contains("unknown option: --no-such-flag"), "{said}");
}

/// A directory's file or an address that is none is refused with the line,
/// nothing made: empty, or an address with no port, each was refused after
/// `.lock` or the directory was made, and `:memory:` was a file so named, as
/// fennec-server's `--file` was.
#[test]
fn a_file_or_an_address_that_is_none_is_refused() {
    let empty = ["is empty -- a variable given it unset?", ""];
    let memory = [
        ":memory: would be a file of that name: ",
        "the router keeps it on disk: name a file",
    ];
    let address = ["localhost: ", ": give <host>:<port>, as 127.0.0.1:8080"];
    for (flag, value, whys) in [
        ("--directory", "", empty),
        ("--global-directory", "", empty),
        ("--listen", "", empty),
        ("--listen", "localhost", address),
        ("--directory", ":memory:", memory),
        ("--global-directory", ":memory:", memory),
    ] {
        let said = refused("no-name", &[flag, value]);
        assert!(
            said.contains(&format!("{flag} {}", whys[0])) && said.contains(whys[1]),
            "{flag} {value:?}: {said}"
        );
    }
}

/// A number is read as it is written, or refused naming its range. Shifted
/// into MiB unasked, a ceiling of 16 EiB was one of 0; and a ceiling of 0,
/// which reads as none -- as 0 is for `--max-connections` and
/// `--http-max-answer-bytes` -- refused every request that met it, adding a
/// node among them. A lease longer than a clock holds was a panic (101), and
/// a timeout as long one at each request to a node, which got no answer.
#[test]
fn a_bound_of_0_or_past_its_range_is_refused() {
    let most = usize::MAX >> 20;
    let past = (most + 1).to_string();
    let mib = format!("expects MiB, {most} at most, got `{past}`");
    let none = "expects seconds, 1 to 9223372036854775, got `0`";
    let long = "expects seconds, 1 to 9223372036854775, got `9223372036854775807`";
    for (flag, value, why) in [
        ("--max-body", "0", "cannot be zero"),
        ("--fanout-max-rows", "0", "cannot be zero"),
        ("--fanout-max-bytes", "0", "cannot be zero"),
        ("--max-body", &past, &mib),
        ("--fanout-max-bytes", &past, &mib),
        ("--replication-buffer", &past, &mib),
        ("--auto-failover", "0", none),
        ("--auto-failover", "9223372036854775807", long),
        ("--upstream-timeout", "0", none),
        ("--upstream-timeout", "9223372036854775807", long),
        ("--fanout-timeout", "0", none),
        ("--fanout-timeout", "9223372036854775807", long),
    ] {
        let said = refused("bounds", &[flag, value]);
        assert!(said.contains(&format!("{flag} {why}")), "{said}");
    }
    let dir = Scratch::new(
        std::env::temp_dir().join(format!("fennec-shard-most-{}", std::process::id())),
    );
    let (most, at) = (most.to_string(), dir.0.join("shard.fennec"));
    let args = [
        "--listen",
        "127.0.0.1:0",
        "--directory",
        at.to_str().unwrap(),
        "--max-connections",
        "0",
        "--max-body",
        &most,
        "--fanout-max-bytes",
        &most,
        "--auto-failover",
        "9223372036854775",
        "--upstream-timeout",
        "9223372036854775",
        "--fanout-timeout",
        "9223372036854775",
    ];
    let router = api_dump::listening(Path::new(env!("CARGO_BIN_EXE_fennec-shard")), &args);
    let (status, body) = api_dump::get(router.port, "/_shard/nodes", "");
    assert_eq!(status, 200, "{body}");
    // Each timeout used: a node that is not there dialed, tenants asked.
    let none_there = r#"{"addr":"127.0.0.1:1","token":"tok"}"#;
    for (head, body, answer) in [
        ("PUT /_shard/nodes/n1", none_there, "HTTP/1.1 502"),
        ("POST /_shard/query", r#"{"query":"get t"}"#, "HTTP/1.1 200"),
    ] {
        let mut s = TcpStream::connect(("127.0.0.1", router.port)).unwrap();
        let length = body.len();
        write!(
            s,
            "{head} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\
             Connection: close\r\n\r\n{body}"
        )
        .unwrap();
        let mut said = String::new();
        s.read_to_string(&mut said).unwrap();
        assert!(said.starts_with(answer), "{head}: {said:?}");
    }
}

/// What a crash left beside the directory's file -- a compact's image --
/// goes as the router opens it, and a file there with a lock file beside
/// it, a database a user named so, stays: each a line in the router's log
/// before it listens, in the words a server logs its file's in.
#[test]
fn a_router_logs_what_its_open_removed_or_kept_beside_the_directory() {
    let dir = std::env::temp_dir().join(format!("fennec-shard-swept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("shard.fennec");
    let path = file.to_str().unwrap();
    // The file there: beside a name gone, a side file is the open's to
    // judge (fennec-core's `fs::swapped::tests`).
    drop(fennec_core::fs::open(&file).unwrap());
    let (beside, named) = (format!("{path}.beside"), format!("{path}.compacting"));
    std::fs::write(&beside, vec![7u8; 4096]).unwrap();
    std::fs::write(&named, b"a database a user named so").unwrap();
    std::fs::write(format!("{named}.lock"), b"").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fennec-shard"))
        .args(["--listen", "127.0.0.1:0", "--directory", path])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut log = String::new();
    loop {
        let line = lines
            .next()
            .expect("fennec-shard ended before it listened")
            .unwrap();
        log.push_str(&line);
        log.push('\n');
        if line.contains("listening on: http://") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let removed = format!(
        "{beside}: removed, 4096 bytes a process writing {path} left beside it as it ended"
    );
    let kept = format!(
        "{named}: kept: a lock file beside it, as a database of that name has; \
         26 bytes beside {path}, to delete with its lock if it is no database"
    );
    for line in [&removed, &kept] {
        assert_eq!(log.matches(line.as_str()).count(), 1, "{line}\n{log}");
    }
    assert!(
        !std::path::Path::new(&beside).exists(),
        "the router's open left it"
    );
    assert!(
        std::path::Path::new(&named).exists(),
        "a file beside its lock file removed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
