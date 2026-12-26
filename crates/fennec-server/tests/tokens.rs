//! The tokens a deployment keeps off the command line -- `ps` shows every
//! process's arguments to every user of the machine -- read from the
//! environment, as deploy/'s systemd units hand them over
//! (`EnvironmentFile=`): the admin token from FENNEC_ADMIN_TOKEN. A variable
//! set and empty, as an environment file leaves a line it does not use, is
//! no token; an empty one given as a flag is refused at the start, since
//! `/_admin/` reads a request with no `Authorization` as an empty token. A
//! variable that is not text, and a token no request can carry, are refused
//! there too, whichever way they are given.

use crate::support::{
    ask_to_stop, command_env, ended, start, start_env, tmp, try_start, without_libpq,
    without_tokens, Http,
};
use std::time::Duration;

/// Long enough for a loaded machine; an exit is waited for, not slept
/// through.
const EXIT: Duration = Duration::from_secs(30);

#[test]
fn the_admin_token_is_read_from_the_environment() {
    let dir = tmp("tokens", "node");
    let server = start_env(
        &["--dir", dir.to_str().unwrap(), "--auth-delay", "0"],
        &[("FENNEC_ADMIN_TOKEN", "adm-from-env")],
    );
    assert_eq!(
        Http::open(server.port)
            .ask("GET", "/_admin/stats", "")
            .status,
        401
    );
    let mut admin = Http::open(server.port).with_token("adm-from-env");
    assert_eq!(admin.ask("GET", "/_admin/stats", "").status, 200);
    let made = admin.ask("PUT", "/_admin/tenants/acme", "");
    assert!(made.status / 100 == 2, "{} {}", made.status, made.body);
    assert!(
        admin
            .ask("GET", "/_admin/tenants", "")
            .body
            .contains("acme"),
        "the tenant the admin token made"
    );
}

#[test]
fn an_admin_token_set_empty_is_none() {
    // From the environment: /_admin/ is off, as with no token, never open.
    let dir = tmp("tokens", "empty-env");
    let server = start_env(
        &["--dir", dir.to_str().unwrap(), "--auth-delay", "0"],
        &[("FENNEC_ADMIN_TOKEN", "")],
    );
    let off = Http::open(server.port).ask("GET", "/_admin/stats", "");
    assert_eq!(off.status, 404, "{}", off.body);
    drop(server);

    // Given as a flag: refused before anything listens.
    let dir = tmp("tokens", "empty-flag");
    let log = match try_start(&["--dir", dir.to_str().unwrap(), "--admin-token", ""]) {
        Ok(server) => panic!(
            "an empty --admin-token was taken, /_admin/ open on port {}",
            server.port
        ),
        Err(log) => log,
    };
    assert!(log.contains("--admin-token is empty"), "{log}");
}

#[test]
fn every_token_given_empty_as_a_flag_is_refused() {
    // `--http-token "$TOKEN"` with TOKEN unset: an empty data token passed
    // the check that keeps a server off a public address and answered
    // nothing, an empty replication token turned replication off unsaid.
    let file = tmp("tokens", "flags.fennec");
    let file = file.to_str().unwrap();
    for flag in [
        "--http-token",
        "--replication-token",
        "--jwt-secret",
        "--jwt-keys",
    ] {
        let log = match try_start(&["--file", file, flag, ""]) {
            Ok(server) => panic!(
                "an empty {flag} was taken, the server on port {}",
                server.port
            ),
            Err(log) => log,
        };
        assert!(log.contains(&format!("{flag} is empty")), "{flag}: {log}");
    }
    // A secret's file holding nothing, likewise.
    let secret = tmp("tokens", "jwt.secret");
    std::fs::write(&secret, "\n").unwrap();
    let log = match try_start(&[
        "--file",
        file,
        "--jwt-secret-file",
        secret.to_str().unwrap(),
    ]) {
        Ok(server) => panic!("an empty secret's file was taken, port {}", server.port),
        Err(log) => log,
    };
    assert!(log.contains("is empty"), "{log}");
}

/// A secret's file an editor saved with a byte order mark is refused (2)
/// naming it and the mark, before the database is made: taken with the mark
/// in the secret, every token its issuer signs was 401, and every event a
/// hook's sender signs. A key file was refused as no key, and not told why.
#[test]
fn a_secret_s_file_behind_a_byte_order_mark_is_refused() {
    let at = |name: &str, text: &str| {
        let path = tmp("tokens", name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_string()
    };
    let secret = "s".repeat(40);
    let marked = at("marked.secret", &format!("\u{feff}{secret}\n"));
    let key = at("marked.key", &format!("\u{feff}{}\n", "ab".repeat(32)));
    let policy = at("marked.policy", "docs read\n");
    let line = at("marked.hooks", &format!("# hooks\ngh github {marked}\n"));
    let whole = at("marked-whole.hooks", "\u{feff}gh github nowhere\n");
    let archive = tmp("tokens", "marked-archive");
    let path = tmp("tokens", "marked.fennec");
    let file = ["--file", path.to_str().unwrap()];
    let mark = "begins with a byte order mark: save";
    for (args, why) in [
        (
            &["--jwt-secret-file", &marked, "--policy", &policy][..],
            format!("--jwt-secret-file {marked} {mark}"),
        ),
        (
            &[
                "--archive-to",
                archive.to_str().unwrap(),
                "--archive-key-file",
                &key,
            ],
            format!("--archive-key-file {key}: {key} {mark}"),
        ),
        (
            &["--hooks", &line],
            format!("{line}: hooks file line 2: a secret {mark}"),
        ),
        (
            &["--hooks", &whole],
            format!("{whole}: the hooks file {mark}"),
        ),
    ] {
        let (code, log) = ended(command_env(&[&file, args].concat(), &[]), EXIT);
        assert_eq!(code, 2, "{args:?}: {log}");
        assert!(log.contains(&why), "{args:?}: {log}");
        assert!(!log.contains(&secret), "{args:?}: {log}");
        assert!(!path.exists() && !archive.exists(), "{args:?}: {log}");
    }
}

#[test]
fn a_secret_set_empty_in_the_environment_is_none() {
    // Left empty, FENNEC_JWT_SECRET and FENNEC_JWT_KEYS were taken for keys,
    // and the server refused to start for want of a --policy; unset, it
    // starts with no keys, no data token and no replication.
    let file = tmp("tokens", "env.fennec");
    let server = start_env(
        &["--file", file.to_str().unwrap()],
        &[
            ("FENNEC_JWT_SECRET", ""),
            ("FENNEC_JWT_KEYS", ""),
            ("FENNEC_REPLICATION_TOKEN", ""),
            ("FENNEC_HTTP_TOKEN", ""),
        ],
    );
    let status = Http::open(server.port)
        .ask("GET", "/_replication/status", "")
        .status;
    assert_ne!(status, 200, "replication on with an empty token");
}

/// A variable set to what is not text was read as one not set: a server
/// given a token of raw bytes (`openssl rand 32`, without -hex) answered
/// everyone, an archive told its key was written in the clear, a collector's
/// address was passed over. Refused (2) naming the variable, never its
/// value, before the file is made -- each read only where it is used and no
/// flag stands for it, so `--version` and a probe, which inherit a server's
/// environment, go by it.
#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::ffi::OsStr::from_bytes(b"\xff\xfe\x01");
    let path = tmp("tokens", "raw.fennec");
    let audit = tmp("tokens", "raw-audit.log");
    let run = |var: &str, args: &[&str]| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_fennec-server"));
        // A bucket's credentials, which its address is refused after.
        without_libpq(without_tokens(&mut cmd))
            .env("AWS_ACCESS_KEY_ID", "id")
            .env("AWS_SECRET_ACCESS_KEY", "secret")
            .env(var, raw)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        ended(cmd.spawn().unwrap(), EXIT)
    };
    let file = [
        "--http",
        "127.0.0.1:0",
        "--file",
        path.to_str().unwrap(),
        "--audit",
        audit.to_str().unwrap(),
    ];
    let archive = tmp("tokens", "raw-archive");
    let to = ["--archive-to", archive.to_str().unwrap()];
    let bucket = ["--archive-to", "s3://bkt/app"];
    let restore = ["--restore-from", "s3://bkt/app"];
    let follow = [
        "--follow",
        "postgres://app@127.0.0.1:1/db",
        "--follow-table",
        "t",
    ];
    for (var, more) in [
        ("FENNEC_HTTP_TOKEN", &[][..]),
        ("FENNEC_ADMIN_TOKEN", &[]),
        ("FENNEC_REPLICATION_TOKEN", &[]),
        ("FENNEC_JWT_SECRET", &[]),
        ("FENNEC_JWT_KEYS", &[]),
        ("FENNEC_KEY_FILE", &to),
        ("AWS_ENDPOINT_URL", &bucket),
        ("AWS_SECRET_ACCESS_KEY", &bucket),
        ("AWS_REGION", &restore),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &[]),
        ("PGPASSWORD", &follow),
    ] {
        let (code, log) = run(var, &[&file, more].concat());
        assert_eq!(code, 2, "{var}: {log}");
        assert!(
            log.contains(&format!("{var} is set and is not text (UTF-8): ")),
            "{var}: {log}"
        );
        let lock = path.with_extension("fennec.lock");
        assert!(
            [&path, &lock, &archive, &audit].iter().all(|p| !p.exists()),
            "{var}: {log}"
        );
    }

    let (code, log) = run("FENNEC_HTTP_TOKEN", &["--version"]);
    assert_eq!((code, log.as_str()), (0, ""));
    let server = start(&["--http-token", "tok"]);
    let at = format!("127.0.0.1:{}", server.port);
    let (code, log) = run("FENNEC_HTTP_TOKEN", &["--ping", "--http", &at]);
    assert_eq!(code, 0, "a probe beside the server's variable: {log}");
    // A flag beside the variable is the one read.
    let given = [&file[..], &["--http-token", "tok", "--no-such-flag"]].concat();
    let (_, log) = run("FENNEC_HTTP_TOKEN", &given);
    assert!(log.contains("unknown option: --no-such-flag"), "{log}");
}

/// A token of a line's end -- a Kubernetes secret made with `echo`, a file
/// read whole -- or of a space at its end was one no request could send:
/// what follows an `Authorization` line's value is none of it, so the start
/// said `[token]` and every request was 401, the right one's too. So was
/// one of a space before it to every client of ours, which sends a token
/// without. Refused (2) in its variable and as a flag; a space inside a
/// token is sent.
#[test]
fn a_token_no_request_can_send_is_refused() {
    let path = tmp("tokens", "unsendable.fennec");
    let node_path = tmp("tokens", "unsendable-node");
    let audit_path = tmp("tokens", "unsendable-audit.log");
    let (file, node) = (path.to_str().unwrap(), node_path.to_str().unwrap());
    let audit = audit_path.to_str().unwrap();
    for (flag, var, store) in [
        ("--http-token", "FENNEC_HTTP_TOKEN", ["--file", file]),
        ("--admin-token", "FENNEC_ADMIN_TOKEN", ["--dir", node]),
        (
            "--replication-token",
            "FENNEC_REPLICATION_TOKEN",
            ["--file", file],
        ),
    ] {
        for (token, why) in [
            ("secret\n", "begins or ends in white space"),
            ("secret ", "begins or ends in white space"),
            (" secret", "begins or ends in white space"),
            (" ", "begins or ends in white space"),
            ("two\nlines", "holds a control character"),
        ] {
            let bare = [&store[..], &["--http", "127.0.0.1:0", "--audit", audit]].concat();
            let given = [&bare[..], &[flag, token]].concat();
            for (args, env, name) in [(&given, &[][..], flag), (&bare, &[(var, token)][..], var)] {
                let (code, log) = ended(command_env(args, env), EXIT);
                assert_eq!(code, 2, "{name} {token:?}: {log}");
                assert!(
                    log.contains(&format!("{name} {why}, which no request can send")),
                    "{name} {token:?}: {log}"
                );
            }
        }
    }
    assert!(
        !path.exists() && !node_path.exists() && !audit_path.exists(),
        "a file was made"
    );

    let server = start(&["--http-token", "two words", "--auth-delay", "0"]);
    let mut http = server.http().with_token("two words");
    assert_eq!(http.ask("GET", "/_schema", "").status, 200);
}

#[test]
fn a_short_token_is_refused_outside_loopback() {
    // 31 bytes past loopback, each token as a flag and as its variable:
    // refused at the start, the flag and the minimum named, before the
    // store is made. The data and admin tokens are taken on --metrics'
    // listener too, and refused where that one alone is past loopback.
    let short = "s".repeat(31);
    let path = tmp("tokens", "short.fennec");
    let file = path.to_str().unwrap();
    let node_path = tmp("tokens", "short-node");
    let node = node_path.to_str().unwrap();
    // Refused with the flags (2), as every flag is, never the 1 of a port
    // that could not be had.
    let refused = |args: &[&str], env: &[(&str, &str)], flag: &str| -> String {
        let (code, log) = ended(command_env(args, env), EXIT);
        assert_eq!(
            code, 2,
            "{flag} of 31 bytes past loopback: {args:?} {env:?}\n{log}"
        );
        assert!(
            log.contains(&format!("{flag} (")) && log.contains("shorter than 32 bytes"),
            "{args:?} {env:?}: {log}"
        );
        log
    };
    for (flag, var, store) in [
        ("--http-token", "FENNEC_HTTP_TOKEN", ["--file", file]),
        ("--admin-token", "FENNEC_ADMIN_TOKEN", ["--dir", node]),
        (
            "--replication-token",
            "FENNEC_REPLICATION_TOKEN",
            ["--file", file],
        ),
    ] {
        let given = [&store[..], &["--http", "0.0.0.0:0", flag, &short]].concat();
        refused(&given, &[], flag);
        let past = [&store[..], &["--http", "0.0.0.0:0"]].concat();
        refused(&past, &[(var, &short)], flag);
    }
    for flag in ["--http-token", "--admin-token"] {
        let metrics = [
            "--file",
            file,
            "--http",
            "127.0.0.1:0",
            "--metrics",
            "0.0.0.0:0",
        ];
        refused(&[&metrics[..], &[flag, &short]].concat(), &[], flag);
    }
    // A name that could not be looked up is judged past loopback, never
    // taken for it: here `localhost` with a port that is no number, which
    // fails the lookup before any resolver is asked. The refusal says so
    // before the length, which is refused only for it.
    let unlooked = [
        "--file",
        file,
        "--http",
        "localhost:http-port",
        "--http-token",
        "secret",
    ];
    let log = refused(&unlooked, &[], "--http-token");
    assert!(
        log.contains("could not look up localhost:http-port (")
            && log.find("could not look up") < log.find("shorter than 32 bytes"),
        "{log}"
    );
    assert!(!path.exists() && !node_path.exists(), "a store was opened");

    // 32 bytes pass the check past loopback: the server goes on to its
    // listener, here on an address of the documentation's, which no machine
    // holds -- or listens there, unreached, where the system binds
    // addresses it does not hold.
    let (data, admin, repl) = ("d".repeat(32), "a".repeat(32), "r".repeat(32));
    let args = [
        "--dir",
        node,
        "--http",
        "192.0.2.1:0",
        "--http-token",
        &data,
        "--admin-token",
        &admin,
        "--replication-token",
        &repl,
    ];
    if let Err(log) = try_start(&args) {
        assert!(
            log.contains("could not open the HTTP endpoint") && !log.contains("shorter than"),
            "{log}"
        );
    }

    // On loopback any length is taken: `make server TOKEN=secret`.
    let node_path = tmp("tokens", "short-loopback");
    let server = start(&[
        "--dir",
        node_path.to_str().unwrap(),
        "--http-token",
        "secret",
        "--admin-token",
        "adm",
        "--replication-token",
        "repl",
    ]);
    let mut admin = Http::open(server.port).with_token("adm");
    assert_eq!(admin.ask("GET", "/_admin/stats", "").status, 200);
}

/// On loopback a short token is taken, and the first request that comes
/// through a proxy or a router -- `Forwarded`, `X-Forwarded-For` or the
/// router's `X-Forwarded-Host` -- warns of it, once, naming the flag and the
/// header: past the proxy the guesses come from past this machine. Each
/// header comes first to a server of its own, so each is seen to warn, and
/// the other two after it to warn no more. A request carrying none of them
/// warns of nothing, nor does any request to a server whose tokens are 32
/// bytes or more.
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
    // A server's log once it was sent a request with no such header, then
    // each header, `first` first and the others in turn after it.
    let log_of = |token: &str, first: usize| {
        let mut server = start(&["--http-token", token, "--auth-delay", "0"]);
        let mut http = server.http().with_token(token);
        assert_eq!(http.ask("GET", "/_schema", "").status, 200);
        for i in 0..through.len() {
            let (name, value, _) = through[(first + i) % through.len()];
            let asked = http.ask_with("GET", "/_schema", "", &[(name, value)]);
            assert_eq!(asked.status, 200, "{name}");
        }
        // Stopped, and every line it wrote read: the warning, written before
        // its request's answer, is among them where it was written at all.
        ask_to_stop(&mut server.child);
        let (code, log) = server.exited(EXIT).expect("the server went on");
        assert_eq!(code, 0, "{log}");
        assert!(log.contains("shutting down"), "{log}");
        log
    };
    for (first, (_, _, named)) in through.iter().enumerate() {
        let log = log_of("secret", first);
        assert_eq!(log.matches(WARNING).count(), 1, "{named} first: {log}");
        let line = log.lines().find(|l| l.contains(WARNING)).unwrap();
        assert!(
            line.contains(&format!("(it carries {named})"))
                && line.contains("--http-token (FENNEC_HTTP_TOKEN) is shorter than 32 bytes"),
            "{named} first: {line}"
        );
    }
    let log = log_of(&"t".repeat(32), 0);
    assert!(!log.contains(WARNING), "{log}");
}
