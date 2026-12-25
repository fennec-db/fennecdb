//! `fennec-server --version` and `-V`: the line a package's check and a
//! script read, on stdout, and nothing opened. Before them the version was
//! the first line of `--help`, on stderr, and `--version` an unknown option.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_fennec-server");

/// A directory of its own, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!(
            "fennec-server-version-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The line: the name and the version, a test build's mark after it
/// (`+test-clock`), which a release's package check refuses.
fn line() -> String {
    let mark = if cfg!(feature = "test-clock") {
        "+test-clock"
    } else {
        ""
    };
    format!("fennec-server {}{mark}\n", env!("CARGO_PKG_VERSION"))
}

#[test]
fn version_and_v_print_the_name_and_version_on_stdout() {
    let want = line();
    for flag in ["--version", "-V"] {
        let out = server(&[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), want, "{flag}");
        assert_eq!(text(&out.stderr), "", "{flag}");
    }
}

#[test]
fn a_version_among_the_flags_opens_and_binds_nothing() {
    // Wherever a flag stands, as `--help` is read; a port held here would
    // fail a server that tried to bind it, and the file is never made.
    let dir = Dir::new("among");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().to_string();
    let file = dir.0.join("data.fennec");
    let file = file.to_str().unwrap();
    let want = line();
    for args in [
        &["--file", file, "--http", &port, "--version"][..],
        &["--dir", file, "-V", "--http", &port][..],
    ] {
        let out = server(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(text(&out.stdout), want, "{args:?}");
    }
    let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

/// `--http-token $TOKEN --http-read-only` with TOKEN unset handed the token
/// the flag after it: a server whose token was `--http-read-only`, and which
/// took writes. A flag where a value was left out is refused, neither taken
/// for the value nor read as the flag -- `--http-token -V` prints no
/// version. Only a word that is one of the server's flags whole: a token may
/// begin with a dash.
#[test]
fn a_flag_is_no_other_flags_value() {
    let dir = Dir::new("value");
    let file = dir.0.join("data.fennec");
    let refused = |flag: &str, given: &str, whole: &str| {
        let out = server(&[
            "--file",
            file.to_str().unwrap(),
            flag,
            given,
            "--no-such-flag",
        ]);
        let said = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag} {given}: {said}");
        assert_eq!(text(&out.stdout), "", "{flag} {given}");
        assert!(said.contains(whole), "{flag} {given}: {said}");
    };
    for (flag, given) in [
        ("--http-token", "--http-read-only"),
        ("--http-token", "-V"),
        ("--audit", "--http-read-only"),
        ("--follow-where", "--follow-batch"),
    ] {
        let why = format!(
            "{flag} was given `{given}`, a flag of fennec-server -- a variable given it unset?"
        );
        refused(flag, given, &why);
    }
    for taken in ["-x", "-", "--http-read", "--keep"] {
        refused("--http-token", taken, "unknown option: --no-such-flag");
    }
    let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}
