//! `fennec import` of a SQLite file: what its lines and its exit say, over
//! files SQLite wrote (`crates/fennec-import/tests/sqlite-files`).
#![cfg(feature = "import")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_fennec");

/// A directory of the test's own, removed at the end.
struct Dir(PathBuf);

impl Dir {
    /// `tag`'s, holding a copy of `sqlite`, fennec-import's.
    fn with(tag: &str, sqlite: &str) -> Dir {
        let dir = Dir(std::env::temp_dir().join(format!(
            "fennec-cli-sqlite-import-{tag}-{}",
            std::process::id()
        )));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let kept =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../fennec-import/tests/sqlite-files");
        std::fs::copy(kept.join(sqlite), dir.0.join(sqlite)).unwrap();
        dir
    }

    /// `fennec args` in it: its code, its stdout and its stderr.
    fn fennec(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let out = Command::new(BIN)
            .current_dir(&self.0)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (out.status.code(), text(&out.stdout), text(&out.stderr))
    }

    fn holds(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A table whose `id` repeats -- a key of `(tenant, id)`, a common shape --
/// is refused naming the id, never copied with the later row over the
/// earlier while the count says that every row came; the file the import
/// made goes with it, and in one there before the collection it began is
/// said to be in the next import's way. So is one where a row with no `id`
/// was given the id a later row holds. Under ids of fennecdb's own every
/// row comes.
#[test]
fn a_table_whose_ids_repeat_is_refused_and_leaves_no_file() {
    let dir = Dir::with("ids", "repeated.sqlite");
    let import = |table: &str, more: &[&str]| {
        let mut args = vec![
            "import",
            "repeated.sqlite",
            "--table",
            table,
            "-f",
            "o.fennec",
        ];
        args.extend_from_slice(more);
        dir.fennec(&args)
    };
    let (code, stdout, stderr) = import("t", &[]);
    assert_eq!(code, Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "`id` repeats in the source: `t` holds a document 1 already (rows 1-3). Name a \
             column that does not with --id, or give --id none"
        ),
        "{stderr}"
    );
    let (code, stdout, stderr) = import("gaps", &["--batch", "2"]);
    assert_eq!(code, Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "`id` repeats in the source, or is null in a row that took the next free id: \
             `gaps` holds a document 2 already (row 3)."
        ),
        "{stderr}"
    );
    assert!(!dir.holds("o.fennec"));
    // A column that repeats, named, is refused by its own name.
    let (code, _, stderr) = import("t", &["--id", "tenant"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.contains("`tenant` repeats in the source"),
        "{stderr}"
    );
    let (code, stdout, stderr) = import("t", &["--id", "none"]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    let get = "get t select tenant, id, who order who";
    let (_, rows, _) = dir.fennec(&["o.fennec", "-c", get]);
    assert!(rows.contains("(3 rows"), "{rows}");
    // Into a file there already, which stays: what was copied stands in the
    // way of the next import, and is said to -- of no collection this one
    // did not make, whose rows are the user's.
    let note = "note: `o.fennec` holds the `gaps` collection as far as it was copied: drop it \
                before another import";
    let (code, stdout, stderr) = import("gaps", &["--batch", "2"]);
    assert_eq!(code, Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains(note), "{stderr}");
    let (code, stdout, stderr) = import("gaps", &["--id", "none"]);
    assert_eq!(code, Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("already exists: collection `gaps`"),
        "{stderr}"
    );
    assert!(!stderr.contains("note: "), "{stderr}");
    let (code, _, stderr) = dir.fennec(&["o.fennec", "-c", "drop collection gaps"]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stdout, stderr) = import("gaps", &["--id", "none"]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    for get in [get, "get gaps"] {
        let (_, rows, _) = dir.fennec(&["o.fennec", "-c", get]);
        assert!(rows.contains("(3 rows"), "{get}: {rows}");
    }
}

/// A flag that says what to copy is refused where it would be passed over:
/// with the line (2), or once the source's columns are read (1), nothing
/// made. Of two `--table`s or `--where`s the last alone was taken, of two
/// types for a column the first; a clause after the condition, a column
/// misspelt and a cast of the ids' own did nothing; and an unset `--into`
/// made `.fennec`, a collection of no name in it.
#[test]
fn a_flag_that_would_be_passed_over_is_refused_and_leaves_no_file() {
    let dir = Dir::with("flags", "repeated.sqlite");
    let import = |more: &[&str]| {
        let mut args = vec!["import", "repeated.sqlite"];
        args.extend_from_slice(more);
        dir.fennec(&args)
    };
    for (flags, code, says) in [
        (
            &["--table", "t", "-t", "gaps"][..],
            2,
            "--table a second time: one import copies one table",
        ),
        (
            &["--where", "tenant = 1", "--where", "who = \"b\""],
            2,
            "--where a second time: join the conditions with `and`",
        ),
        (
            &[
                "--source-where",
                "tenant = 1",
                "--source-where",
                "who = 'b'",
            ],
            2,
            "--source-where a second time: join the conditions with `and`",
        ),
        (
            &["--table", "t", "--where", "tenant = 1 match who \"b\""],
            2,
            "--where only takes a condition expression",
        ),
        (
            &["--table", "t", "--into", ""],
            2,
            "--into is empty -- a variable given it unset?",
        ),
        (
            &["--table", "t", "--id", "none", "--cast", "woh=bytes"],
            1,
            "the source has no `woh` column (--cast)",
        ),
        (
            &["--table", "t", "--id", "none", "--vector", "woh:4"],
            1,
            "the source has no `woh` column (--vector)",
        ),
        (
            &[
                "--table",
                "t",
                "--cast",
                "who=text",
                "--cast",
                "who=bytes",
                "--id",
                "none",
            ],
            1,
            "`who` is given a type twice",
        ),
        (
            &["--table", "t", "--cast", "id=text"],
            1,
            "`id` is the document id",
        ),
    ] {
        let (got, stdout, stderr) = import(flags);
        assert_eq!(got, Some(code), "{flags:?}: {stdout}\n{stderr}");
        assert!(stderr.contains(says), "{flags:?}: {stderr}");
    }
    let left: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["repeated.sqlite"]);
    // One condition, one type a column, and a name the engine takes.
    let (code, stdout, stderr) = import(&[
        "--table",
        "t",
        "--into",
        "_t",
        "--cast",
        "tenant=text",
        "--cast",
        "id=text",
        "--id",
        "none",
        "--where",
        "tenant = \"2\" and who = \"b\"",
    ]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    let get = "get _t select tenant, source_id, who";
    let (_, rows, _) = dir.fennec(&["_t.fennec", "-c", get]);
    assert!(rows.contains("(1 rows"), "{rows}");
}

/// `escapes.sqlite`, whose table `t` has a VIRTUAL column named `ESC[31mred
/// BEL` and a column added later, named `ESC]0;title BEL U+202E`, whose
/// default `(-'ESC[2J')` no import reads (SQLite reads it by the text's
/// numeric prefix), for the row written before it: the lines the reader
/// makes of the file's text -- the VIRTUAL column's warning, the refused
/// default's error -- reach the terminal escaped. A file's writer names its
/// columns and writes its defaults, and printed as they were an `ESC ] 0 ;`
/// retitled the terminal and an `ESC [ 2 J` cleared it.
#[test]
fn a_sqlite_files_names_reach_the_terminal_escaped() {
    let dir = Dir::with("escapes", "escapes.sqlite");
    let (code, stdout, stderr) = dir.fennec(&[
        "import",
        "escapes.sqlite",
        "--table",
        "t",
        "--file",
        "e.fennec",
    ]);
    assert_eq!(code, Some(1), "{stdout}\n{stderr}");
    for (name, text) in [("stdout", &stdout), ("stderr", &stderr)] {
        assert!(
            !text.contains(['\u{1b}', '\u{7}', '\u{202e}']),
            "{name}: {text:?}"
        );
    }
    assert!(
        stdout.contains(r"warning  `\u{1b}[31mred\u{7}` is a VIRTUAL generated column"),
        "{stdout}"
    );
    assert!(
        stderr.contains(r"`\u{1b}]0;title\u{7}\u{202e}`") && stderr.contains(r"(-'\u{1b}[2J')"),
        "{stderr}"
    );
}
