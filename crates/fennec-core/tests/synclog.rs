//! The sync log (`synclog.rs`): what a sync made durable through it is the
//! file's again after the machine lost it, mapped or read; and a log is
//! applied to its own file alone, once.
//!
//! A crash of the machine is the process's end with no close
//! (`std::mem::forget`, which leaves the log as a crash would) and the file
//! cut back to where its last fsync of its own left it: the start of the
//! log's generation, which the log's header names.

#![cfg(all(feature = "std-fs", unix))]

use fennec_core::fs;
use fennec_core::prelude::*;
use std::path::{Path, PathBuf};

fn run(db: &mut Database, text: &str) {
    for stmt in fennec_ql::parse(text).unwrap() {
        db.execute(&stmt).unwrap();
    }
}

fn durable(db: &mut Database) {
    if let Some(d) = db.flush().unwrap() {
        d().unwrap();
    }
}

fn count(db: &mut Database) -> usize {
    let stmt = fennec_ql::parse_one("get t").unwrap();
    match db.query(&stmt, &[]).unwrap() {
        Response::Rows(rs) => rs.rows.len(),
        _ => unreachable!(),
    }
}

fn log_of(path: &Path) -> PathBuf {
    fs::beside(path, "sync")
}

/// Where the file stood synced when the log's generation began, from its
/// header (`synclog::Header`): `None` with no log, or none in force.
fn base(path: &Path) -> Option<u64> {
    let log = std::fs::read(log_of(path)).ok()?;
    (log.get(..8)? == b"FENECSYN").then(|| u64::from_le_bytes(log[24..32].try_into().unwrap()))
}

/// The process ends with no close, and the machine with it: the file keeps
/// what its own fsync covered, and `into` bytes of what came after.
fn power_loss(db: Database, path: &Path, into: u64) -> u64 {
    std::mem::forget(db);
    let at = base(path).expect("a log in force");
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_len(at + into).unwrap();
    at
}

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        fs::keep_sync_log(true);
        let d = std::env::temp_dir().join(format!("fennecdb-synclog-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        fs::keep_sync_log(false);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The writes a sync made durable through the log are the file's again
/// after the machine lost them from it -- cut off, or cut through a
/// record -- whether the file is mapped or read; a write made after the
/// last sync is not. A clean close syncs the file and removes the log, and
/// a compact's rename leaves none beside the new file.
#[test]
fn the_sync_log_gives_back_what_the_machine_lost() {
    let dir = Dir::new("lost");
    let path = dir.0.join("db.fennec");
    for (mapped, cut_into) in [(true, 0), (false, 0), (true, 7), (false, 3)] {
        let _ = std::fs::remove_file(&path);
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        run(&mut db, "create collection t (n int)");
        // The first sync fsyncs the file and begins the log there.
        durable(&mut db);
        for i in 0..50 {
            run(&mut db, &format!("put t {{n: {i}}}"));
            durable(&mut db);
        }
        let whole = std::fs::read(&path).unwrap();
        run(&mut db, "put t {n: 99}");
        db.write_out().unwrap();
        let at = power_loss(db, &path, cut_into);
        assert!((whole.len() as u64) > at);
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        assert_eq!(count(&mut db), 50, "mapped {mapped}, cut {cut_into}");
        assert_eq!(
            crate::unforked(std::fs::read(&path).unwrap(), &whole),
            whole
        );
        // Written on, the log begins again where the file stands.
        run(&mut db, "put t {n: 100}");
        durable(&mut db);
        run(&mut db, "put t {n: 101}");
        durable(&mut db);
        drop(db);
        assert!(!log_of(&path).exists(), "a clean close removes the log");
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        assert_eq!(count(&mut db), 52);
        // A compact renames another file over this one.
        durable(&mut db);
        run(&mut db, "put t {n: 102}");
        durable(&mut db);
        assert!(log_of(&path).exists());
        run(&mut db, "compact t");
        assert!(!log_of(&path).exists(), "the rename leaves no log beside");
        run(&mut db, "put t {n: 103}");
        durable(&mut db);
        run(&mut db, "put t {n: 104}");
        durable(&mut db);
        power_loss(db, &path, 0);
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        assert_eq!(count(&mut db), 55);
        drop(db);
    }
}

/// A reader that writes nothing -- a read-only open, `fennec verify`'s check
/// -- reads the writes the log holds and the file lost as an open to write
/// would, writing neither the file nor the log: read as the file stood, the
/// last durable writes were a torn tail, or damage their sums refused.
#[test]
fn a_reader_that_writes_nothing_reads_the_log() {
    let dir = Dir::new("reader");
    let path = dir.0.join("db.fennec");
    for cut_into in [0, 7] {
        let _ = std::fs::remove_file(&path);
        let mut db = fs::open(&path).unwrap();
        run(&mut db, "create collection t (n int)");
        durable(&mut db);
        for i in 0..50 {
            run(&mut db, &format!("put t {{n: {i}}}"));
            durable(&mut db);
        }
        let whole = std::fs::read(&path).unwrap();
        power_loss(db, &path, cut_into);
        let lost = std::fs::read(&path).unwrap();
        let log = std::fs::read(log_of(&path)).unwrap();
        let read = fs::read_with_sync_log(&path)
            .unwrap()
            .expect("the log's writes");
        assert_eq!(read, whole, "cut {cut_into}");
        assert_eq!(
            fennec_core::engine::check_records(&read).unwrap(),
            fennec_core::engine::check_records(&whole).unwrap()
        );
        let mut db = fs::open_read_only(&path).unwrap();
        assert_eq!(count(&mut db), 50, "cut {cut_into}");
        drop(db);
        assert_eq!(std::fs::read(&path).unwrap(), lost, "the file as it was");
        assert_eq!(std::fs::read(log_of(&path)).unwrap(), log, "the log too");
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), 50);
        drop(db);
        assert_eq!(fs::read_with_sync_log(&path).unwrap(), None, "applied");
    }
}

/// A log full of entries has the file fsynced and begins a generation from
/// there; a machine lost after it gets back what the new one holds.
#[test]
fn a_full_log_begins_again_from_the_file() {
    let dir = Dir::new("full");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int, s text)");
    durable(&mut db);
    run(&mut db, "put t {n: -1}");
    durable(&mut db);
    let first = base(&path).unwrap();
    let text = "x".repeat(1000);
    for i in 0..400 {
        run(&mut db, &format!("put t {{n: {i}, s: \"{text}\"}}"));
        durable(&mut db);
    }
    let later = base(&path).unwrap();
    assert!(
        later > first,
        "the log filled and began again: {first} -> {later}"
    );
    let whole = std::fs::read(&path).unwrap();
    power_loss(db, &path, 100);
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 401);
    assert_eq!(
        crate::unforked(std::fs::read(&path).unwrap(), &whole),
        whole
    );
}

/// A sync holding more than an entry takes fsyncs the file itself, and the
/// log begins after it.
#[test]
fn a_sync_past_an_entry_fsyncs_the_file() {
    let dir = Dir::new("big");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int, s text)");
    durable(&mut db);
    run(&mut db, "put t {n: -1}");
    durable(&mut db);
    let first = base(&path).unwrap();
    let text = "y".repeat(1000);
    let rows: Vec<String> = (0..100)
        .map(|i| format!("{{n: {i}, s: \"{text}\"}}"))
        .collect();
    run(&mut db, &format!("put t [{}]", rows.join(", ")));
    durable(&mut db);
    run(&mut db, "put t {n: 100}");
    durable(&mut db);
    // The generation the next entry wrote begins past the 100 KB.
    let after = base(&path).unwrap();
    assert!(
        after >= first + 100_000,
        "the file was synced: {first} -> {after}"
    );
    power_loss(db, &path, 0);
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 102);
}

/// A header a crash cut short, or a log gone, applies nothing and loses
/// nothing the file's own fsync covered: what reached only the log was not
/// acknowledged while its header was being written.
#[test]
fn a_torn_or_lost_header_applies_nothing() {
    let dir = Dir::new("torn");
    for lost in [false, true] {
        let path = dir.0.join(format!("db-{lost}.fennec"));
        let mut db = fs::open(&path).unwrap();
        run(&mut db, "create collection t (n int)");
        run(&mut db, "put t {n: 0}");
        durable(&mut db);
        run(&mut db, "put t {n: 1}");
        durable(&mut db);
        let at = base(&path).unwrap();
        std::mem::forget(db);
        if lost {
            std::fs::remove_file(log_of(&path)).unwrap();
        } else {
            let mut log = std::fs::read(log_of(&path)).unwrap();
            log[20] ^= 0x40;
            std::fs::write(log_of(&path), log).unwrap();
        }
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(at).unwrap();
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), 1, "lost {lost}");
        assert_eq!(crate::unforked_len(&path, at), at);
    }
}

/// A log is applied to the file it was written beside, not to another
/// renamed into its place -- here a copy of the same bytes, which the hash
/// of the bytes before the generation's start cannot tell apart.
#[test]
fn a_log_is_not_applied_to_a_file_renamed_in() {
    let dir = Dir::new("renamed");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    durable(&mut db);
    for i in 0..5 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    let at = power_loss(db, &path, 0);
    let copy = dir.0.join("copy.fennec");
    std::fs::copy(&path, &copy).unwrap();
    std::fs::rename(&copy, &path).unwrap();
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 0);
    assert_eq!(crate::unforked_len(&path, at), at);
    drop(db);
    // What a restore or an import does before its rename removes it.
    std::fs::write(log_of(&path), b"a stale log").unwrap();
    fs::forget_sync_log(&path).unwrap();
    assert!(!log_of(&path).exists());
}

/// The log's header as a boot that numbered the file's device otherwise
/// wrote it -- a cloud volume attached again, a second disk probed first,
/// vdb become vdc -- its own hash made again (`synclog::Header`).
fn on_another_device(path: &Path) {
    renumbered(path, 40);
}

/// The log's header with the word at `at` -- the device at 40, the inode
/// at 48 -- another number, its own hash made again.
fn renumbered(path: &Path, at: usize) {
    let log = log_of(path);
    let mut b = std::fs::read(&log).unwrap();
    let was = u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    b[at..at + 8].copy_from_slice(&was.wrapping_add(16).to_le_bytes());
    let h = crate::compat::answers::log_hash(0, &b[..56]);
    b[56..64].copy_from_slice(&h.to_le_bytes());
    std::fs::write(&log, b).unwrap();
}

/// What the log made durable is the file's again after the machine went
/// down and came back with the file's device numbered otherwise: the same
/// file, at the same inode, beside the same log, which an open to write,
/// mapped or read, and a reader that writes nothing all apply. Refused for
/// its device, every write the log alone held was gone, answered durable.
#[test]
fn a_log_is_applied_after_the_device_was_renumbered() {
    let dir = Dir::new("device");
    let path = dir.0.join("db.fennec");
    for mapped in [true, false] {
        let _ = std::fs::remove_file(&path);
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        run(&mut db, "create collection t (n int)");
        durable(&mut db);
        for i in 0..20 {
            run(&mut db, &format!("put t {{n: {i}}}"));
            durable(&mut db);
        }
        let whole = std::fs::read(&path).unwrap();
        let at = power_loss(db, &path, 0);
        assert!((whole.len() as u64) > at);
        on_another_device(&path);
        assert!(
            fs::read_with_sync_log(&path).unwrap().as_deref() == Some(&whole[..]),
            "the reader's bytes, mapped {mapped}"
        );
        let mut db = fs::open_read_only(&path).unwrap();
        assert_eq!(count(&mut db), 20, "read-only, mapped {mapped}");
        drop(db);
        let mut db = fs::open_with(&path, mapped, Box::new(Ok)).unwrap();
        assert_eq!(count(&mut db), 20, "mapped {mapped}");
        assert!(
            crate::unforked(std::fs::read(&path).unwrap(), &whole) == whole,
            "the file, mapped {mapped}"
        );
        drop(db);
    }
}

/// A log the open that writes the file refuses is retired by it, before
/// anything is written: the file numbered otherwise at this mount -- vfat
/// and exfat number an inode as they read it -- the log was left in force
/// for the mount that numbered it as before, which applied it over every
/// write made since, the rows they wrote gone.
#[test]
fn a_log_an_open_refuses_is_retired() {
    let dir = Dir::new("retired");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    durable(&mut db);
    for i in 0..20 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    power_loss(db, &path, 0);
    renumbered(&path, 48);
    let mut db = fs::open_read_only(&path).unwrap();
    assert_eq!(count(&mut db), 0);
    drop(db);
    assert!(base(&path).is_some(), "a reader retires nothing");
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 0);
    assert_eq!(base(&path), None, "retired by the open");
    run(&mut db, "put t {n: 1000}");
    durable(&mut db);
    std::mem::forget(db);
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 1);
}

/// A log a binary refused and then wrote past -- 0.2.0, which compared the
/// device, on the boot that renumbered it -- is not applied by an open
/// under another device than its header's: the file's bytes past the
/// generation's start are that binary's records, not the log's. Applied,
/// it wrote over the writes that binary answered durable: one put's row
/// gone, or after syncs past an entry, which never reach the log, the open
/// refused as `Corrupt`. Refused, it is retired.
#[test]
fn a_log_refused_and_written_past_is_not_applied() {
    let dir = Dir::new("written-past");
    let path = dir.0.join("db.fennec");
    let aside = dir.0.join("refused.sync");
    for big in [false, true] {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(log_of(&path));
        let mut db = fs::open(&path).unwrap();
        run(&mut db, "create collection t (n int, s text)");
        durable(&mut db);
        for i in 0..20 {
            run(&mut db, &format!("put t {{n: {i}}}"));
            durable(&mut db);
        }
        power_loss(db, &path, 0);
        on_another_device(&path);
        // The older binary's open, the log out of its sight as its device
        // refused it ...
        std::fs::rename(log_of(&path), &aside).unwrap();
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), 0);
        let (writes, text) = match big {
            false => (1, String::new()),
            true => (6, "z".repeat(70_000)),
        };
        for i in 0..writes {
            run(
                &mut db,
                &format!("put t {{n: {}, s: \"{text}\"}}", 1000 + i),
            );
            durable(&mut db);
        }
        std::mem::forget(db);
        // ... and left in force beside the file, which it never retired.
        std::fs::rename(&aside, log_of(&path)).unwrap();
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), writes, "big {big}");
        std::mem::forget(db);
        assert_eq!(base(&path), None, "retired, big {big}");
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), writes, "big {big}, again");
    }
}

/// Where the log's first `n` entries end in the file: an entry is its
/// 32-byte head -- its length at 4, its place in the file at 16 -- and its
/// bytes, the first at the log's 4 KB (`synclog::entry`).
fn end_of_entries(path: &Path, n: usize) -> u64 {
    let log = std::fs::read(log_of(path)).unwrap();
    let word = |at: usize| u64::from_le_bytes(log[at..at + 8].try_into().unwrap());
    let (mut pos, mut end) = (4096, 0);
    for _ in 0..n {
        let len = u32::from_le_bytes(log[pos + 4..pos + 8].try_into().unwrap()) as usize;
        end = word(pos + 16) + len as u64;
        pos += 32 + len;
    }
    end
}

/// The commonest shape of the history above: the cut left the file the
/// log's first entries -- the first syncs' bytes reached the disk -- and a
/// torn record after them, which the binary that refused the log cut off
/// before it wrote on, its row, from where the log's next entry lies. An open
/// under another device than the header's holds the file to the log past
/// the entries it kept, and the first that is not the file's refuses it:
/// held to the first entry alone, it wrote the log's 17 entries past the
/// third over that binary's row, 20 rows where 4 were answered.
#[test]
fn a_log_refused_past_its_first_entries_is_not_applied() {
    let dir = Dir::new("past-first");
    let path = dir.0.join("db.fennec");
    let aside = dir.0.join("refused.sync");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    durable(&mut db);
    for i in 0..20 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    let kept = end_of_entries(&path, 3);
    let at = base(&path).unwrap();
    power_loss(db, &path, kept - at + 3);
    on_another_device(&path);
    // The older binary's open, the log out of its sight ...
    std::fs::rename(log_of(&path), &aside).unwrap();
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 3, "the torn record cut");
    run(&mut db, "put t {n: 1000}");
    durable(&mut db);
    std::mem::forget(db);
    // ... and the log left in force beside the file.
    std::fs::rename(&aside, log_of(&path)).unwrap();
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 4);
    let stmt = fennec_ql::parse_one("get t where n = 1000").unwrap();
    match db.query(&stmt, &[]).unwrap() {
        Response::Rows(rs) => assert_eq!(rs.rows.len(), 1, "that binary's row"),
        _ => unreachable!(),
    }
    std::mem::forget(db);
    assert_eq!(base(&path), None, "retired");
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 4, "again");
}

/// A log the open that writes the file refuses and cannot open to write
/// -- of mode 0444 here, or another user's -- fails the open, which
/// writes neither the file nor the log: retiring it is what keeps it from
/// being applied later over a file that moved on, where up to 0.2.0 the
/// open went on beside it. Removed, or made writable, the log is the
/// operator's remedy, and the open then retires it. Root opens a file of
/// any mode to write, so there the test is skipped.
#[test]
fn a_log_an_open_cannot_retire_fails_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("unwritable");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    durable(&mut db);
    for i in 0..5 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    power_loss(db, &path, 0);
    renumbered(&path, 48);
    let log = log_of(&path);
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new().write(true).open(&log).is_ok() {
        eprintln!("run as root, `a_log_an_open_cannot_retire_fails_it` skipped");
        return;
    }
    let (file, held) = (std::fs::read(&path).unwrap(), std::fs::read(&log).unwrap());
    match fs::open(&path) {
        Err(Error::Io(m)) => assert!(m.contains("ermission denied"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("the open went on beside a log it could not retire"),
    }
    assert!(std::fs::read(&path).unwrap() == file, "the file written");
    assert!(std::fs::read(&log).unwrap() == held, "the log written");
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 0);
    assert_eq!(base(&path), None, "retired once writable");
}

/// A log applied once is spent: a file cut below its end after the open --
/// a binary from before the log, a cut of a torn record -- is not written
/// over again at the next.
#[test]
fn a_log_is_applied_once() {
    let dir = Dir::new("once");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    durable(&mut db);
    for i in 0..5 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    let at = power_loss(db, &path, 0);
    let db = fs::open(&path).unwrap();
    std::mem::forget(db);
    assert_eq!(base(&path), None, "the header is wiped once applied");
    let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.set_len(at).unwrap();
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 0);
    assert_eq!(crate::unforked_len(&path, at), at);
}

/// A recovery killed partway, in a process of its own: the system kills
/// it at a file size limit, whose `rlim_t` is 64 bits where pointers are.
#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
mod killed {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    /// Where [`recovers_until_killed`] finds the file it opens and the byte
    /// past which a write kills it: `<file>\n<byte>`.
    const RECOVER_IN: &str = "FENNEC_TEST_RECOVER_IN";

    /// The code [`recovers_until_killed`] exits with where its open ended
    /// unkilled.
    const UNKILLED: i32 = 86;

    /// The signal the system kills a process with at a write past its file
    /// size limit, Linux's and macOS's alike.
    const SIGXFSZ: i32 = 25;

    /// The other process [`a_recovery_killed_partway_is_applied_again_whole`]
    /// starts: an open to write, its recovery of the log killed by the system
    /// at its first write past the byte it is given -- `RLIMIT_FSIZE`, whose
    /// `SIGXFSZ` ends a process that does not catch it, after a write that
    /// reaches the limit is cut there -- so the kill falls between two of the
    /// log's entries, or inside one, as the parent names. No core is written.
    /// Nothing in a test run of its own.
    #[test]
    fn recovers_until_killed() {
        let Some(asked) = std::env::var_os(RECOVER_IN) else {
            return;
        };
        let asked = asked.into_string().unwrap();
        let (path, byte) = asked.split_once('\n').unwrap();
        #[repr(C)]
        struct Rlimit {
            cur: u64,
            max: u64,
        }
        extern "C" {
            fn setrlimit(resource: i32, limit: *const Rlimit) -> i32;
        }
        // Linux's and macOS's numbers alike; `rlim_t` is 64 bits on both
        // where pointers are.
        const RLIMIT_FSIZE: i32 = 1;
        const RLIMIT_CORE: i32 = 4;
        for (resource, to) in [(RLIMIT_CORE, 0), (RLIMIT_FSIZE, byte.parse().unwrap())] {
            let limit = Rlimit { cur: to, max: to };
            // SAFETY: `limit` is a live `struct rlimit` of the platform's
            // layout, read by the call alone; lowering a limit needs no
            // privilege.
            assert_eq!(unsafe { setrlimit(resource, &limit) }, 0);
        }
        if fs::open(Path::new(path)).is_err() {
            // The write refused at the limit fails the open, and the kill
            // sent with it is the thread's on Linux but the process's on
            // macOS, taken by whichever thread the system picks: exiting
            // at once raced it there (1 case of 14 one run). The wait is
            // the kill's, bounded where the open failed for another reason.
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        std::process::exit(UNKILLED);
    }

    /// A recovery killed partway -- a process killed, or the machine cut,
    /// while the open puts the log's entries back -- leaves the first entries
    /// written into the file, the next one torn or not at all, and the log's
    /// header in force: it is wiped only once the file is synced
    /// (`synclog::recover`). The next open applies the log again whole, every
    /// write it held there, and wipes the header -- under the device the
    /// header names and under another (a cut, then a boot that numbered the
    /// disk otherwise), where the file's bytes past the generation's start
    /// must be the log's or zeros. Each kill falls after `k` entries of 20,
    /// `torn` bytes into the next; the file is checked for what the kill left
    /// before the open, and so again with those bytes zeros, the length kept:
    /// what a cut, which may lose the data where the length reached the disk,
    /// leaves of them. Mutation: the header wiped before the entries are
    /// written (each kill left the rows of `k` entries).
    #[test]
    fn a_recovery_killed_partway_is_applied_again_whole() {
        const N: usize = 20;
        let dir = Dir::new("killed");
        for renumber in [false, true] {
            for (k, torn) in [(0, 0), (1, 0), (1, 5), (N - 1, 0)] {
                for lost in [false, true] {
                    if lost && k == 0 && torn == 0 {
                        continue;
                    }
                    let case = format!("k {k}, torn {torn}, renumbered {renumber}, lost {lost}");
                    let path = dir
                        .0
                        .join(format!("db-{renumber}-{k}-{torn}-{lost}.fennec"));
                    let mut db = fs::open(&path).unwrap();
                    run(&mut db, "create collection t (n int)");
                    durable(&mut db);
                    for i in 0..N {
                        run(&mut db, &format!("put t {{n: {i}}}"));
                        durable(&mut db);
                    }
                    let whole = std::fs::read(&path).unwrap();
                    let at = power_loss(db, &path, 0);
                    if renumber {
                        on_another_device(&path);
                    }
                    let stop = if k == 0 { at } else { end_of_entries(&path, k) } + torn;
                    let killed = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "synclog::killed::recovers_until_killed"])
                        .args(["--nocapture", "--test-threads=1"])
                        .env(RECOVER_IN, format!("{}\n{stop}", path.display()))
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .unwrap();
                    assert_eq!(killed.signal(), Some(SIGXFSZ), "{case}: {killed:?}");
                    let mut left = std::fs::read(&path).unwrap();
                    assert_eq!(left.len() as u64, stop, "{case}: where the kill fell");
                    assert!(left == whole[..left.len()], "{case}: the entries written");
                    if lost {
                        left[at as usize..].fill(0);
                        std::fs::write(&path, &left).unwrap();
                    }
                    let in_force = base(&path);
                    let mut db = fs::open(&path).unwrap();
                    assert_eq!(count(&mut db), N, "{case}");
                    assert_eq!(in_force, Some(at), "{case}: the log the kill left");
                    assert_eq!(base(&path), None, "{case}: the header is wiped");
                    assert!(
                        crate::unforked(std::fs::read(&path).unwrap(), &whole) == whole,
                        "{case}: the file"
                    );
                    drop(db);
                }
            }
        }
    }
}

/// A database held to its process's exit, never dropped -- a server's,
/// which keeps its write lock to `process::exit` -- lets the log go when
/// asked (`Database::close_log`), the file synced: the drop that let it go
/// never runs there, and every clean stop left the log beside the file. A
/// durability handed out before and run after it -- a `--sync always`
/// write's still in flight at the stop, the file's first sync among them --
/// begins no log again, and the next open finds every row in the file.
#[test]
fn a_database_held_to_the_exit_lets_its_log_go() {
    let dir = Dir::new("held");
    for first in [false, true] {
        let path = dir.0.join(format!("db-{first}.fennec"));
        let mut db = fs::open(&path).unwrap();
        run(&mut db, "create collection t (n int)");
        if !first {
            durable(&mut db);
            run(&mut db, "put t {n: 0}");
            durable(&mut db);
            assert!(log_of(&path).exists(), "no log to let go");
        }
        run(&mut db, "put t {n: 1}");
        let late = db.flush().unwrap().expect("a durability");
        db.close_log();
        assert!(
            !log_of(&path).exists(),
            "first sync {first}: the log stayed"
        );
        late().unwrap();
        assert!(
            !log_of(&path).exists(),
            "first sync {first}: a durability run after began the log again"
        );
        // The process exits holding it.
        std::mem::forget(db);
        let mut db = fs::open(&path).unwrap();
        assert_eq!(count(&mut db), if first { 1 } else { 2 });
    }
}

/// `x.db` and `x.fennec` keep logs of their own: with the extension
/// replaced, both were `x.fennec.sync`, each writing over the other.
#[test]
fn two_files_of_one_stem_keep_two_logs() {
    let dir = Dir::new("stem");
    let a = dir.0.join("x.db");
    let b = dir.0.join("x.fennec");
    let mut da = fs::open(&a).unwrap();
    let mut db = fs::open(&b).unwrap();
    for d in [&mut da, &mut db] {
        run(d, "create collection t (n int)");
        durable(d);
    }
    for i in 0..10 {
        run(&mut da, &format!("put t {{n: {i}}}"));
        durable(&mut da);
        run(&mut db, &format!("put t [{{n: {i}}}, {{n: {}}}]", i + 100));
        durable(&mut db);
    }
    assert_ne!(log_of(&a), log_of(&b));
    power_loss(da, &a, 0);
    power_loss(db, &b, 0);
    let (mut da, mut db) = (fs::open(&a).unwrap(), fs::open(&b).unwrap());
    assert_eq!((count(&mut da), count(&mut db)), (10, 20));
}

/// A log that cannot be made -- here a directory stands at its name, where
/// a read-only directory would not stop a process run as root -- leaves
/// every sync to the file's own fsync, and the writes go on.
#[test]
fn a_log_that_cannot_be_made_leaves_the_file_to_its_fsync() {
    let dir = Dir::new("unmade");
    let path = dir.0.join("db.fennec");
    let mut db = fs::open(&path).unwrap();
    run(&mut db, "create collection t (n int)");
    drop(db);
    std::fs::create_dir(log_of(&path)).unwrap();
    let mut db = fs::open(&path).unwrap();
    for i in 0..5 {
        run(&mut db, &format!("put t {{n: {i}}}"));
        durable(&mut db);
    }
    run(&mut db, "compact t");
    run(&mut db, "put t {n: 5}");
    durable(&mut db);
    assert!(log_of(&path).is_dir());
    drop(db);
    let mut db = fs::open(&path).unwrap();
    assert_eq!(count(&mut db), 6);
}
