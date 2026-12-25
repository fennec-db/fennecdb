//! `fennec --version` and `-V`: the line a package's check and a script
//! read, on stdout, with nothing opened. Before them `--version` was an
//! unknown option, and `fennec version` opened a file named `version` --
//! which it still does: a word is a file, and `version` is no subcommand.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_fennec");

/// A directory of its own, the shell's working directory, removed at the
/// end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d =
            std::env::temp_dir().join(format!("fennec-cli-version-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    /// The names in it.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fennec(cwd: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn version_and_v_print_the_name_and_version_on_stdout() {
    let dir = Dir::new("flag");
    let want = format!("fennec {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let out = fennec(&dir.0, &[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), want, "{flag}");
        assert_eq!(text(&out.stderr), "", "{flag}");
    }
    assert_eq!(dir.names(), Vec::<String>::new(), "a version opened a file");
}

#[test]
fn a_version_after_a_file_answers_and_opens_it_not() {
    // Read as `--help` is, wherever a flag stands: the file it would have
    // opened is never made.
    let dir = Dir::new("after");
    let want = format!("fennec {}\n", env!("CARGO_PKG_VERSION"));
    for args in [
        &["notes.fennec", "--version"][..],
        &["notes.fennec", "-c", "create collection t (n int)", "-V"][..],
    ] {
        let out = fennec(&dir.0, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(text(&out.stdout), want, "{args:?}");
    }
    assert_eq!(dir.names(), Vec::<String>::new(), "notes.fennec was opened");
}

#[test]
fn minus_c_takes_a_v_as_its_text() {
    // `-c -V` is a statement that reads "-V", run as any other text is (and
    // refused, since it is none), not a version asked for.
    let dir = Dir::new("text");
    let out = fennec(&dir.0, &["-c", "-V"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        !text(&out.stdout).contains(env!("CARGO_PKG_VERSION")),
        "{}",
        text(&out.stdout)
    );
    assert!(!text(&out.stderr).is_empty());
}

/// An argument that is not text ended the shell in a panic: it is refused
/// (2) with the line by its place, and nothing is opened. Nothing of it is
/// said: a file's name in another encoding is one, and so is an address
/// with a password in it.
#[cfg(unix)]
#[test]
fn a_name_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let dir = Dir::new("bytes");
    for (before, given, place) in [
        (&[][..], &b"caf\xe9.fennec"[..], "argument 1"),
        (&["import"], b"postgres://app:caf\xe9@db/app", "argument 2"),
        (&["import", "x", "-f"], b"caf\xe9", "the argument after -f"),
    ] {
        let out = Command::new(BIN)
            .current_dir(&dir.0)
            .args(before)
            .arg(std::ffi::OsStr::from_bytes(given))
            .args(["-c", "collections"])
            .output()
            .unwrap();
        let said = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{said}");
        assert!(
            said.starts_with(&format!("{place} is not text (UTF-8): ")),
            "{said}"
        );
        assert!(!said.contains("caf"), "{said}");
    }
    assert_eq!(dir.names(), Vec::<String>::new());
}

/// A file named by an unset variable, or `:memory:`, SQLite's name for a
/// database in memory, is refused (2): the first left `.lock` made, the
/// second was a file so named, the last run's rows in it. A file so named
/// by its path is one still, and no file at all is a database in memory.
#[test]
fn a_name_that_is_no_file_is_refused() {
    let dir = Dir::new("no-file");
    let empty = "the file's name is empty -- a variable given it unset?";
    let memory = "fennec :memory: would be a file of that name: name no file for a database in";
    for (args, why) in [
        (&["", "-c", "collections"][..], empty),
        (&["--read-only", "", "-c", "collections"], empty),
        (&[":memory:", "-c", "collections"], memory),
        (&["--read-only", ":memory:", "-c", "collections"], memory),
        // Past the file a word is one more than the shell takes, whatever
        // it holds: `fennec app.fennec "$SQL"` with SQL unset.
        (
            &["app.fennec", ""],
            "extra argument: : the file is app.fennec,",
        ),
    ] {
        let out = fennec(&dir.0, args);
        let said = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {said}");
        assert!(said.contains(why), "{args:?}: {said}");
        assert_eq!(dir.names(), Vec::<String>::new(), "{args:?}");
    }
    let out = fennec(&dir.0, &["-c", "create collection t (n int)"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(dir.names(), Vec::<String>::new(), "in memory");
    // Windows has no file named with a colon.
    #[cfg(unix)]
    {
        let out = fennec(&dir.0, &["./:memory:", "-c", "create collection t (n int)"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert!(dir.0.join(":memory:").is_file());
    }
}

#[test]
fn version_without_dashes_is_still_a_file() {
    let dir = Dir::new("word");
    let out = fennec(&dir.0, &["version", "-c", "create collection t (n int)"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        !text(&out.stdout).contains(env!("CARGO_PKG_VERSION")),
        "{}",
        text(&out.stdout)
    );
    assert!(dir.0.join("version").is_file(), "{:?}", dir.names());

    // And it is a database: the collection is there when it is opened
    // again, where a read of one missing fails.
    let out = fennec(&dir.0, &["version", "-c", "get t"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = fennec(&dir.0, &["version", "-c", "get missing"]);
    assert!(!out.status.success(), "{}", text(&out.stdout));
}
