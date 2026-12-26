//! `integrations/api-golden/cli-fennec.json` is what the shell gives now:
//! every command's flags -- the shell's own and each subcommand's its helps
//! name -- asked of its parsers, and its exit codes (`src/exit.rs`), as
//! docs/design/conventions.md#api-baselines says. `make api-golden` writes
//! it again; tools/api_compat.py holds it to main's. The released binary's
//! features only: a build without one names its subcommand's absence.
#![cfg(all(feature = "import", feature = "backup", feature = "mcp"))]

// fennec-server's: the three binaries' dumps are made and held one way.
#[path = "../../fennec-server/tests/api_dump.rs"]
mod api_dump;
// The crate has no library: its codes are taken in by their file.
#[allow(dead_code)]
#[path = "../src/exit.rs"]
mod exit;

use std::path::Path;

#[test]
fn the_flags_and_exit_codes_are_the_dump() {
    let codes: Vec<(i32, &str, String)> = exit::Code::ALL
        .iter()
        .map(|c| (*c as i32, c.means(), format!("{c:?}")))
        .collect();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let exe = Path::new(env!("CARGO_BIN_EXE_fennec"));
    let (commands, dump) = api_dump::cli(exe, "fennec", &src, &codes);
    // fennec-import's options, read by the list fennec-server takes them
    // by too: each a flag of `fennec import`'s help, taking a value.
    let import = &commands["fennec import"];
    for flag in fennec_import::args::OPTIONS {
        assert_eq!(
            import.get(flag),
            Some(&api_dump::Takes::Value),
            "{flag}: fennec-import's option, which `fennec import --help` must show"
        );
    }
    // Each of the backup family names the flags it reads alone: a flag
    // another of them reads is unknown to it, never taken and ignored.
    let flags = |c: &str| {
        let mut f: Vec<&str> = commands[c]
            .keys()
            .map(String::as_str)
            .filter(|f| !matches!(*f, "-h" | "--help"))
            .collect();
        f.sort();
        f
    };
    assert_eq!(flags("fennec key"), Vec::<&str>::new());
    assert_eq!(
        flags("fennec verify"),
        ["--key-file", "--s3-endpoint", "--tenants"]
    );
    assert_eq!(
        flags("fennec prune"),
        ["--keep", "--key-file", "--s3-endpoint", "--tenants"]
    );
    assert_eq!(
        flags("fennec restore"),
        [
            "--force",
            "--key-file",
            "--s3-endpoint",
            "--tenants",
            "--to",
            "--to-change"
        ]
    );
    assert_eq!(
        flags("fennec backup"),
        [
            "--force",
            "--key-file",
            "--s3-endpoint",
            "--tls-ca",
            "--token"
        ]
    );
    assert_eq!(
        flags("fennec archive"),
        [
            "--archive-every",
            "--image-every",
            "--keep",
            "--key-file",
            "--node-moved",
            "--s3-endpoint",
            "--tenants",
            "--tls-ca",
            "--token"
        ]
    );
    api_dump::hold("cli-fennec.json", &dump);
}

/// The ways out of a process the check refuses, each seeded: an exit by
/// any path or name, an abort, an `ExitCode`, a `main` returning a value.
/// Comments, literals and longer names are none.
///
/// Of the forms from `use std::process::*` on, all but `{exit as quit}`
/// passed the check before it read the code as tokens and a `use` as the
/// tree it is: a glob, a `self as` alias, a call spaced out or by its raw
/// name, and an exit after a raw byte or C string, which it read as a
/// plain one -- `br"a\"` running on to the next quote, `br#"..."#` holding
/// one quote hiding the rest of the file.
#[test]
fn every_way_out_but_exit_now_is_refused() {
    let refused = [
        ("fn f() { std::process::exit(1) }", "std::process::exit"),
        ("fn f() { process::exit(1) }", "std::process::exit"),
        (
            "use std::process::exit;\nfn f() { exit(1) }",
            "std::process::exit",
        ),
        (
            "use std::process::{self, exit};\nfn f() { exit(1) }",
            "taken in by a use",
        ),
        (
            "use std::{io, process::{exit, Command}};\nfn f() { exit(1) }",
            "taken in by a use",
        ),
        (
            "use std::process::exit as quit;\nfn f() { quit(1) }",
            "std::process::exit",
        ),
        (
            "use std::process as p;\nfn f() { p::exit(1) }",
            "renamed by a use",
        ),
        ("fn f() { std::process::abort() }", "std::process::abort"),
        (
            "use std::process::{abort, Command};\nfn f() { abort() }",
            "taken in by a use",
        ),
        (
            "use std::process::ExitCode;\nfn main() -> ExitCode { ExitCode::from(3) }",
            "an ExitCode",
        ),
        (
            "fn main()\n    -> Result<(), String>\n{\n    Err(\"no\".into())\n}",
            "a main returning a value",
        ),
        (
            "use std::process::*;\nfn f() { exit(1) }",
            "all taken in by a use",
        ),
        (
            "use std::process::{self as p};\nfn f() { p::exit(1) }",
            "renamed by a use",
        ),
        (
            "use std::{io, process::{self as p, Command}};\nfn f() { p::abort() }",
            "renamed by a use",
        ),
        (
            "use ::std::process::{exit as quit};\nfn f() { quit(1) }",
            "taken in by a use",
        ),
        (
            "fn f() -> &'static [u8] { br\"a\\\" }\nfn g() { std::process::exit(3) }",
            "std::process::exit",
        ),
        (
            "fn f() -> &'static std::ffi::CStr { cr\"a\\\" }\nfn g() { std::process::exit(3) }",
            "std::process::exit",
        ),
        (
            "const J: &[u8] = br#\"say \"hi\"#;\nfn g() { std::process::exit(3) }",
            "std::process::exit",
        ),
        (
            "const J: &[u8] = br##\"a \"# b\"##;\nfn g() { std::process::abort() }",
            "std::process::abort",
        ),
        (
            "fn f() { std :: process :: exit (1) }",
            "std::process::exit",
        ),
        ("fn f() { std::process::r#exit(1) }", "std::process::exit"),
    ];
    for (src, way) in refused {
        let ways = api_dump::other_exits(src);
        assert!(ways.iter().any(|w| w.contains(way)), "{src:?}: {ways:?}");
    }
    let passed = [
        "use crate::exit::{self, Code};\nfn main() { exit::now(Code::Failed) }",
        "// std::process::exit(1) once stood here\nfn f() {}",
        "/* process::abort() */ fn f() {}",
        "fn f() -> &'static str { \"std::process::exit(2)\" }",
        "fn f() -> &'static str { r#\"a main() -> ExitCode\"# }",
        "fn f() -> char { '\\'' } fn g() -> &'static str { \"process::exit\" }",
        "use std::process::{Command, Stdio};\nfn main() {}",
        "fn main_loop() -> u8 { 0 }\nfn main() { main_loop(); }",
        "fn reexit(code: u8) -> u8 { code }",
        "pub fn main(args: &[String]) -> Code { Code::Ok }",
        "fn f() -> &'static [u8] { br#\"std::process::exit(1)\"# }",
        "fn f() -> &'static [u8] { br\"use std::process::*;\" }",
        "/* /* nested */ std::process::exit(1) */ fn f() {}",
        "use std::process::{self, Command};\nfn f() -> u32 { process::id() }",
    ];
    for src in passed {
        assert_eq!(api_dump::other_exits(src), Vec::<&str>::new(), "{src:?}");
    }
}

/// The literals the flag and metric checks read are a raw byte string's
/// whole, a quote in it pairing nothing, so a `#[cfg(test)]` item after it
/// is still left out: read as a plain string, one in fennec-import's
/// `pg.rs` had eleven of its tests' literals taken for the code's.
#[test]
fn a_raw_byte_string_is_one_literal() {
    let src = "const A: &[u8] = br#\"{\"a\": \"\\\"}\"#;\n#[cfg(test)]\nmod tests {\n    \
               const B: &str = \"--hidden\";\n}\n";
    assert_eq!(api_dump::literals_of(src), ["{\"a\": \"\\\"}"]);
}

/// A dump that is not the committed one fails naming the one command that
/// writes it again, and passes once that wrote it: an addition is stale
/// until then, never let through unseen nor refused for good.
#[test]
fn a_dump_is_stale_until_written_again() {
    let dir = std::env::temp_dir().join(format!("fennec-cli-api-golden-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cli-x.json");
    let was = api_dump::cli_json(
        &[(
            "x".to_string(),
            [("--a".to_string(), api_dump::Takes::Switch)].into(),
        )]
        .into(),
        &[(0, "done")],
    );
    std::fs::write(&path, &was).unwrap();
    assert_eq!(api_dump::held(&path, &was), Ok(()));
    let grown = api_dump::cli_json(
        &[(
            "x".to_string(),
            [
                ("--a".to_string(), api_dump::Takes::Switch),
                ("--b".to_string(), api_dump::Takes::Value),
            ]
            .into(),
        )]
        .into(),
        &[(0, "done")],
    );
    let why = api_dump::held(&path, &grown).unwrap_err();
    assert!(why.contains("run `make api-golden`"), "{why}");
    assert!(why.contains("\"--b\": \"value\""), "{why}");
    std::fs::write(&path, &grown).unwrap();
    assert_eq!(api_dump::held(&path, &grown), Ok(()));
    // The form Python's json.dumps(indent=1) writes, the other baselines'.
    assert_eq!(
        grown,
        "{\n \"commands\": {\n  \"x\": {\n   \"--a\": \"switch\",\n   \"--b\": \"value\"\n  }\n },\n \
         \"exit codes\": {\n  \"0\": \"done\"\n }\n}\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `fennec args` in `cwd`: its code and what it said.
fn fennec(args: &[&str], cwd: &Path) -> (i32, String) {
    api_dump::run(Path::new(env!("CARGO_BIN_EXE_fennec")), args, cwd)
}

/// 2 is "refused before anything ran", as the dump says: a flag the
/// command does not read -- another of the backup family's -- or one
/// wanting a value it lacks is refused with the line, naming it, before
/// any file is made, read or opened, and the helps name each command's own
/// flags alone.
#[test]
fn a_line_is_refused_whole_before_anything_runs() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-refused-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    for (args, unknown) in [
        (&["key", "--to-change", "5", "k"][..], "--to-change"),
        (&["key", "--force", "k"], "--force"),
        (&["key", "--key-file", "other", "k"], "--key-file"),
        (&["verify", "--token", "t", "archive"], "--token"),
        (&["verify", "--force", "archive"], "--force"),
        (
            &["prune", "--tls-ca", "ca.pem", "archive", "--keep", "1d"],
            "--tls-ca",
        ),
        (
            &["backup", "--tenants", "http://127.0.0.1:1", "out"],
            "--tenants",
        ),
        (
            &[
                "backup",
                "--to",
                "2026-01-01T00:00:00Z",
                "http://127.0.0.1:1",
                "out",
            ],
            "--to",
        ),
        (
            &["archive", "--force", "http://127.0.0.1:1", "out"],
            "--force",
        ),
        (
            &["restore", "--token", "t", "archive", "out.fennec"],
            "--token",
        ),
        (
            &["restore", "--image-every", "1h", "archive", "out.fennec"],
            "--image-every",
        ),
    ] {
        let (code, said) = fennec(args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        assert!(
            said.contains(&format!("unknown option: {unknown}")),
            "{args:?}: {said}"
        );
        api_dump::touched_nothing(args, cwd, &said);
    }
    for args in [&["-c"][..], &["data.fennec", "--command"]] {
        let (code, said) = fennec(args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        assert!(said.contains("expects a statement"), "{args:?}: {said}");
        api_dump::touched_nothing(args, cwd, &said);
    }
    let (code, help) = fennec(&["key", "--help"], cwd);
    assert_eq!(code, 0, "{help}");
    for other in ["--force", "--key-file", "--to", "--tenants", "--token"] {
        assert!(
            !help.contains(other),
            "`fennec key --help` names {other}:\n{help}"
        );
    }
    let (code, help) = fennec(&["verify", "--help"], cwd);
    assert_eq!(code, 0, "{help}");
    for other in [
        "--force",
        "--to",
        "--token",
        "--tls-ca",
        "--image-every",
        "--keep",
    ] {
        assert!(
            !help.contains(other),
            "`fennec verify --help` names {other}:\n{help}"
        );
    }
    // A change is one database's: refused with the line, before the
    // directory to restore into is made.
    let args = ["restore", "--tenants", "root", "out", "--to-change", "5"];
    let (code, said) = fennec(&args, cwd);
    assert_eq!(code, 2, "{said}");
    api_dump::touched_nothing(&args, cwd, &said);
}

/// A restore stops at one moment, in a zone it names: of two moments the
/// later was taken and the other said nowhere, and one with no zone, typed
/// from the clock on the wall, was read as UTC, hours off, all with exit 0.
/// Each is refused with the line, before the archive is looked at; a time
/// with its `Z` or its offset goes on to it.
#[test]
fn a_restore_stops_at_one_moment_in_a_zone_it_names() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-moment-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let (one, two) = ("2026-12-25T10:57:55Z", "2026-12-25T11:57:55Z");
    let names_no_zone = |v: &str| {
        format!("--to {v} names no zone: end it with Z for UTC, or with an offset, +03:00")
    };
    let (clock, date) = ("2026-12-25T10:57:55", "2026-12-25");
    for (moment, says) in [
        (
            &["--to", one, "--to-change", "3"][..],
            "--to and --to-change: pick one".to_string(),
        ),
        (
            &["--to-change", "3", "--to", one],
            "--to and --to-change: pick one".into(),
        ),
        (
            &["--to", one, "--to", two],
            "--to a second time: a restore stops at one moment".into(),
        ),
        (
            &["--to-change", "3", "--to-change", "3"],
            "--to-change a second time: a restore stops at one moment".into(),
        ),
        (&["--to", clock], names_no_zone(clock)),
        (&["--to", date], names_no_zone(date)),
        (&["--tenants", "--to", clock], names_no_zone(clock)),
    ] {
        let args = [&["restore", "archive", "out"][..], moment].concat();
        let (code, said) = fennec_clean(&args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        assert!(said.contains(&says), "{args:?}: {said}");
        api_dump::touched_nothing(&args, cwd, &said);
    }
    for moment in [
        one,
        "2026-12-25T13:57:55+03:00",
        "2026-12-25 13:57:55.250 -0330",
        "2026-12-25Z",
        "2026-12-25+03",
    ] {
        let (code, said) = fennec_clean(&["restore", "archive", "out", "--to", moment], cwd);
        assert_eq!(code, 1, "{moment}: {said}");
        assert!(
            said.contains("fennec restore: archive:"),
            "{moment}: {said}"
        );
    }
}

/// A root where no node was archived -- a disk not mounted, a path
/// mistyped, one database's archive -- is the work failing, named: read as
/// a root of no tenants, it passed a nightly `verify --tenants` for good.
/// The root of a node with no tenant yet, which names its node, passes.
#[test]
fn a_tenants_root_no_node_was_archived_into_is_1() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-no-root-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    for dir in ["empty", "archive", "node"] {
        std::fs::create_dir(cwd.join(dir)).unwrap();
    }
    std::fs::write(cwd.join("archive/image-3-1700000000000.fennec"), "one's").unwrap();
    std::fs::write(cwd.join("node/archiving.node"), "127.0.0.1:1\n").unwrap();
    for root in ["empty", "archive", "node"] {
        for args in [
            &["verify", "--tenants", root][..],
            &["prune", "--tenants", root, "--keep", "1d"],
            &["restore", "--tenants", root, "out"],
        ] {
            let (code, said) = fennec_clean(args, cwd);
            if root == "node" {
                assert_eq!(code, 0, "{args:?}: {said}");
                assert!(said.contains(": 0 tenants "), "{args:?}: {said}");
                continue;
            }
            assert_eq!(code, 1, "{args:?}: {said}");
            assert!(
                said.contains(&format!(
                    "{root}: no node's root there (no archiving.node): `fennec archive \
                     --tenants` makes one"
                )),
                "{args:?}: {said}"
            );
            assert!(!cwd.join("out").exists(), "{args:?}: {said}");
        }
    }
}

/// A node's archives that cannot be read are the work failing, 1, as one
/// archive that cannot be verified, pruned or restored is: the line was
/// not refused.
#[test]
fn a_tenants_root_that_cannot_be_read_is_1() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-unread-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    for args in [
        &["verify", "--tenants", "missing"][..],
        &["prune", "--tenants", "missing", "--keep", "1d"],
        &[
            "restore",
            "--tenants",
            "missing",
            "out",
            "--to",
            "2026-01-01T00:00:00Z",
        ],
    ] {
        let (code, said) = fennec(args, cwd);
        assert_eq!(code, 1, "{args:?}: {said}");
    }
}

/// `fennec args` in `cwd` with no `FENNEC_` variable: no token nor key
/// file the environment gives.
fn fennec_clean(args: &[&str], cwd: &Path) -> (i32, String) {
    api_dump::run_clean(Path::new(env!("CARGO_BIN_EXE_fennec")), args, cwd)
}

/// Every refusal of the line comes before the file a flag names is read:
/// beside a `--tls-ca` or a `--key-file` that cannot be read, a line
/// refused for its arguments, a flag it needs, its URL or a token not
/// given is refused for that (2, its own words), with nothing read or
/// made. `fennec mcp`, `backup` and `archive` read `--tls-ca`'s file before
/// their later refusals, the backup family `--key-file`'s before theirs.
#[test]
fn every_refusal_comes_before_a_file_a_flag_names() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-before-files-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let (ca, key) = ("missing/ca.pem", "missing/archive.key");
    let node = "http://127.0.0.1:1";
    let mcp = "http://127.0.0.1:1/_mcp";
    for (args, refusal) in [
        (&["mcp", "--tls-ca", ca][..], "give --file or --url"),
        (
            &["mcp", "--file", "x.fennec", "--url", mcp, "--tls-ca", ca],
            "give --file or --url",
        ),
        (
            &["mcp", "--url", "ftp://127.0.0.1/_mcp", "--tls-ca", ca],
            "is not an http:// or https:// URL",
        ),
        (
            &["mcp", "--url", mcp, "--write", "--tls-ca", ca],
            "--write is the server's to set",
        ),
        (
            &[
                "mcp",
                "--file",
                "x.fennec",
                "--read-only",
                "--write",
                "--tls-ca",
                ca,
            ],
            "pick one",
        ),
        (&["backup", "--tls-ca", ca, node], "takes two arguments"),
        (
            &["backup", "--tls-ca", ca, node, "out.fennec"],
            "asks for its replication token",
        ),
        (
            &[
                "backup",
                "--tls-ca",
                ca,
                "--token",
                "t",
                "primary",
                "out.fennec",
            ],
            "a primary is http://host:port",
        ),
        (
            &["backup", "--key-file", key, "--token", "t", node],
            "takes two arguments",
        ),
        (&["archive", "--tls-ca", ca, node], "takes two arguments"),
        (
            &["archive", "--tls-ca", ca, node, "archive"],
            "asks for its replication token",
        ),
        (
            &[
                "archive", "--tls-ca", ca, "--token", "t", "primary", "archive",
            ],
            "a primary is http://host:port",
        ),
        (
            &["archive", "--tenants", "--tls-ca", ca, node],
            "takes the node and the root directory",
        ),
        (
            &["archive", "--tenants", "--tls-ca", ca, node, "root"],
            "the node asks for its replication token",
        ),
        (
            &[
                "archive",
                "--tenants",
                "--tls-ca",
                ca,
                "--token",
                "t",
                "http://127.0.0.1:1/t/acme",
                "root",
            ],
            "a node is http://host:port",
        ),
        (
            &["verify", "--key-file", key],
            "takes the archive's directory",
        ),
        (
            &["verify", "--tenants", "--key-file", key],
            "takes the root directory",
        ),
        (&["prune", "--key-file", key, "archive"], "needs --keep"),
        (
            &["prune", "--tenants", "--key-file", key, "root"],
            "needs --keep",
        ),
        (
            &["restore", "--key-file", key, "archive"],
            "takes two arguments",
        ),
    ] {
        let (code, said) = fennec_clean(args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        assert!(said.contains(refusal), "{args:?}: {said}");
        assert!(
            !said.contains("--tls-ca:") && !said.contains("--key-file missing"),
            "{args:?}: {said}"
        );
        api_dump::touched_nothing(args, cwd, &said);
    }
}

/// A line that names nothing, or something malformed, where a file or an
/// address goes is refused (2) with nothing made: an archive into `""` --
/// `"$DIR"` with DIR unset -- was asked for again for ever, an import's
/// `--file ""` left `.lock`, and a PostgreSQL's address with no port in it
/// ended 1, the import's own failure.
#[test]
fn a_line_naming_no_file_or_address_is_refused() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-names-none-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let node = "http://127.0.0.1:1";
    let empty = "is empty -- a variable given it unset?";
    let memory = ":memory: would be a file of that name: ";
    let source = ["import", "x.sqlite", "--table", "t", "--file"];
    for (args, refusal) in [
        (&["archive", node, "", "--token", "t"][..], empty),
        (&["backup", node, "", "--token", "t"], empty),
        (&["restore", "archive", ""], empty),
        (&["restore", "", "out.fennec"], empty),
        (&["verify", ""], empty),
        (&["prune", "", "--keep", "1d"], empty),
        (&["key", ""], empty),
        (&[&source[..], &[""]].concat(), "--file is empty -- a"),
        (&[&source[..], &[":memory:"]].concat(), memory),
        (&["mcp", "--file", ""], "--file is empty -- a variable"),
        (&["mcp", "--file", ":memory:"], memory),
        (
            &["mcp", "--url", "http://127.0.0.1:1/_mcp", "--token-env", ""],
            "--token-env is empty -- a variable",
        ),
        (
            &["import", "postgres://app@127.0.0.1:x/db", "--table", "t"],
            "port is not a number",
        ),
        (
            &[
                "import",
                "postgres://app@127.0.0.1:x/db",
                "--table",
                "t",
                "--follow",
            ],
            "port is not a number",
        ),
    ] {
        let (code, said) = fennec_clean(args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        assert!(said.contains(refusal), "{args:?}: {said}");
        api_dump::touched_nothing(args, cwd, &said);
    }
}

/// `--tls-ca` a second time is refused by every command that takes it, as
/// the servers refuse it: the first file's CAs were trusted by no dial.
#[test]
fn a_second_ca_file_is_refused() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-two-cas-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    for command in ["backup", "archive", "mcp"] {
        let args = [command, "--tls-ca", "a.pem", "--tls-ca", "b.pem"];
        let (code, said) = fennec_clean(&args, cwd);
        assert_eq!(code, 2, "{args:?}: {said}");
        let refusal = "--tls-ca a second time: one file holds every CA";
        assert!(said.contains(refusal), "{args:?}: {said}");
        api_dump::touched_nothing(&args, cwd, &said);
    }
}

/// A sealed backup restored without its key is refused (2) before
/// `<out>.lock` is taken: taken first, the refusal left the lock file made
/// beside a database that was never written.
#[test]
fn a_sealed_backup_without_its_key_is_refused_before_the_lock() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-sealed-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let mut sealed = fennec_archive::seal::MAGIC.to_vec();
    sealed.extend_from_slice(&[0; 64]);
    std::fs::write(cwd.join("today.sealed"), &sealed).unwrap();
    let (code, said) = fennec_clean(&["restore", "today.sealed", "today.fennec"], cwd);
    assert_eq!(code, 2, "{said}");
    assert!(
        said.contains("a sealed backup opens with --key-file"),
        "{said}"
    );
    // Nor is one restored to a moment, its key given or not: the whole of
    // it came back, the mistake it was to leave out with it.
    for moment in [["--to", "2001-01-01T00:00:00Z"], ["--to-change", "2"]] {
        for key in [&[][..], &["--key-file", "missing/archive.key"]] {
            let restore = ["restore", "today.sealed", "today.fennec"];
            let args = [&restore[..], &moment, key].concat();
            let (code, said) = fennec_clean(&args, cwd);
            assert_eq!(code, 2, "{args:?}: {said}");
            assert!(
                said.contains(
                    "--to and --to-change choose a moment of an archive: today.sealed is one \
                     backup, restored whole"
                ),
                "{args:?}: {said}"
            );
        }
    }
    let left: Vec<String> = std::fs::read_dir(cwd)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["today.sealed"], "{said}");
}

/// `verify` of one file reads a database. A sealed backup is refused by
/// what it is (1), under its right key too, where it was told corrupt; and
/// a file in the clear verified with `--key-file` with the line (2), before
/// the key is read, where a backup meant sealed was told whole.
/// `FENNEC_KEY_FILE`, which a machine sets for its archives, is passed over.
#[test]
fn a_verify_of_one_file_says_whether_it_is_sealed() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-verify-one-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let mut sealed = fennec_archive::seal::MAGIC.to_vec();
    sealed.extend_from_slice(&[0; 64]);
    std::fs::write(cwd.join("today.sealed"), &sealed).unwrap();
    let mut db = fennec_core::engine::Database::new();
    let made = fennec_ql::parse_one("create collection notes (body text)").unwrap();
    db.execute(&made).unwrap();
    std::fs::write(cwd.join("data.fennec"), db.snapshot()).unwrap();
    let (code, _) = fennec_clean(&["key", "archive.key"], cwd);
    assert_eq!(code, 0);
    let is_sealed =
        "today.sealed is sealed: restore it with its key, then verify the file that gives";
    let is_not = "--key-file opens a sealed file, and data.fennec is not one";
    for (args, code, says) in [
        (&["verify", "today.sealed"][..], 1, is_sealed),
        (
            &["verify", "today.sealed", "--key-file", "archive.key"],
            1,
            is_sealed,
        ),
        (
            &["verify", "data.fennec", "--key-file", "missing"],
            2,
            is_not,
        ),
        (
            &["verify", "data.fennec", "--key-file", "archive.key"],
            2,
            is_not,
        ),
        (&["verify", "data.fennec"], 0, "data.fennec: "),
    ] {
        let (got, said) = fennec_clean(args, cwd);
        assert_eq!(got, code, "{args:?}: {said}");
        assert!(said.contains(says), "{args:?}: {said}");
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fennec"))
        .args(["verify", "data.fennec"])
        .current_dir(cwd)
        .env("FENNEC_KEY_FILE", "archive.key")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A file that is not sealed, restored without a key or with one, is
/// refused (2) naming what it is -- a database file, which a backup taken
/// without a key is and which opens as it is, or neither that nor a sealed
/// backup -- never told to give a key it never had; before `<out>.lock` is
/// taken, as a sealed one.
#[test]
fn an_unsealed_file_restored_is_refused_naming_what_it_is() {
    let scratch = api_dump::Scratch::new(
        std::env::temp_dir().join(format!("fennec-cli-unsealed-{}", std::process::id())),
    );
    let cwd = scratch.0.as_path();
    let mut db = fennec_core::engine::MAGIC.to_vec();
    db.extend_from_slice(&[0; 64]);
    std::fs::write(cwd.join("nightly.fennec"), &db).unwrap();
    std::fs::write(cwd.join("notes.txt"), b"nothing of ours").unwrap();
    for (file, says) in [
        (
            "nightly.fennec",
            "nightly.fennec is a database file, not a sealed backup: a backup taken without \
             --key-file is the database itself, opened as it is",
        ),
        (
            "notes.txt",
            "notes.txt is neither a sealed backup nor a database file",
        ),
    ] {
        for key in [&[][..], &["--key-file", "archive.key"]] {
            let args = [&["restore", file, "out.fennec"][..], key].concat();
            let (code, said) = fennec_clean(&args, cwd);
            assert_eq!(code, 2, "{args:?}: {said}");
            assert!(said.contains(says), "{args:?}: {said}");
            assert!(!said.contains("opens with --key-file"), "{args:?}: {said}");
        }
    }
    let mut left: Vec<String> = std::fs::read_dir(cwd)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["nightly.fennec", "notes.txt"]);
}
