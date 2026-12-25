//! The restore drill: a node's tenants archived by `fennec archive --tenants`
//! while they are written, made, deleted and closed, the node's directory
//! deleted, and every tenant brought back by `fennec restore --tenants` --
//! checked by `fennec verify --tenants` and by its rows, each whole up to its
//! last archived write.

use fennec_archive::archive::{Archive, Target};
use fennec_core::prelude::*;
use fennec_http::tenants::{Replicated, Tenant, Tenants};
use fennec_http::{Config, Server};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const REPL: &str = "repl";

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fennec-drill-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// When the node said the tenant archived, plain, in `dir` was gone.
fn gone(dir: &std::path::Path) -> Option<u64> {
    if !dir.is_dir() {
        return None;
    }
    fennec_archive::node_archive::gone_at(&Archive::new(dir).unwrap()).unwrap()
}

/// `fennec`, on Windows in a process group of its own: Ctrl+Break, its
/// SIGTERM there, goes to a group ([`ask_to_stop`]).
fn fennec_in_its_group() -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fennec"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        console();
        // CREATE_NEW_PROCESS_GROUP: the child heads a group, its id the child's.
        cmd.creation_flags(0x0000_0200);
    }
    cmd
}

/// A console this process shares with the `fennec` it starts, which
/// Ctrl+Break asks: `GenerateConsoleCtrlEvent` sends to processes of the
/// caller's console alone. A process started with none -- a runner's step
/// has one -- is given one (`AllocConsole`), its standard handles kept as
/// they were, cargo's pipes, as fennec-server's harness does
/// (`support::windows::console`).
#[cfg(windows)]
fn console() {
    use std::ffi::c_void;
    use std::sync::Once;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(pids: *mut u32, len: u32) -> u32;
        fn AllocConsole() -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut pid = [0u32; 1];
        // SAFETY: a buffer of one id; the count answered is all this reads.
        if unsafe { GetConsoleProcessList(pid.as_mut_ptr(), 1) } > 0 {
            return;
        }
        // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE.
        let which = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
        // SAFETY: the process's own standard handles, read and put back.
        unsafe {
            let kept = which.map(|w| GetStdHandle(w));
            assert_ne!(AllocConsole(), 0, "{}", std::io::Error::last_os_error());
            for (w, h) in which.iter().zip(kept) {
                SetStdHandle(*w, h);
            }
        }
    });
}

/// Asks `child` to stop as a supervisor does: SIGTERM, and on Windows,
/// which has no signals, Ctrl+Break to the group [`fennec_in_its_group`]
/// made, through the console this process shares with it.
fn ask_to_stop(child: &std::process::Child) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        }
        // SAFETY: no pointers; CTRL_BREAK_EVENT to the child's own group.
        unsafe { GenerateConsoleCtrlEvent(1, child.id()) != 0 }
    }
}

fn exec(t: &Tenant, sql: &str) {
    let durable = {
        let mut g = t.db.write().unwrap();
        g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        g.flush().unwrap()
    };
    if let Some(d) = durable {
        d().unwrap();
    }
}

fn count(db: &Database) -> i64 {
    let r = db
        .query(&fennec_ql::parse_one("get notes count").unwrap(), &[])
        .unwrap();
    match r.rows().unwrap().rows[0].values[0] {
        Value::Int(n) => n,
        ref v => panic!("a count of {v:?}"),
    }
}

fn until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn fennec(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fennec"))
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn a_node_restored_from_its_archive_holds_every_archived_write() {
    let d = scratch("drill");
    let node_dir = d.join("node");
    let tenants = Arc::new(
        Tenants::new(&node_dir)
            .unwrap()
            .with_replication(Replicated {
                token: REPL.into(),
                buffer: 8 << 20,
                upstream: None,
                sync_on_write: true,
            }),
    );
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        sync_on_write: true,
        ..Config::default()
    };
    let server = Server::with_tenants(Arc::clone(&tenants), cfg);
    let listener = server.bind().unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let mut names: Vec<String> = (0..6).map(|i| format!("t{i}")).collect();
    names.push("doomed".into());
    for name in &names {
        exec(
            &tenants.create(name).unwrap(),
            "create collection notes (title text, n int @hash)",
        );
    }

    // The archiver, a process of its own, taking each tenant's images every
    // second beside the stream.
    let root = d.join("root");
    let log = std::fs::File::create(d.join("archiver.log")).unwrap();
    let mut archiver = fennec_in_its_group()
        .args(["archive", "--tenants", &url, root.to_str().unwrap()])
        .args(["--token", REPL, "--image-every", "1s"])
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    // Everything after this is written while the archiver follows: each
    // tenant has its first image.
    for name in &names {
        let probe = d.join(format!("probe-{name}.fennec"));
        until(&format!("`{name}` was never archived"), || {
            Archive::new(root.join(name))
                .and_then(|a| a.restore(&probe, Target::End))
                .is_ok()
        });
    }

    // Four writers over the tenants, and a closer closing every one that is
    // idle for a moment; a tenant made half way, and one deleted.
    let stop = Arc::new(AtomicBool::new(false));
    let closer = {
        let (tenants, stop) = (Arc::clone(&tenants), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                tenants.close_idle(Duration::ZERO);
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let writers: Vec<_> = (0..4)
        .map(|w| {
            let tenants = Arc::clone(&tenants);
            std::thread::spawn(move || {
                for i in 0..150usize {
                    let name = format!("t{}", (w * 7 + i * 3) % 6);
                    let t = tenants.get(&name).unwrap();
                    exec(&t, &format!("put notes {{title: \"w{w} {i}\", n: {i}}}"));
                }
            })
        })
        .collect();
    let late = tenants.create("late").unwrap();
    exec(&late, "create collection notes (title text, n int @hash)");
    for i in 0..20 {
        exec(&late, &format!("put notes {{title: \"late {i}\", n: {i}}}"));
    }
    drop(late);
    exec(
        &tenants.get("doomed").unwrap(),
        "put notes {title: \"gone soon\", n: 1}",
    );
    until("`doomed` was never let go of", || {
        tenants.delete("doomed").is_ok()
    });
    for w in writers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    closer.join().unwrap();

    // Where the node stands: each tenant's last change and its rows.
    names.retain(|n| n != "doomed");
    names.push("late".into());
    let stood: Vec<(String, u64, i64)> = names
        .iter()
        .map(|name| {
            let t = tenants.get(name).unwrap();
            let g = t.db.read().unwrap();
            (name.clone(), g.change_seq(), count(&g))
        })
        .collect();
    for (name, seq, _) in &stood {
        let probe = d.join(format!("probe-{name}.fennec"));
        until(&format!("`{name}` was not archived to {seq}"), || {
            Archive::new(root.join(name))
                .and_then(|a| a.restore(&probe, Target::End))
                .is_ok_and(|r| r.seq >= *seq)
        });
    }
    until("the archive was not told `doomed` is gone", || {
        gone(&root.join("doomed")).is_some()
    });
    // Interrupted, the archiver syncs and ends.
    assert!(ask_to_stop(&archiver));
    let ended = archiver.wait().unwrap();
    assert!(
        ended.success(),
        "{ended}: {}",
        std::fs::read_to_string(d.join("archiver.log")).unwrap_or_default()
    );

    // The node's data, gone.
    until("the tenants did not close", || {
        tenants.close_idle(Duration::ZERO);
        tenants.stats().open.is_empty()
    });
    std::fs::remove_dir_all(&node_dir).unwrap();

    let (ok, said) = fennec(&["verify", "--tenants", root.to_str().unwrap()]);
    assert!(ok, "{said}");
    assert!(said.contains("8 tenants in 8 archives, 0 failed"), "{said}");
    let out = d.join("restored");
    let (ok, said) = fennec(&[
        "restore",
        "--tenants",
        root.to_str().unwrap(),
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{said}");
    assert!(said.contains("doomed: gone from the node"), "{said}");
    assert!(
        said.contains("7 tenants restored, 1 passed over, 0 failed"),
        "{said}"
    );
    assert!(!out.join("doomed.fennec").exists());

    // Each tenant whole, to its last write; and the directory a node's.
    let restored = Tenants::new(&out).unwrap();
    for (name, seq, rows) in &stood {
        let t = restored.get(name).unwrap();
        let g = t.db.read().unwrap();
        assert_eq!((g.change_seq(), count(&g)), (*seq, *rows), "{name}");
    }
}

/// Every tenant at a moment: the node's tenants then, each as it stood.
#[test]
fn every_tenant_restores_to_a_moment() {
    let d = scratch("moment");
    let tenants = Arc::new(
        Tenants::new(d.join("node"))
            .unwrap()
            .with_replication(Replicated {
                token: REPL.into(),
                buffer: 8 << 20,
                upstream: None,
                sync_on_write: true,
            }),
    );
    let server = Server::with_tenants(
        Arc::clone(&tenants),
        Config {
            addr: "127.0.0.1:0".into(),
            sync_on_write: true,
            ..Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let a = tenants.create("a").unwrap();
    exec(&a, "create collection notes (title text, n int @hash)");
    exec(&a, "put notes {title: \"early\", n: 1}");
    let root = d.join("root");
    let archiving = || {
        fennec_in_its_group()
            .args([
                "archive",
                "--tenants",
                &url,
                root.to_str().unwrap(),
                "--token",
                REPL,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut archiver = archiving();
    let at = a.db.read().unwrap().change_seq();
    let probe = d.join("probe.fennec");
    until("`a` was not archived", || {
        Archive::new(root.join("a"))
            .and_then(|x| x.restore(&probe, Target::End))
            .is_ok_and(|r| r.seq >= at)
    });
    std::thread::sleep(Duration::from_millis(30));
    let moment = fennec_core::time::format_iso(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    );
    std::thread::sleep(Duration::from_millis(30));
    exec(&a, "put notes {title: \"late\", n: 2}");
    let b = tenants.create("b").unwrap();
    exec(&b, "create collection notes (title text, n int @hash)");
    let (a_end, b_end) = (
        a.db.read().unwrap().change_seq(),
        b.db.read().unwrap().change_seq(),
    );
    for (name, seq) in [("a", a_end), ("b", b_end)] {
        let probe = d.join(format!("probe-{name}.fennec"));
        until(&format!("`{name}` was not archived"), || {
            Archive::new(root.join(name))
                .and_then(|x| x.restore(&probe, Target::End))
                .is_ok_and(|r| r.seq >= seq)
        });
    }
    let _ = ask_to_stop(&archiver);
    assert!(archiver.wait().unwrap().success());

    let out = d.join("then");
    let (ok, said) = fennec(&[
        "restore",
        "--tenants",
        root.to_str().unwrap(),
        out.to_str().unwrap(),
        "--to",
        &moment,
    ]);
    assert!(ok, "{said}");
    assert!(said.contains("b: archived only from after then"), "{said}");
    let db = fennec_core::fs::open(out.join("a.fennec")).unwrap();
    assert_eq!((db.change_seq(), count(&db)), (at, 1));
    assert!(!out.join("b.fennec").exists());
    // A moment before the first of them: each passed over, and nothing
    // restored is a failure, as one database's restore to it is.
    let before = d.join("before");
    let (ok, said) = fennec(&[
        "restore",
        "--tenants",
        root.to_str().unwrap(),
        before.to_str().unwrap(),
        "--to",
        "2001-01-01T00:00:00Z",
    ]);
    assert!(!ok, "{said}");
    assert!(
        said.contains("0 tenants restored, 2 passed over, 0 failed")
            && said.contains("every tenant was passed over, none restored"),
        "{said}"
    );
    // A change names one tenant's: refused for all of them.
    let (ok, said) = fennec(&[
        "restore",
        "--tenants",
        root.to_str().unwrap(),
        d.join("x").to_str().unwrap(),
        "--to-change",
        "3",
    ]);
    assert!(!ok && said.contains("restored to a moment"), "{said}");

    // A tenant a power cut left half swapped where the restore goes, its
    // file gone, is met as its open meets it: an image that reads whole is
    // the tenant there, finished and said, then refused as a file there;
    // what the open refuses is refused in its words, kept byte for byte.
    // Restored over by the name, the node's next start removed it.
    let image = std::fs::read(out.join("a.fennec")).unwrap();
    for (dir, left, words) in [
        ("half-whole", &["saving"][..], "is there already"),
        ("half-two", &["beside", "compacting"][..], "never two"),
    ] {
        let into = d.join(dir);
        std::fs::create_dir_all(&into).unwrap();
        for side in left {
            std::fs::write(into.join(format!("a.fennec.{side}")), &image).unwrap();
        }
        let (ok, said) = fennec(&[
            "restore",
            "--tenants",
            root.to_str().unwrap(),
            into.to_str().unwrap(),
            "--to",
            &moment,
        ]);
        assert!(!ok && said.contains(words), "{dir}: {said}");
        if dir == "half-whole" {
            assert!(said.contains("renamed to"), "{dir}: {said}");
            assert_eq!(std::fs::read(into.join("a.fennec")).unwrap(), image);
            continue;
        }
        for side in left {
            let at = into.join(format!("a.fennec.{side}"));
            assert_eq!(std::fs::read(at).unwrap(), image, "{dir}: .{side}");
        }
        assert!(!into.join("a.fennec").exists(), "{dir}: a file made");
    }

    // The node's tenants all deleted, it holds none, and so does its
    // restore to the end: nothing there was to bring back, and nothing
    // failed. Taken for the moment before the first, it was one.
    drop((a, b));
    for name in ["a", "b"] {
        until("the tenant was not let go of", || {
            tenants.delete(name).is_ok()
        });
    }
    let mut archiver = archiving();
    until("the archive was not told both are gone", || {
        ["a", "b"].iter().all(|n| gone(&root.join(n)).is_some())
    });
    let _ = ask_to_stop(&archiver);
    assert!(archiver.wait().unwrap().success());
    let (ok, said) = fennec(&[
        "restore",
        "--tenants",
        root.to_str().unwrap(),
        d.join("left").to_str().unwrap(),
    ]);
    assert!(ok, "{said}");
    assert!(
        said.contains("0 tenants restored, 2 passed over, 0 failed")
            && !said.contains("none restored"),
        "{said}"
    );
}

/// A tenant's line restored or verified as one database's -- `fennec
/// restore <root>/<tenant>` -- says whose it is: only `--tenants` holds a
/// line to its directory's name, so one copied where another database's
/// archive was would otherwise restore without a word.
#[test]
fn a_tenants_line_restored_alone_says_whose_it_is() {
    let d = scratch("whose");
    let key_file = d.join("archive.key");
    std::fs::write(&key_file, "ab".repeat(32)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let key = fennec_archive::seal::Key::from_hex(&"ab".repeat(32)).unwrap();
    let line = d.join("root").join("acme");
    let mut db = Database::new();
    for sql in [
        "create collection notes (title text)",
        "put notes {title: \"a\"}",
    ] {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    Archive::of_tenant(&line, Some(key), "acme")
        .unwrap()
        .add_image(db.change_seq(), &db.snapshot())
        .unwrap();
    let (line, out) = (line.to_str().unwrap(), d.join("acme.fennec"));
    let (k, out) = (key_file.to_str().unwrap(), out.to_str().unwrap());
    for args in [
        &["restore", line, out, "--key-file", k][..],
        &["verify", line, "--key-file", k][..],
    ] {
        let (ok, said) = fennec(args);
        assert!(
            ok && said.contains("sealed as tenant `acme`'s archive"),
            "{args:?}: {said}"
        );
    }
    let _ = std::fs::remove_dir_all(d);
}
