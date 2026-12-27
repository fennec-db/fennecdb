//! `fennec-server --archive-to <dir>`: the server's own stream archived
//! over a loopback pair (`fennec_server::archive_self`,
//! `fennec_http::replication::serve_self`, `Archive::follow_on`).
//!
//! The process's tests hold what a user meets -- writes archived and
//! restored, as `fennec restore` restores them (`Archive::restore`), to the
//! rows the file holds; the archive going on after the server is killed and
//! started again; the last writes taken in the one shutdown; the flags
//! refused where they cannot hold. The tests in this process drive the same
//! code over pairs they hold, to cut a stream where they choose and to hold
//! an image back while the writes go on.

use crate::support::{start, start_env, tmp, Server, SIGKILL};
use fennec_archive::archive::{Archive, Own, Target};
use fennec_archive::seal::Key;
use fennec_core::prelude::*;
use fennec_http::replication::{self, fresh_id, Asking, Feed, Receiver};
use fennec_server::archive_self::pair;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Every row of `t` in the file at `path`, opened as `fennec restore`'s
/// output is.
fn rows_of(path: &Path) -> Vec<(u64, Vec<Value>)> {
    let db =
        fennec_core::fs::open_read_only(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    rows(&db)
}

fn rows(db: &Database) -> Vec<(u64, Vec<Value>)> {
    let q = fennec_ql::parse_one("get t order by id").unwrap();
    match db.query(&q, &[]) {
        Ok(r) => (r.rows().unwrap().rows.iter())
            .map(|r| (r.id, r.values.clone()))
            .collect(),
        // No collection yet: no rows.
        Err(_) => Vec::new(),
    }
}

/// The archive in `dir` restored to its end, as `fennec restore <dir>
/// <out>` restores it.
fn restored(dir: &Path, key: Option<Key>, out: &Path) -> Vec<(u64, Vec<Value>)> {
    let _ = std::fs::remove_file(out);
    let r = Archive::with_key(dir, key)
        .and_then(|a| a.restore(out, Target::End))
        .unwrap_or_else(|e| panic!("restore from {}: {e}", dir.display()));
    assert!(r.seq > 0, "the restore holds no write");
    rows_of(out)
}

/// A key file as `fennec key` writes one: 64 hexadecimal digits, its
/// owner's alone.
fn write_key(path: &Path, digits: &str) {
    std::fs::write(path, digits.repeat(32)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

/// The collection the tests write.
const MADE: &str = "create collection t (n int, s text)";

/// `n` rows of `t` from id `from`, each `size` bytes of text, in one batch.
fn put(s: &Server, from: u64, n: u64, size: usize) {
    if let Err((status, body)) = s.http().query(&puts(from, n, size)) {
        panic!("put {from}..{}: {status} {body}", from + n);
    }
}

/// The statement putting them.
fn puts(from: u64, n: u64, size: usize) -> String {
    let text = "x".repeat(size);
    let docs: Vec<String> = (from..from + n)
        .map(|id| format!("{{id: {id}, n: {id}, s: '{text}'}}"))
        .collect();
    format!("put t [{}]", docs.join(", "))
}

/// A server writes; it is stopped; the archive restores to the rows the
/// file holds, the last writes among them. Under `--sync 60000` nothing is
/// on disk before the shutdown, so its stream sends the archive nothing
/// before it either: every row restored was synced, sent and archived in
/// the one shutdown, before the exit, and the archive's thread ended in it.
/// Mutations: `stop_archive` cutting the stream without the database's
/// flush first, or without waiting for the archive to take it, restores no
/// row.
#[test]
fn the_last_writes_are_archived_in_the_one_shutdown() {
    for sealed in [false, true] {
        let tag = if sealed { "sealed" } else { "plain" };
        let file = tmp("archive-self-stop", &format!("{tag}.fennec"));
        let dir = tmp("archive-self-stop", &format!("{tag}-archive"));
        let key_file = tmp("archive-self-stop", &format!("{tag}.key"));
        let key = sealed.then(|| {
            write_key(&key_file, "ab");
            Key::from_file(&key_file).unwrap()
        });
        let (f, d, k) = (
            file.to_str().unwrap(),
            dir.to_str().unwrap(),
            key_file.to_str().unwrap(),
        );
        let mut args = vec!["--file", f, "--archive-to", d, "--sync", "60000"];
        if sealed {
            args.extend(["--archive-key-file", k]);
        }
        let s = start(&args);
        assert!(
            s.logged("archiving: into", Duration::from_secs(10)),
            "{tag}"
        );
        s.http().run(MADE);
        put(&s, 1, 50, 100);
        s.http().run("set t {n: 0} where id <= 10");
        s.http().run("del t where id > 45");
        let (code, log) = s.terminate();
        assert_eq!(code, 0, "{tag}:\n{log}");
        assert!(log.contains("stopped at change"), "{tag}:\n{log}");
        let file_rows = rows_of(&file);
        assert_eq!(file_rows.len(), 45, "{tag}");
        let out = tmp("archive-self-stop", &format!("{tag}-restored.fennec"));
        assert_eq!(restored(&dir, key, &out), file_rows, "{tag}:\n{log}");
    }
}

/// A server killed with writes on its disk is started again: its archive
/// goes on from where its disk stands -- the records its file holds, each
/// timed, sent from the file -- and restores to every row, those of both
/// runs, with no image but the first. Mutation: the file left on the
/// root's history (`settle_history` not told of `--archive-to`), which
/// proves nothing past change 0: the restarted server sends its archive an
/// image the archive refuses as another database's, and stops (exit 1).
#[test]
fn a_killed_servers_archive_goes_on_from_where_it_stands() {
    let file = tmp("archive-self-kill", "data.fennec");
    let dir = tmp("archive-self-kill", "archive");
    let (f, d) = (file.to_str().unwrap(), dir.to_str().unwrap());
    let args = ["--file", f, "--archive-to", d, "--sync", "always"];
    let s = start(&args);
    s.http().run(MADE);
    for k in 0..10 {
        put(&s, k * 10 + 1, 10, 100);
    }
    // Every write was durable as it was answered; once the archive holds
    // them, the server is killed with no shutdown.
    let probe = tmp("archive-self-kill", "probe.fennec");
    wait_for(Duration::from_secs(20), || {
        let _ = std::fs::remove_file(&probe);
        Archive::new(&dir)
            .and_then(|a| a.restore(&probe, Target::End))
            .is_ok_and(|_| rows_of(&probe).len() == 100)
    });
    put(&s, 101, 20, 100);
    let (_, log) = s.signal(SIGKILL);
    let s = start(&args);
    put(&s, 121, 30, 100);
    let (code, log2) = s.terminate();
    assert_eq!(code, 0, "{log}\n{log2}");
    // Gone on from the file's records, each timed, never from an image
    // where the file keeps its records' times (64-bit Unix).
    if cfg!(all(unix, target_pointer_width = "64")) {
        assert_eq!(images(&dir).len(), 1, "{log}\n{log2}");
    }
    let file_rows = rows_of(&file);
    assert_eq!(file_rows.len(), 150);
    let out = tmp("archive-self-kill", "restored.fennec");
    assert_eq!(restored(&dir, None, &out), file_rows, "{log}\n{log2}");
}

/// A server told to archive into another database's archive stops (1), the
/// archive as it was, wherever its file stands: past that archive's end its
/// image was taken as the database going on.
#[test]
fn a_server_is_refused_another_databases_archive() {
    let tag = "archive-self-other";
    let (file, other) = (tmp(tag, "data.fennec"), tmp(tag, "other.fennec"));
    let dir = tmp(tag, "archive");
    let (f, o, d) = (
        file.to_str().unwrap(),
        other.to_str().unwrap(),
        dir.to_str().unwrap(),
    );
    let s = start(&["--file", f, "--archive-to", d]);
    s.http().run(MADE);
    put(&s, 1, 5, 10);
    let (code, log) = s.terminate();
    assert_eq!(code, 0, "{log}");
    let whole = || -> Vec<(String, Vec<u8>)> {
        let mut all: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name().into_string().unwrap(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect();
        all.sort();
        all
    };
    let before = whole();
    let s = start(&["--file", o]);
    s.http().run(MADE);
    for id in 1..20 {
        put(&s, id, 1, 10);
    }
    s.terminate();
    let mut s = start(&["--file", o, "--archive-to", d]);
    let (code, log) = s.exited(Duration::from_secs(30)).expect("it went on");
    assert_eq!(code, 1, "{log}");
    assert!(
        log.contains(": it is another database, and this archive holds one; archive it into"),
        "{log}"
    );
    assert!(whole() == before, "a refusal changed the archive");
}

/// A start refused: its flags, its environment and what it says.
type Refused<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], &'a str);

/// What a server refuses with the flags (2), before it opens or makes
/// anything: each archive flag without `--archive-to`, a bucket, a node, no
/// file, `--sync off`, an empty key file, and a file where the archive's
/// directory goes or one it is in, which was met once the database was made.
#[test]
fn archive_flags_are_refused_where_they_cannot_hold() {
    let file = tmp("archive-self-flags", "data.fennec");
    let dir = tmp("archive-self-flags", "archive");
    let node = tmp("archive-self-flags", "node");
    let plain = tmp("archive-self-flags", "plain");
    std::fs::write(&plain, b"not an archive").unwrap();
    let under = plain.join("archive");
    let (f, d, n) = (
        file.to_str().unwrap(),
        dir.to_str().unwrap(),
        node.to_str().unwrap(),
    );
    let (p, u) = (plain.to_str().unwrap(), under.to_str().unwrap());
    let no_directory = format!("{p} is there, and is no directory");
    let cases: [Refused; 10] = [
        (
            &["--file", f, "--archive-keep", "7d"],
            &[],
            "--archive-keep belongs to --archive-to",
        ),
        (
            &["--file", f, "--archive-image-every", "1h"],
            &[],
            "--archive-image-every belongs",
        ),
        (
            &["--file", f, "--archive-key-file", f],
            &[],
            "--archive-key-file belongs",
        ),
        // A bucket's address held to its form before anything is opened
        // (tests/bucket_home.rs holds the rest of a bucket's flags).
        (
            &["--file", f, "--archive-to", "s3://b/p"],
            &[],
            "a bucket is named by",
        ),
        (
            &["--dir", n, "--archive-to", d],
            &[],
            "fennec archive --tenants",
        ),
        (&["--archive-to", d], &[], "give --file"),
        (
            &["--file", f, "--archive-to", d, "--sync", "off"],
            &[],
            "--sync off",
        ),
        (
            &["--file", f, "--archive-to", d],
            &[("FENNEC_KEY_FILE", "")],
            "the key file is empty",
        ),
        (&["--file", f, "--archive-to", p], &[], &no_directory),
        (&["--file", f, "--archive-to", u], &[], &no_directory),
    ];
    let lock = std::path::PathBuf::from(format!("{f}.lock"));
    for (args, env, said) in cases {
        let (code, log) = crate::support::ended(
            crate::support::command_env(&[&["--http", "127.0.0.1:0"], args].concat(), env),
            Duration::from_secs(30),
        );
        assert_eq!(code, 2, "{args:?}:\n{log}");
        assert!(log.contains(said), "{args:?} said:\n{log}");
        let made = file.exists() || lock.exists() || dir.exists();
        assert!(!made, "{args:?} made a file");
    }
    assert_eq!(std::fs::read(&plain).unwrap(), b"not an archive");
    // The key read is the user's own file: refused by name where unreadable.
    let missing = tmp("archive-self-flags", "missing.key");
    let m = missing.to_str().unwrap();
    let (code, log) = crate::support::ended(
        crate::support::command(&[
            "--http",
            "127.0.0.1:0",
            "--file",
            f,
            "--archive-to",
            d,
            "--archive-key-file",
            m,
        ]),
        Duration::from_secs(30),
    );
    assert_eq!(code, 2, "{log}");
    assert!(log.contains("--archive-key-file"), "{log}");
}

/// A server's flags taken: the archive's durations and its key from
/// `FENNEC_KEY_FILE`, which seals it -- read back only with the key.
#[test]
fn the_key_is_read_from_fennec_key_file() {
    let file = tmp("archive-self-env", "data.fennec");
    let dir = tmp("archive-self-env", "archive");
    let key_file = tmp("archive-self-env", "env.key");
    write_key(&key_file, "cd");
    let (f, d) = (file.to_str().unwrap(), dir.to_str().unwrap());
    let s = start_env(
        &[
            "--file",
            f,
            "--archive-to",
            d,
            "--archive-image-every",
            "6h",
            "--archive-keep",
            "7d",
            "--sync",
            "always",
        ],
        &[("FENNEC_KEY_FILE", key_file.to_str().unwrap())],
    );
    s.http().run(MADE);
    put(&s, 1, 5, 10);
    let (code, log) = s.terminate();
    assert_eq!(code, 0, "{log}");
    let out = tmp("archive-self-env", "restored.fennec");
    assert!(Archive::new(&dir)
        .and_then(|a| a.restore(&out, Target::End))
        .is_err());
    let key = Key::from_file(&key_file).unwrap();
    assert_eq!(restored(&dir, Some(key), &out), rows_of(&file));
}

// ------------------------------------------------- in this process

/// A database with its feed, as `fennec-server --archive-to` opens its
/// file, and a write as a client makes one: executed, then synced, which
/// sends it to the stream.
struct Live {
    db: Arc<RwLock<Database>>,
    feed: Arc<Feed>,
}

impl Live {
    fn open(path: &Path) -> Live {
        let (mut db, feed) = replication::open(path.to_str().unwrap(), 64 << 20).unwrap();
        // A history of its own, as `settle_history` gives an archived file.
        db.fork(fresh_id()).unwrap();
        db.execute(&fennec_ql::parse_one(MADE).unwrap()).unwrap();
        db.sync().unwrap();
        Live {
            db: Arc::new(RwLock::new(db)),
            feed,
        }
    }

    fn exec(&self, sql: &str) {
        let durable = {
            let mut g = self.db.write().unwrap();
            g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
            g.flush().unwrap()
        };
        if let Some(d) = durable {
            d().unwrap();
        }
    }

    fn put(&self, from: u64, n: u64, size: usize) {
        self.exec(&puts(from, n, size));
    }

    fn seq(&self) -> u64 {
        self.db.read().unwrap().change_seq()
    }
}

/// The server's own streams as `archive_self` opens them -- a pair, its
/// server's end fed by `serve_self` -- each counted, the writes' kept to be
/// cut, and an image's passed through a relay `held` holds back.
struct Streams {
    live: Arc<Live>,
    opened: AtomicUsize,
    /// The writes' stream's two ends: the archive's and the server's.
    writes: Mutex<Option<(Arc<TcpStream>, TcpStream)>>,
    held: Arc<AtomicBool>,
}

impl Streams {
    fn new(live: &Arc<Live>) -> Streams {
        Streams {
            live: Arc::clone(live),
            opened: AtomicUsize::new(0),
            writes: Mutex::new(None),
            held: Arc::new(AtomicBool::new(false)),
        }
    }

    fn open(&self, asking: Asking) -> std::io::Result<Receiver> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let (theirs, ours) = pair()?;
        let server = theirs.try_clone()?;
        let (db, feed) = (Arc::clone(&self.live.db), Arc::clone(&self.live.feed));
        std::thread::spawn(move || replication::serve_self(theirs, &db, &feed, asking));
        if !asking.alone {
            let rx = Receiver::of_own(ours)?;
            *self.writes.lock().unwrap() = Some((rx.handle(), server));
            return Ok(rx);
        }
        // The image's bytes through a relay that passes none while held.
        let (into, out) = pair()?;
        let held = Arc::clone(&self.held);
        std::thread::spawn(move || relay(ours, into, &held));
        Receiver::of_own(out)
    }

    /// Cuts the writes' stream the archive reads now: both its ends, as
    /// the shutdown's `Cuts` does -- on Windows a read waiting on the
    /// archive's end alone goes on waiting when that end is shut. Neither
    /// shutdown's answer is read, as `Cuts` reads none: on macOS the
    /// second can find the pair torn down by the first (`ENOTCONN`), which
    /// failed CI's `test (macos-latest)` and 4 of 80 runs on a Mac.
    fn cut(&self) {
        if let Some((ours, theirs)) = self.writes.lock().unwrap().take() {
            let _ = theirs.shutdown(Shutdown::Both);
            let _ = ours.shutdown(Shutdown::Both);
        }
    }
}

/// Bytes from `from` to `to`, none past the first 16 KiB -- the head, the
/// hello and the image's start -- while `held`: the image is being taken,
/// its side file open, when it stops.
fn relay(mut from: TcpStream, mut to: TcpStream, held: &AtomicBool) {
    let mut buf = vec![0u8; 16 << 10];
    let mut passed = 0;
    loop {
        while passed >= buf.len() && held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
                passed += n;
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

fn wait_for(within: Duration, done: impl FnMut() -> bool) {
    assert!(waited(within, done), "not within {within:?}");
}

/// Whether `done` came within `within`, looked at every 10 ms.
fn waited(within: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// `Archive::follow_on` on a thread of its own over `streams`, its report's
/// lines kept.
struct Following {
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<Vec<String>>>,
    done: std::thread::JoinHandle<std::io::Result<()>>,
    own: Arc<Own>,
}

fn follow(dir: &Path, streams: &Arc<Streams>, own: Own) -> Following {
    let stop = Arc::new(AtomicBool::new(false));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let own = Arc::new(own);
    let (s, l, o, streams, dir) = (
        Arc::clone(&stop),
        Arc::clone(&lines),
        Arc::clone(&own),
        Arc::clone(streams),
        dir.to_path_buf(),
    );
    let done = std::thread::spawn(move || {
        let open = |a: Asking| streams.open(a);
        let report = |line: &str| l.lock().unwrap().push(line.to_string());
        Archive::new(&dir)?.follow_on(&open, Some(&o), &s, &report)
    });
    Following {
        stop,
        lines,
        done,
        own,
    }
}

impl Following {
    fn finish(self, streams: &Streams) -> Vec<String> {
        self.stop.store(true, Ordering::SeqCst);
        streams.cut();
        self.done.join().unwrap().unwrap();
        let lines = self.lines.lock().unwrap().clone();
        lines
    }

    fn said(&self, what: &str) -> bool {
        self.lines.lock().unwrap().iter().any(|l| l.contains(what))
    }

    /// [`wait_for`], whose timeout names `what` was waited for and the
    /// archive's last error -- an image's or a stream's, each said with
    /// its error -- and its last line: on Windows CI one wait in
    /// `an_image_by_bytes_lets_the_writes_go_on` once ran out saying no
    /// more than its time.
    fn wait(&self, what: &str, within: Duration, done: impl FnMut() -> bool) {
        if waited(within, done) {
            return;
        }
        let lines = self.lines.lock().unwrap().clone();
        let error = (lines.iter().rev()).find(|l| {
            l.starts_with("no image taken")
                || l.starts_with("nothing let go")
                || l.ends_with("; connecting again")
        });
        panic!(
            "{what}: not within {within:?}; the archive's last error: {}; its last line: {}",
            error.map_or("none", |e| e.as_str()),
            lines.last().map_or("none", |l| l.as_str()),
        );
    }
}

/// The images' changes in `dir`, from their names.
fn images(dir: &Path) -> Vec<u64> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<u64> = (entries.flatten())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("image-")?.strip_suffix(".fennec")?;
            rest.split('-').next()?.parse().ok()
        })
        .collect();
    out.sort_unstable();
    out
}

/// Whether an image's side file is in `dir`: one being taken.
fn taking(dir: &Path) -> bool {
    (std::fs::read_dir(dir).into_iter().flatten().flatten()).any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.starts_with("image-") && name.ends_with(".tmp")
    })
}

fn dir_of(name: &str) -> PathBuf {
    let d = tmp("archive-self-in", name);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The writes' stream cut under the archive goes on: it is opened again
/// where the archive stands, and every write -- before the cut, during the
/// reconnect, after it -- is archived once. Mutation: `follow_loop`
/// returning at a stream's error rather than connecting again leaves the
/// writes after the cut out, and the restore short.
#[test]
fn the_stream_is_opened_again_after_a_cut() {
    let d = dir_of("cut");
    let live = Arc::new(Live::open(&d.join("data.fennec")));
    let streams = Arc::new(Streams::new(&live));
    let archive = d.join("archive");
    let f = follow(
        &archive,
        &streams,
        Own::new(Duration::from_secs(3600), None),
    );
    live.put(1, 20, 50);
    wait_for(Duration::from_secs(20), || f.own.at() == live.seq());
    let first = streams.opened.load(Ordering::SeqCst);
    streams.cut();
    live.put(21, 20, 50);
    wait_for(Duration::from_secs(20), || f.own.at() == live.seq());
    assert!(streams.opened.load(Ordering::SeqCst) > first);
    live.put(41, 20, 50);
    wait_for(Duration::from_secs(20), || f.own.at() == live.seq());
    let lines = f.finish(&streams);
    assert!(
        lines.iter().any(|l| l.contains("connecting again")),
        "{lines:?}"
    );
    let want = rows(&live.db.read().unwrap());
    assert_eq!(want.len(), 60);
    assert_eq!(restored(&archive, None, &d.join("restored.fennec")), want);
    Archive::new(&archive).unwrap().verify().unwrap();
}

/// A durable write never waits for the server's own archive: both ends
/// of its stream are the server's, so a write it was sent is kept by
/// nothing a crash spares. Once the archive took the writes -- its stream
/// sending them, past its hello -- a wait for a write no stream has sent
/// returns with no stream waited out. Mutation: the own stream counted
/// among the senders (`Feed::sending_standby` for it too) times that wait
/// out.
#[test]
fn a_durable_write_waits_for_no_stream_of_its_own() {
    let d = dir_of("unwaited");
    let live = Arc::new(Live::open(&d.join("data.fennec")));
    let streams = Arc::new(Streams::new(&live));
    let f = follow(
        &d.join("archive"),
        &streams,
        Own::new(Duration::from_secs(3600), None),
    );
    live.put(1, 20, 50);
    wait_for(Duration::from_secs(20), || f.own.at() == live.seq());
    let before = live.feed.waited_out();
    live.feed.wait_sent(u64::MAX, Duration::from_millis(200));
    assert_eq!(live.feed.waited_out(), before);
    f.finish(&streams);
}

/// An image by bytes: once the writes since the last outweigh it (a
/// mebibyte at least), one is taken on a stream of its own, and while it
/// is held back the writes' segments go on -- the archive reaches every
/// later write before the image lands. Mutations: `Own::due` without its
/// bytes takes no image within the hour's period; the writes' batches and
/// the image's `put_with` under one lock -- the image taken as the writes'
/// own thread would take it -- hold the writes back with the image.
#[test]
fn an_image_by_bytes_lets_the_writes_go_on() {
    let d = dir_of("bytes");
    let live = Arc::new(Live::open(&d.join("data.fennec")));
    let streams = Arc::new(Streams::new(&live));
    let archive = d.join("archive");
    let f = follow(
        &archive,
        &streams,
        Own::new(Duration::from_secs(3600), None),
    );
    let within = Duration::from_secs(20);
    f.wait("the first image", within, || images(&archive).len() == 1);
    streams.held.store(true, Ordering::SeqCst);
    // An image is due by the bytes of the last of these, the one past a
    // mebibyte: with one more behind it, an image taken of the write that
    // crossed it was one change short of `due`, under load.
    for k in 0..11 {
        live.put(k * 10 + 1, 10, 10_000);
    }
    let due = live.seq();
    f.wait("the writes the image is due by", within, || {
        f.own.at() == due
    });
    // The image is being taken, its side file open, and held: the writes
    // after it are archived meanwhile, and no image lands.
    f.wait("the image's side file", within, || taking(&archive));
    live.put(500, 10, 10);
    f.wait(
        "a write while the image is held",
        Duration::from_secs(5),
        || f.own.at() == live.seq(),
    );
    assert_eq!(images(&archive).len(), 1, "an image landed while held");
    streams.held.store(false, Ordering::SeqCst);
    // A failed image is tried again a minute on (`IMAGE_RETRY`), past this
    // wait: its error is in the panic.
    f.wait("the image by bytes", within, || images(&archive).len() == 2);
    assert!(images(&archive)[1] >= due);
    // Said once the image is there, after its rename: on Windows a flush
    // of the file comes between (`renamed`), which this read raced.
    f.wait("the image's line", within, || {
        f.said("the writes since the last outweighed it")
    });
    live.put(600, 10, 10);
    f.wait("a write after the image", within, || {
        f.own.at() == live.seq()
    });
    f.finish(&streams);
    let want = rows(&live.db.read().unwrap());
    assert_eq!(restored(&archive, None, &d.join("restored.fennec")), want);
    Archive::new(&archive).unwrap().verify().unwrap();
}

/// An image by the period: writes far below a mebibyte, and once
/// `--archive-image-every` has passed since the last image, one is taken;
/// none while no write came after the last. Mutation: `Own::due` without
/// its period takes none.
#[test]
fn an_image_by_the_period_once_writes_came() {
    let d = dir_of("period");
    let live = Arc::new(Live::open(&d.join("data.fennec")));
    let streams = Arc::new(Streams::new(&live));
    let archive = d.join("archive");
    let f = follow(&archive, &streams, Own::new(Duration::from_secs(1), None));
    wait_for(Duration::from_secs(20), || images(&archive).len() == 1);
    // No write since: no image, however long.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(images(&archive).len(), 1);
    live.put(1, 5, 10);
    wait_for(Duration::from_secs(20), || images(&archive).len() == 2);
    wait_for(Duration::from_secs(20), || {
        f.said("--archive-image-every passed since the last")
    });
    live.put(6, 5, 10);
    wait_for(Duration::from_secs(20), || f.own.at() == live.seq());
    f.finish(&streams);
    let want = rows(&live.db.read().unwrap());
    assert_eq!(restored(&archive, None, &d.join("restored.fennec")), want);
}
