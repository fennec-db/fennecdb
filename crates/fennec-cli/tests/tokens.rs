//! `fennec backup`, `archive`, `restore`, `prune` and `verify` given an empty
//! token or key: `--token "$REPL"` with REPL unset, an environment file's
//! line left empty. An empty FENNEC_REPLICATION_TOKEN is no token -- the
//! primary's ask for one is said before anything is sent -- and an empty
//! `--token` is refused; an empty key file, from the flag or FENNEC_KEY_FILE,
//! is refused rather than taken for none, which would write in the clear. So
//! is a variable that is not text, which was read as one not set.

use std::process::{Command, Output};

fn fennec(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fennec"))
        .env_remove("FENNEC_REPLICATION_TOKEN")
        .env_remove("FENNEC_KEY_FILE")
        .envs(env.iter().copied())
        .args(args)
        .output()
        .unwrap()
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

// A port nothing listens on: a backup that got as far as connecting would
// say so, rather than what is asserted.
const PRIMARY: &str = "http://127.0.0.1:9";

#[test]
fn an_empty_replication_token_is_none_or_refused() {
    let dir = std::env::temp_dir().join(format!("fennec-cli-tokens-{}", std::process::id()));
    let out_file = dir.join("out.fennec");
    let out_file = out_file.to_str().unwrap();

    let out = fennec(
        &["backup", PRIMARY, out_file],
        &[("FENNEC_REPLICATION_TOKEN", "")],
    );
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(
        said(&out).contains("asks for its replication token"),
        "an empty FENNEC_REPLICATION_TOKEN was sent as a token: {}",
        said(&out)
    );

    let out = fennec(&["backup", PRIMARY, out_file, "--token", ""], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(said(&out).contains("--token is empty"), "{}", said(&out));
}

/// A token that begins or ends in white space is refused (2), as the server
/// that would hold it refuses it, in the variable and as the flag: its
/// line's end cut the request's head in two (400), and a space there went
/// unseen.
#[test]
fn a_token_beside_white_space_is_refused() {
    let dir = std::env::temp_dir().join(format!("fennec-cli-ends-{}", std::process::id()));
    let out_file = dir.join("out.fennec");
    for token in ["repl ", "repl\n", " repl"] {
        for (flag, env, name) in [
            (&["--token", token][..], &[][..], "--token"),
            (
                &[],
                &[("FENNEC_REPLICATION_TOKEN", token)],
                "FENNEC_REPLICATION_TOKEN",
            ),
        ] {
            let args = [&["backup", PRIMARY, out_file.to_str().unwrap()], flag].concat();
            let out = fennec(&args, env);
            assert_eq!(out.status.code(), Some(2), "{token:?}: {}", said(&out));
            assert!(
                said(&out).contains(&format!("{name} begins or ends in white space, which no")),
                "{token:?}: {}",
                said(&out)
            );
        }
    }
}

/// A variable that is not text is refused (2) naming it, nothing written:
/// read as one not set, FENNEC_KEY_FILE wrote an archive in the clear, and
/// AWS_ENDPOINT_URL sent one to another store. Read only by a command that
/// takes its flag, and where the flag is not given.
#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::env::temp_dir().join(format!("fennec-cli-raw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let raw = std::ffi::OsStr::from_bytes(b"\xff\xfe\x01");
    let run = |args: &[&str], env: &[(&str, &std::ffi::OsStr)]| {
        Command::new(env!("CARGO_BIN_EXE_fennec"))
            .env_remove("FENNEC_REPLICATION_TOKEN")
            .env_remove("FENNEC_KEY_FILE")
            .env("AWS_ACCESS_KEY_ID", "id")
            .env("AWS_SECRET_ACCESS_KEY", "secret")
            .envs(env.iter().copied())
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
    };
    let token = ["--token", "t"];
    for (args, var) in [
        (vec!["backup", PRIMARY, "out"], "FENNEC_REPLICATION_TOKEN"),
        (
            [&["backup", PRIMARY, "out"], &token[..]].concat(),
            "FENNEC_KEY_FILE",
        ),
        (vec!["verify", "s3://bkt/app"], "AWS_ENDPOINT_URL"),
        (
            vec!["import", "postgres://app@127.0.0.1:9/db", "--table", "t"],
            "PGPASSWORD",
        ),
        (
            vec![
                "import",
                "postgres://app@127.0.0.1:9/db",
                "--table",
                "t",
                "--follow",
            ],
            "PGPASSWORD",
        ),
    ] {
        let out = run(&args, &[(var, raw)]);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        assert!(
            said(&out).contains(&format!("{var} is set and is not text (UTF-8): ")),
            "{args:?}: {}",
            said(&out)
        );
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "written");

    // `fennec key` takes neither flag, and reads neither variable.
    let env = [("FENNEC_KEY_FILE", raw), ("FENNEC_REPLICATION_TOKEN", raw)];
    let out = run(&["key", "archive.key"], &env);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let _ = std::fs::remove_dir_all(dir);
}

/// A duration ending in a letter of two bytes was a panic, and a prune told
/// `--keep 7ü` ended in an abort: refused (2) with the flag's words.
#[test]
fn a_duration_that_is_none_is_refused() {
    for (args, flag) in [
        (&["prune", "archive", "--keep", "7ü"][..], "--keep"),
        (&["prune", "archive", "--keep", "36501d"], "--keep"),
        (
            &["archive", PRIMARY, "archive", "--image-every", "1ü"],
            "--image-every",
        ),
    ] {
        let out = fennec(args, &[]);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        let last = args.last().unwrap();
        assert!(
            said(&out).contains(&format!("{flag} expects a duration like "))
                && said(&out).contains(&format!("36500d at most, got `{last}`")),
            "{args:?}: {}",
            said(&out)
        );
    }
}

/// `fennec key` writes a key its owner alone can read: mode 0600, and on
/// Windows, where a file inherits its directory's ACL, a protected DACL of
/// its owner alone, set before the key is written (docs/design/windows.md,
/// 7h). A key there already is never written over.
#[test]
fn a_new_key_is_its_owner_s_alone() {
    let dir = std::env::temp_dir().join(format!("fennec-cli-new-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("archive.key");
    let _ = std::fs::remove_file(&key);
    let out = fennec(&["key", key.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let hex = std::fs::read_to_string(&key).unwrap();
    assert_eq!(hex.trim_end().len(), 64, "{hex}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[cfg(windows)]
    {
        assert!(fennec_http::owner_only::owner_alone(&key).unwrap());
        assert_eq!(fennec_http::owner_only::open_to(&key).unwrap(), None);
    }
    let again = fennec(&["key", key.to_str().unwrap()], &[]);
    assert_eq!(again.status.code(), Some(2), "{}", said(&again));
    assert_eq!(std::fs::read_to_string(&key).unwrap(), hex);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_empty_key_file_is_refused() {
    let dir = std::env::temp_dir().join(format!("fennec-cli-keys-{}", std::process::id()));
    let dir = dir.to_str().unwrap();
    for (args, env) in [
        (vec!["verify", dir], vec![("FENNEC_KEY_FILE", "")]),
        (vec!["verify", dir, "--key-file", ""], vec![]),
    ] {
        let out = fennec(&args, &env);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        assert!(
            said(&out).contains("the key file is empty"),
            "{args:?}: {}",
            said(&out)
        );
    }
}

/// A key file others can read is warned of as `fennec` reads it, by name
/// and mode, and never refused; one its owner alone reads is not. Through
/// the command, so the warning is the one `Key::from_file` logs on the way
/// every `--key-file` takes, not `seal::open_key`'s words alone.
#[cfg(unix)]
#[test]
fn a_key_file_others_can_read_is_warned_of() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("fennec-cli-open-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("archive")).unwrap();
    let key = dir.join("archive.key");
    std::fs::write(&key, "ab".repeat(32)).unwrap();
    let (k, archive) = (key.to_str().unwrap(), dir.join("archive"));
    for (mode, warned) in [(0o600, false), (0o644, true)] {
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap();
        let out = fennec(&["verify", archive.to_str().unwrap(), "--key-file", k], &[]);
        let text = said(&out);
        match warned {
            true => assert!(
                text.contains(&format!(
                    "warning: --key-file {k} is open to every user (mode 0644)"
                )),
                "{text}"
            ),
            false => assert!(!text.contains("warning: --key-file"), "{text}"),
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
