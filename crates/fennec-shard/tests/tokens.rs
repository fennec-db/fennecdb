//! The router's tokens from the environment, as deploy/'s systemd units
//! hand them over (`EnvironmentFile=`) rather than on a command line every
//! user of the machine reads with `ps`: FENNEC_SHARD_TOKEN, the directory's
//! FENNEC_SHARD_REPLICATION_TOKEN and FENNEC_SHARD_ENTRY_TOKEN. Set and empty
//! is unset, as an environment file leaves a line it does not use: taken
//! for a token, an empty FENNEC_SHARD_TOKEN let a request carrying no
//! `Authorization` into /_shard/ and passed the check that keeps a router
//! with no token off a public address. One that is not text, and a token no
//! request can carry, are refused at the start.

use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-shard-tokens-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A router listening: the process, where, and what it says from then on.
type Heard = (Child, String, Lines<BufReader<ChildStderr>>);
/// A router that ended before it listened: its exit code, and what it said.
type Ended = (Option<i32>, String);

/// The router listening, and where; or everything it said before it ended.
fn router(listen: &str, dir: &Path, env: &[(&str, &str)]) -> Result<(Child, String), String> {
    router_with(listen, dir, &[], env).map_err(|(_, said)| said)
}

/// [`router`] with `args` after its own; ended, its exit code beside what
/// it said.
fn router_with(
    listen: &str,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<(Child, String), Ended> {
    let (child, addr, _) = router_heard(listen, dir, args, env)?;
    Ok((child, addr))
}

/// [`router_with`], and what it says from then on: its stderr read on,
/// open while it runs, where a line written to a pipe closed would be a
/// write refused.
fn router_heard(
    listen: &str,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<Heard, Ended> {
    heard(
        command()
            .envs(env.iter().copied())
            .args(["--listen", listen, "--auth-delay", "0", "--directory"])
            .arg(dir.join("shard.fennec"))
            .args(args),
    )
}

/// The router's command, with none of its tokens in the environment.
fn command() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fennec-shard"));
    cmd.env_remove("FENNEC_SHARD_TOKEN")
        .env_remove("FENNEC_SHARD_ENTRY_TOKEN")
        .env_remove("FENNEC_SHARD_REPLICATION_TOKEN");
    cmd
}

/// `cmd` run until it listens or has ended.
fn heard(cmd: &mut Command) -> Result<Heard, Ended> {
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    loop {
        let Some(Ok(line)) = lines.next() else {
            let code = child.wait().ok().and_then(|s| s.code());
            return Err((code, said));
        };
        if let Some((_, rest)) = line.split_once("listening on: http://") {
            let addr = rest.split_whitespace().next().unwrap().to_string();
            return Ok((child, addr, lines));
        }
        said.push_str(&line);
        said.push('\n');
    }
}

fn status(addr: &str, target: &str, token: Option<&str>) -> u16 {
    status_with(addr, target, token, &[])
}

/// [`status`] with header lines of its own.
fn status_with(addr: &str, target: &str, token: Option<&str>, headers: &[(&str, &str)]) -> u16 {
    let mut s = TcpStream::connect(addr).unwrap();
    let mut auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    for (k, v) in headers {
        auth.push_str(&format!("{k}: {v}\r\n"));
    }
    write!(
        s,
        "GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{auth}\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    answer[9..12].parse().unwrap()
}

#[test]
fn a_token_set_empty_is_no_token() {
    // On an address past loopback a router with no token is refused, and
    // an empty FENNEC_SHARD_TOKEN is none: nothing listens.
    let dir = scratch("empty-env");
    match router("0.0.0.0:0", &dir, &[("FENNEC_SHARD_TOKEN", "")]) {
        Ok((mut child, addr)) => {
            let open = status(&addr.replace("0.0.0.0", "127.0.0.1"), "/_shard/nodes", None);
            let _ = child.kill();
            let _ = child.wait();
            panic!("an empty FENNEC_SHARD_TOKEN listened on {addr}, /_shard/ answering {open} to no token");
        }
        Err(said) => assert!(said.contains("not a loopback address"), "{said}"),
    }
    // Given as a flag, refused at the start: the router's token, and the
    // directory's replication token, which empty turned replication off
    // unsaid.
    for flag in ["--token", "--replication-token", "--entry-token"] {
        let dir = scratch("empty-flag");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fennec-shard"));
        let out = cmd
            .env_remove("FENNEC_SHARD_TOKEN")
            .env_remove("FENNEC_SHARD_REPLICATION_TOKEN")
            .env_remove("FENNEC_SHARD_ENTRY_TOKEN")
            .args(["--listen", "127.0.0.1:0", flag, "", "--directory"])
            .arg(dir.join("shard.fennec"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag}: {said}");
        assert!(said.contains(&format!("{flag} is empty")), "{flag}: {said}");
    }
}

/// A router refused at its start (2) with nothing opened, for a token no
/// request can carry or a variable that is not text: read as one not set,
/// FENNEC_SHARD_TOKEN of raw bytes opened /_shard/ to everyone. The entry's
/// is a key and no request's: with a space at its end it is taken as it is,
/// as the Worker that marks with it may hold it.
#[test]
fn a_token_no_request_can_send_is_refused() {
    let dir = scratch("unsendable");
    let refused = |cmd: &mut Command, why: &str| {
        cmd.args(["--listen", "127.0.0.1:0", "--directory"])
            .arg(dir.join("shard.fennec"));
        match heard(cmd) {
            Ok((mut child, addr, _)) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{why}: taken, a router listening on {addr}");
            }
            Err((code, said)) => {
                assert_eq!(code, Some(2), "{why}: {said}");
                assert!(said.contains(why), "{why}: {said}");
            }
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{why}: opened");
    };
    for (flag, var) in [
        ("--token", "FENNEC_SHARD_TOKEN"),
        ("--replication-token", "FENNEC_SHARD_REPLICATION_TOKEN"),
    ] {
        let why = "begins or ends in white space, which no request can send";
        refused(command().env(var, "root\n"), &format!("{var} {why}"));
        refused(command().args([flag, "root "]), &format!("{flag} {why}"));
    }
    #[cfg(unix)]
    for var in [
        "FENNEC_SHARD_TOKEN",
        "FENNEC_SHARD_REPLICATION_TOKEN",
        "FENNEC_SHARD_ENTRY_TOKEN",
    ] {
        use std::os::unix::ffi::OsStrExt;
        let raw = std::ffi::OsStr::from_bytes(b"\xff\xfe\x01");
        let why = format!("{var} is set and is not text (UTF-8): make one");
        refused(command().env(var, raw), &why);
    }
    let env = [("FENNEC_SHARD_ENTRY_TOKEN", "the entry's ")];
    let (mut child, _) = router("127.0.0.1:0", &dir, &env).unwrap();
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn an_embedders_empty_token_is_no_token() {
    // `Router::new` holds a `Config` to the binary's rule: an empty token
    // is none, so a router with one is refused an address past loopback
    // as a router with none is -- where it listened, and its `/_shard/`
    // answered a request carrying no `Authorization`.
    let router = fennec_shard::Router::new(
        fennec_shard::directory::Directory::in_memory(),
        fennec_shard::Config {
            addr: "0.0.0.0:0".into(),
            token: Some(String::new()),
            ..fennec_shard::Config::default()
        },
    );
    let bound = router.bind();
    assert!(
        bound.is_err(),
        "an empty token listened on {:?}",
        bound.map(|l| l.local_addr())
    );
}

#[test]
fn the_router_takes_its_tokens_from_the_environment() {
    let dir = scratch("env");
    let (mut child, addr) = router(
        "127.0.0.1:0",
        &dir,
        &[
            ("FENNEC_SHARD_TOKEN", "root-from-env"),
            ("FENNEC_SHARD_REPLICATION_TOKEN", "dir-from-env"),
        ],
    )
    .unwrap_or_else(|said| panic!("the router did not start:\n{said}"));
    let asked = [
        status(&addr, "/_shard/nodes", None),
        status(&addr, "/_shard/nodes", Some("root-from-env")),
        status(&addr, "/_replication/status", None),
        status(&addr, "/_replication/status", Some("dir-from-env")),
    ];
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(asked, [401, 200, 401, 200]);

    // The entry's token is held apart from the replication token wherever
    // each comes from.
    let dir = scratch("entry");
    let said = router(
        "127.0.0.1:0",
        &dir,
        &[
            ("FENNEC_SHARD_TOKEN", "root-from-env"),
            ("FENNEC_SHARD_REPLICATION_TOKEN", "shared"),
            ("FENNEC_SHARD_ENTRY_TOKEN", "shared"),
        ],
    )
    .map(|(mut child, _)| {
        let _ = child.kill();
        let _ = child.wait();
    })
    .expect_err("an entry token equal to the replication token was taken");
    assert!(
        said.contains("--entry-token is --replication-token"),
        "{said}"
    );
}

#[test]
fn a_short_token_is_refused_outside_loopback() {
    // 31 bytes where --listen is past loopback, each token as a flag and as
    // its variable: refused at the start, the flag and the minimum named,
    // before the directory is opened. The router's own token beside the
    // one asked about is long enough, or the address would be refused for
    // want of one.
    let short = "s".repeat(31);
    let root = "t".repeat(32);
    for (flag, var) in [
        ("--token", "FENNEC_SHARD_TOKEN"),
        ("--entry-token", "FENNEC_SHARD_ENTRY_TOKEN"),
        ("--replication-token", "FENNEC_SHARD_REPLICATION_TOKEN"),
    ] {
        let others: &[&str] = match flag {
            "--token" => &[],
            _ => &["--token", &root],
        };
        let given = [others, &[flag, &short]].concat();
        let by_var = [(var, short.as_str())];
        for (args, env) in [(&given[..], &[][..]), (others, &by_var[..])] {
            let dir = scratch("short");
            match router_with("0.0.0.0:0", &dir, args, env) {
                Ok((mut child, addr)) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{flag} of 31 bytes was taken past loopback, listening on {addr}");
                }
                Err((code, said)) => {
                    assert_eq!(code, Some(2), "{args:?} {env:?}: {said}");
                    assert!(
                        said.contains(&format!("{flag} ("))
                            && said.contains("shorter than 32 bytes"),
                        "{args:?} {env:?}: {said}"
                    );
                }
            }
            assert!(
                !dir.join("shard.fennec").exists(),
                "{flag}: the directory was opened"
            );
        }
    }

    // 32 bytes pass the check: the router goes on to its listener, here on
    // an address of the documentation's, which no machine holds -- or
    // listens there, unreached, where the system binds addresses it does
    // not hold.
    let (entry, dirs) = ("e".repeat(32), "d".repeat(32));
    let long = [
        "--token",
        &root,
        "--entry-token",
        &entry,
        "--replication-token",
        &dirs,
    ];
    match router_with("192.0.2.1:0", &scratch("long"), &long, &[]) {
        Ok((mut child, _)) => {
            let _ = child.kill();
            let _ = child.wait();
        }
        Err((_, said)) => assert!(
            said.contains("could not listen") && !said.contains("shorter than"),
            "{said}"
        ),
    }

    // On loopback any length is taken.
    let short_ones = [
        "--token",
        "root",
        "--entry-token",
        "entry",
        "--replication-token",
        "dirs",
    ];
    let (mut child, addr) = router_with("127.0.0.1:0", &scratch("loopback"), &short_ones, &[])
        .unwrap_or_else(|(_, said)| panic!("short tokens on loopback were refused:\n{said}"));
    let asked = status(&addr, "/_shard/nodes", Some("root"));
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(asked, 200);
}

/// On loopback a short token is taken, and the first request a proxy in
/// front sent -- `Forwarded`, `X-Forwarded-For` or `X-Forwarded-Host` --
/// warns of it, once, naming the flag and the header. Each header comes
/// first to a router of its own, so each is seen to warn, and the other two
/// after it to warn no more; a request carrying none of them warns of
/// nothing.
#[test]
fn a_short_token_on_loopback_is_warned_of_through_a_proxy() {
    const WARNING: &str = "warning: a request came through a proxy or a router";
    // Each header as a client sent it -- one in lower case, as the name
    // matches whatever its case -- and as the warning names it.
    let through = [
        ("X-Forwarded-For", "203.0.113.9", "X-Forwarded-For"),
        ("x-forwarded-host", "db.example.com", "X-Forwarded-Host"),
        ("Forwarded", "for=203.0.113.9;proto=https", "Forwarded"),
    ];
    for (first, (_, _, named)) in through.iter().enumerate() {
        let dir = scratch(&format!("proxied-{first}"));
        let (mut child, addr, lines) = router_heard("127.0.0.1:0", &dir, &["--token", "root"], &[])
            .unwrap_or_else(|(_, said)| panic!("the router did not start:\n{said}"));
        let mut asked = vec![status_with(&addr, "/_shard/nodes", Some("root"), &[])];
        for i in 0..through.len() {
            let (name, value, _) = through[(first + i) % through.len()];
            let header = [(name, value)];
            asked.push(status_with(&addr, "/_shard/nodes", Some("root"), &header));
        }
        // Each line is written before its request's answer: once the router
        // is gone, every one it wrote is read.
        let _ = child.kill();
        let said: Vec<String> = lines.map_while(Result::ok).collect();
        let _ = child.wait();
        assert_eq!(asked, [200; 4], "{named} first: {said:?}");
        let warned: Vec<&String> = said.iter().filter(|l| l.contains(WARNING)).collect();
        assert_eq!(warned.len(), 1, "{named} first: {said:?}");
        assert!(
            warned[0].contains(&format!("(it carries {named})"))
                && warned[0].contains("--token (FENNEC_SHARD_TOKEN) is shorter than 32 bytes"),
            "{named} first: {}",
            warned[0]
        );
    }
}
