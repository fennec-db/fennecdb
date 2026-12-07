//! A server killed without its shutdown -- a crash -- against a real
//! process: the next one opens its file without linking the vectors the
//! crash left out of the graph, and links them beside its queries.
//!
//! The graph is written only by a checkpoint, and a server checkpoints on
//! its way down. Killed, it leaves every vector it took since in the file's
//! tail; linked at the open, they kept the port closed for as long as they
//! took -- 56.6 s at 100 000 x 768 for a graph never checkpointed.

use crate::support::{column, count, start, tmp, Http, SIGKILL, SIGTERM};
use std::time::Duration;

/// A vector for row `i`, spread over the sphere and the same every run.
fn vector(i: u32) -> String {
    let mut x = i.wrapping_mul(0x9E37_79B9) | 1;
    let parts: Vec<String> = (0..8)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            format!("{:.4}", (x % 20_000) as f32 / 10_000.0 - 1.0)
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

fn ids(c: &mut Http, q: &str) -> Vec<String> {
    column(&c.run(q), "id")
}

#[test]
fn a_killed_server_links_its_vectors_after_the_open() {
    let path = tmp("crash", "killed.fennec");
    let file = path.to_str().unwrap();
    let first = start(&["--file", file, "--sync", "always"]);
    let mut c = first.http();
    c.run("create collection t (e vector<8> @hnsw(cosine, m=8))");
    for block in 0..20 {
        let rows: Vec<String> = (0..100)
            .map(|i| format!("{{e: {}}}", vector(block * 100 + i)))
            .collect();
        c.run(&format!("put t [{}]", rows.join(", ")));
    }
    drop(c);
    // Every write is on disk; the graph never is.
    let (_, log) = first.signal(SIGKILL);
    assert!(!log.contains("checkpoint written"), "{log}");

    let second = start(&["--file", file]);
    let mut c = second.http();
    let mut found = 0;
    for q in 0..20 {
        let v = vector(10_000 + q);
        let ann = ids(&mut c, &format!("get t select id near e {v} limit 10"));
        let exact = ids(
            &mut c,
            &format!("get t select id near e {v} exact limit 10"),
        );
        assert_eq!(exact.len(), 10);
        found += ann.iter().filter(|id| exact.contains(id)).count();
    }
    assert!(found >= 190, "recall {found}/200");
    assert!(
        second.logged("2000 vectors linked in", Duration::from_secs(60)),
        "linking never finished:\n{}",
        second.log.lock().unwrap()
    );
    let log = second.log.lock().unwrap().clone();
    assert!(
        log.contains("linking 2000 vectors into the graph beside the queries"),
        "{log}"
    );
    drop(c);

    // Linked, the shutdown's checkpoint writes the whole graph, and the
    // next open has nothing to link.
    let (_, log) = second.signal(SIGTERM);
    assert!(log.contains("checkpoint written"), "{log}");
    let db = fennec_core::fs::open_serving(&path, true, Box::new(Ok)).expect("reopen");
    assert_eq!(db.unlinked(), 0);
}

/// What a process writing the file left beside it as it ended -- a
/// compact's image, a `.save`'s -- goes as the next server opens the file,
/// a line in its log for each, naming it and its size: nothing else said a
/// file as large as the database went, or that one had been there. One
/// with a lock file beside it, a database a user named so, stays, and the
/// log says so.
#[test]
fn a_server_logs_what_a_crash_left_beside_its_file_as_it_removes_it() {
    let path = tmp("crash", "left.fennec");
    let file = path.to_str().unwrap();
    // The file there: beside a name gone, a side file is the open's to
    // judge (`a_server_finishes_the_swap_a_cut_left_half_done`).
    drop(fennec_core::fs::open(&path).unwrap());
    let (beside, saving) = (format!("{file}.beside"), format!("{file}.saving"));
    std::fs::write(&beside, vec![7u8; 4096]).unwrap();
    std::fs::write(&saving, b"part of a .save").unwrap();
    let named = format!("{file}.compacting");
    std::fs::write(&named, b"a database a user named so").unwrap();
    std::fs::write(format!("{named}.lock"), b"").unwrap();
    let server = start(&["--file", file]);
    let log = server.log.lock().unwrap().clone();
    for (name, bytes) in [(&beside, 4096), (&saving, 15)] {
        let line = format!(
            "{name}: removed, {bytes} bytes a process writing {file} left beside it as it ended"
        );
        assert!(log.contains(&line), "{line}\n{log}");
        assert!(!std::path::Path::new(name).exists(), "{name} left");
    }
    let line = format!(
        "{named}: kept: a lock file beside it, as a database of that name has; \
         26 bytes beside {file}, to delete with its lock if it is no database"
    );
    assert!(log.contains(&line), "{line}\n{log}");
    assert!(std::path::Path::new(&named).exists(), "{named} removed");
    let (_, log) = server.signal(SIGTERM);
    assert_eq!(log.matches(": removed, ").count(), 2, "{log}");
    assert_eq!(log.matches(": kept: ").count(), 1, "{log}");
}

/// NTFS logs a rename over a file other handles hold open in two steps: a
/// power cut between them, on a disk that kept the order of its writes,
/// left the file's name gone and a compact's whole image beside it, and
/// fennec-server 0.2.0's open made an empty database there and removed the
/// image, `get` answering 404 (the Windows power-cut rig, run 47729852024).
/// A server started over that state renames the image in, says so in its
/// log, and serves every write; a node over a tenant so does the same
/// before it lists its tenants. Built by hand here: the file a compact
/// rewrote, the writes after it appended, moved to the compact's side name.
#[test]
fn a_server_finishes_the_swap_a_cut_left_half_done() {
    const ADMIN: &str = "admin-token";
    let said = |image: &str, file: &str, bytes: u64| {
        format!(
            "{image}: renamed to {file}, which was not there: the swap a cut left half done, \
             finished with its image, {bytes} bytes read whole"
        )
    };
    let path = tmp("crash", "half.fennec");
    let file = path.to_str().unwrap();
    let first = start(&["--file", file, "--sync", "always"]);
    let mut c = first.http();
    c.run("create collection t (n int)");
    for n in 0..30 {
        c.run(&format!("put t {{n: {n}}}"));
        if n == 19 {
            c.run("compact");
        }
    }
    drop(c);
    let _ = first.signal(SIGKILL);
    let image = format!("{file}.beside");
    std::fs::rename(&path, &image).unwrap();
    let bytes = std::fs::metadata(&image).unwrap().len();
    let second = start(&["--file", file]);
    let log = second.log.lock().unwrap().clone();
    let line = said(&image, file, bytes);
    assert!(log.contains(&line), "{line}\n{log}");
    assert!(!std::path::Path::new(&image).exists(), "the image left");
    assert_eq!(count(&second.http().run("get t count")), 30, "the writes");
    let _ = second.signal(SIGTERM);

    let dir = tmp("crash", "half-node");
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    let node = start(&["--admin-token", ADMIN, "--dir", d]);
    let created = node
        .http()
        .with_token(ADMIN)
        .ask("PUT", "/_admin/tenants/acme", "");
    assert_eq!(created.status, 201, "{}", created.body);
    let mut c = node.http();
    let run = |c: &mut Http, q: &str| {
        c.query_at("/t/acme", q)
            .unwrap_or_else(|e| panic!("{q}: {e:?}"))
    };
    run(&mut c, "create collection t (n int)");
    for n in 0..30 {
        run(&mut c, &format!("put t {{n: {n}}}"));
        if n == 19 {
            run(&mut c, "compact");
        }
    }
    drop(c);
    let _ = node.signal(SIGTERM);
    let tenant = dir.join("acme.fennec");
    let image = dir.join("acme.fennec.beside");
    std::fs::rename(&tenant, &image).unwrap();
    let bytes = std::fs::metadata(&image).unwrap().len();
    let node = start(&["--admin-token", ADMIN, "--dir", d]);
    let log = node.log.lock().unwrap().clone();
    let line = said(image.to_str().unwrap(), tenant.to_str().unwrap(), bytes);
    assert!(log.contains(&line), "{line}\n{log}");
    let mut c = node.http();
    assert_eq!(
        count(&run(&mut c, "get t count")),
        30,
        "the tenant's writes"
    );
    drop(c);
    let _ = node.signal(SIGTERM);
    let _ = std::fs::remove_dir_all(&dir);
}
