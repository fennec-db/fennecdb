//! When each record was appended, kept beside the file (`<file>.times`).
//!
//! A primary's feed stamps each record it is handed with its clock, and
//! its replicas, its `/_changes` and an archive keep that time as the
//! moment the write was appended (`fennec-http`'s replication). The file
//! holds no time, and the feed lives in memory: a primary that crashed came
//! back with every record and none of their times, so it sent each replica
//! behind it -- one message cut short by the kill is enough -- a whole
//! image, 19-20 s with no apply for a 1 GB database. This file keeps the
//! times, so the records a reopened primary holds can be sent as records,
//! each with the time its feed stamped it, and none without one.
//!
//! **Layout.** A head (4 KiB) and a ring of `slots` entries of 40 bytes,
//! written in place through a shared mapping, never grown:
//!
//! ```text
//! head   [magic 8][version u32][0 u32][generation u64][slots u64]
//!        [device u64][inode u64][print length u64][print crc u32][head crc u32]
//!        [epoch u64][base u64]                 (all under the head crc)
//!        [hint u64]                            (the newest entry's number)
//! entry  [n u64][last u64][ms u64][epoch u64][check u64]
//! ```
//!
//! Entry `n` lies in slot `n % slots` and says the writes after entry
//! `n - 1`'s `last`, up to its own `last`, were appended at `ms` --
//! consecutive records of one millisecond are one entry -- or that no time
//! is known for them ([`UNKNOWN`]): a gap, which ends what is served there.
//! `check` binds an entry to its number, its file's generation and the
//! epoch it was written in; a torn one fails it.
//!
//! **Whose times they are.** The head names the database file it was
//! written beside -- device, inode and a CRC of its first 4 KiB, as the
//! sync log names its file -- and a reader takes no time from a file that
//! is not that one: a file renamed into the database's place (a compact, a
//! restore, an image a replica took) is another, and so is this file left
//! beside it. Every record a file holds at a write number is the record
//! the process that wrote it numbered so -- a file only grows, and a crash
//! cuts its end -- so an entry for a write the file holds is that write's
//! time, whoever reads it. An entry past the file's end, written ahead of
//! bytes a crash lost, is not: the first write after an open, before it
//! writes an entry, cuts the entry running past the file's end back to it
//! and moves the epoch on, durably, and from then on only entries of the
//! new epoch count past that point ([`Writer::note`]).
//!
//! **Never synced as it is written.** A process killed leaves what it
//! stored in the mapping in the page cache, so its times as well as its
//! records. A machine that loses power may lose either: a record whose
//! entry it lost has no time, a gap, and its reader is sent an image or a
//! 410 as before.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"FENECTIM";
const VERSION: u32 = 1;
/// The head's own page.
const HEAD: usize = 4096;
/// An entry's bytes: five words.
const SLOT: usize = 40;
/// What of the database's file names it beside its device and inode.
const PRINT: usize = 4096;
/// Where the hint lies in the head, past what its CRC covers.
const HINT: usize = 80;

/// The time of writes no time is known for.
pub const UNKNOWN: u64 = u64::MAX;

/// The times beside `db`: its whole name and `.times`.
pub fn path_for(db: &Path) -> PathBuf {
    crate::fs::beside(db, "times")
}

/// How many entries a feed of `buffer` bytes keeps beside its file: one a
/// KiB of it, between 1 024 and 65 536 -- a 2.5 MiB file for the default
/// 64 MiB, which holds the times of a minute or more of a sustained 1 000
/// writes a second, and far more where writes share a millisecond.
pub fn slots_for(buffer: usize) -> u64 {
    ((buffer >> 10) as u64).clamp(1 << 10, 1 << 16)
}

/// The database file a times file was written beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    print_len: u64,
    print: u32,
}

fn identity_of(db: &File) -> io::Result<Identity> {
    let m = db.metadata()?;
    let len = (m.len() as usize).min(PRINT);
    let mut buf = vec![0u8; len];
    db.read_exact_at(&mut buf, 0)?;
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
        print_len: len as u64,
        print: crate::crc::crc32c(0, &buf),
    })
}

/// Whether `db` is the file `id` names: the same device and inode, and the
/// same first bytes -- an inode a file let go of may be another's.
fn is(db: &File, id: &Identity) -> bool {
    let Ok(m) = db.metadata() else {
        return false;
    };
    if m.dev() != id.dev || m.ino() != id.ino || m.len() < id.print_len {
        return false;
    }
    let mut buf = vec![0u8; id.print_len as usize];
    db.read_exact_at(&mut buf, 0).is_ok() && crate::crc::crc32c(0, &buf) == id.print
}

/// What the head holds under its CRC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head {
    generation: u64,
    slots: u64,
    id: Identity,
    epoch: u64,
    /// The newest entry kept as the epoch began: past it only the epoch's
    /// own entries count.
    base: u64,
}

impl Head {
    fn encode(&self) -> [u8; HINT] {
        let mut b = [0u8; HINT];
        b[..8].copy_from_slice(MAGIC);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..32].copy_from_slice(&self.slots.to_le_bytes());
        b[32..40].copy_from_slice(&self.id.dev.to_le_bytes());
        b[40..48].copy_from_slice(&self.id.ino.to_le_bytes());
        b[48..56].copy_from_slice(&self.id.print_len.to_le_bytes());
        b[56..60].copy_from_slice(&self.id.print.to_le_bytes());
        b[64..72].copy_from_slice(&self.epoch.to_le_bytes());
        b[72..80].copy_from_slice(&self.base.to_le_bytes());
        let crc = head_crc(&b);
        b[60..64].copy_from_slice(&crc.to_le_bytes());
        b
    }

    fn decode(b: &[u8]) -> Option<Head> {
        let b = b.get(..HINT)?;
        let word = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let half = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        if &b[..8] != MAGIC || half(8) != VERSION || half(60) != head_crc(b) {
            return None;
        }
        Some(Head {
            generation: word(16),
            slots: word(24),
            id: Identity {
                dev: word(32),
                ino: word(40),
                print_len: word(48),
                print: half(56),
            },
            epoch: word(64),
            base: word(72),
        })
    }
}

/// The CRC of a head's bytes but its own.
fn head_crc(b: &[u8]) -> u32 {
    crate::crc::crc32c(crate::crc::crc32c(0, &b[..60]), &b[64..HINT])
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// An entry's check: its words under the file's generation. Never 0 for a
/// real one but once in 2^64, and a slot never written holds zeros.
fn check(generation: u64, e: &Entry) -> u64 {
    mix(generation ^ mix(e.epoch ^ mix(e.n ^ mix(e.last ^ mix(e.ms ^ 0x9e37_79b9_7f4a_7c15)))))
}

/// One entry: the writes after the one before up to `last`, appended at
/// `ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    n: u64,
    last: u64,
    ms: u64,
    epoch: u64,
}

/// A file's pages, mapped shared: what is stored is the file's.
struct Map {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the pages are the file's, reached only through `word`'s atomics,
// and unmapped once, by the drop.
unsafe impl Send for Map {}
// SAFETY: as above; every access is an atomic of an aligned word.
unsafe impl Sync for Map {}

extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
}

impl Map {
    fn new(file: &File, len: usize, write: bool) -> io::Result<Map> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const PROT_WRITE: i32 = 2;
        const MAP_SHARED: i32 = 1;
        let prot = if write {
            PROT_READ | PROT_WRITE
        } else {
            PROT_READ
        };
        // SAFETY: no address is asked for, so the system picks one that
        // overlaps nothing of the process's; the descriptor is open across
        // the call. A failure is `MAP_FAILED`, checked below. The file is
        // `len` bytes long, set so before it is mapped (`Writer::open`) or
        // looked at (`Times::read`), and nothing cuts it: only a writer
        // under the database's `<file>.lock` sets its length, once, before
        // its mapping.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                prot,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Map { ptr, len })
    }

    /// The word at `at`, a multiple of 8 below the length.
    fn word(&self, at: usize) -> &AtomicU64 {
        assert!(at.is_multiple_of(8) && at + 8 <= self.len);
        // SAFETY: in bounds and aligned (the mapping is page-aligned), live
        // for as long as `&self`; every access to the pages is atomic, so
        // a writer's stores and another thread's -- or process's -- loads
        // race no plain access.
        unsafe { AtomicU64::from_ptr(self.ptr.add(at) as *mut u64) }
    }

    fn bytes(&self, at: usize, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        for w in (at..at + n).step_by(8) {
            out.extend_from_slice(&self.word(w).load(Ordering::Acquire).to_le_bytes());
        }
        out.truncate(n);
        out
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: what `mmap` made, unmapped once; every reference into it
        // borrows `self`.
        unsafe { munmap(self.ptr, self.len) };
    }
}

fn slot_at(n: u64, slots: u64) -> usize {
    HEAD + (n % slots) as usize * SLOT
}

/// Entry `n` as it stands, if a whole one of the file's generation is
/// there: read until two reads of its check agree, so a writer extending
/// it in place is never read half way.
fn read_slot(map: &Map, head: &Head, n: u64) -> Option<Entry> {
    let at = slot_at(n, head.slots);
    for _ in 0..64 {
        let c1 = map.word(at + 32).load(Ordering::Acquire);
        let e = Entry {
            n: map.word(at).load(Ordering::Acquire),
            last: map.word(at + 8).load(Ordering::Acquire),
            ms: map.word(at + 16).load(Ordering::Acquire),
            epoch: map.word(at + 24).load(Ordering::Acquire),
        };
        let c2 = map.word(at + 32).load(Ordering::Acquire);
        if c1 != c2 {
            continue;
        }
        if e.n != n || c1 != check(head.generation, &e) {
            // Torn, being written, or not this generation's.
            if c1 == map.word(at + 32).load(Ordering::Acquire) {
                return None;
            }
            continue;
        }
        // Past the base only the epoch's own: the entries a crash's
        // process wrote past its file's end are an epoch before.
        return (e.n <= head.base || e.epoch == head.epoch).then_some(e);
    }
    None
}

/// The newest entry: from the hint on, while the next is whole and later.
fn newest(map: &Map, head: &Head) -> Option<Entry> {
    let hint = map.word(HINT).load(Ordering::Acquire);
    let mut e = read_slot(map, head, hint).or_else(|| {
        // A hint stored ahead of its entry, or a power cut between them:
        // the newest whole entry of the ring, looked for once.
        (0..head.slots)
            .filter_map(|i| {
                let at = HEAD + i as usize * SLOT;
                read_slot(map, head, map.word(at).load(Ordering::Acquire))
            })
            .max_by_key(|e| e.n)
    })?;
    for _ in 0..head.slots {
        match read_slot(map, head, e.n + 1) {
            Some(next) if next.last > e.last => e = next,
            _ => break,
        }
    }
    Some(e)
}

/// The entry before `e`, where it leads to `e`.
fn before(map: &Map, head: &Head, e: &Entry) -> Option<Entry> {
    let n = e.n.checked_sub(1)?;
    read_slot(map, head, n).filter(|p| p.last < e.last)
}

fn generation() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let here = &nanos as *const u64 as u64;
    mix(nanos ^ mix((std::process::id() as u64) << 32 ^ here))
}

/// What writes the times as a feed hands them over: a database's sink
/// holds it, under the database's `<file>.lock`.
pub struct Writer {
    file: File,
    map: Map,
    head: Head,
    /// The newest entry, and whether this writer wrote it: only its own is
    /// extended in place.
    top: Entry,
    mine: bool,
    /// The file's last write as it was opened, until the first entry cuts
    /// what runs past it ([`Self::settle`]).
    opened_at: Option<u64>,
}

impl Writer {
    /// The times beside `db`, a database whose last write is `now`: those
    /// its file was written with kept, a new file's head written otherwise.
    /// Its own sink's writes are what a sink notes ([`Self::note`]).
    pub fn open(db: &Path, now: u64, slots: u64) -> io::Result<Writer> {
        let db_file = File::open(db)?;
        let path = path_for(db);
        let file =
            crate::fs::private_beside(OpenOptions::new().read(true).write(true).create(true))
                .open(&path)?;
        let size = (HEAD + slots as usize * SLOT) as u64;
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        let map = Map::new(&file, size as usize, true)?;
        // Its own head where it names this file: by the bytes it named,
        // which the file still begins with however long it has grown.
        let had =
            Head::decode(&map.bytes(0, HINT)).filter(|h| h.slots == slots && is(&db_file, &h.id));
        if let Some(head) = had {
            if let Some(top) = newest(&map, &head) {
                return Ok(Writer {
                    file,
                    map,
                    head,
                    top,
                    mine: false,
                    opened_at: Some(now),
                });
            }
        }
        // None to keep: a head of its own, the writes up to `now` with no
        // time. Never synced: a head a power cut loses leaves the one
        // before, which names another file or holds no entry of this
        // generation.
        let head = Head {
            generation: generation(),
            slots,
            id: identity_of(&db_file)?,
            epoch: 0,
            base: 0,
        };
        let top = Entry {
            n: 0,
            last: now,
            ms: UNKNOWN,
            epoch: 0,
        };
        let w = Writer {
            file,
            map,
            head,
            top,
            mine: false,
            opened_at: None,
        };
        w.store(&top);
        w.store_head();
        Ok(w)
    }

    fn store_head(&self) {
        let b = self.head.encode();
        for (i, w) in b.chunks(8).enumerate() {
            self.map
                .word(i * 8)
                .store(u64::from_le_bytes(w.try_into().unwrap()), Ordering::Release);
        }
        self.map.word(HINT).store(self.top.n, Ordering::Release);
    }

    /// An entry into its slot, its check last: a reader meets the whole of
    /// it or fails the check.
    fn store(&self, e: &Entry) {
        let at = slot_at(e.n, self.head.slots);
        self.map.word(at).store(e.n, Ordering::Relaxed);
        self.map.word(at + 8).store(e.last, Ordering::Relaxed);
        self.map.word(at + 16).store(e.ms, Ordering::Relaxed);
        self.map.word(at + 24).store(e.epoch, Ordering::Relaxed);
        self.map
            .word(at + 32)
            .store(check(self.head.generation, e), Ordering::Release);
    }

    /// Before the first entry of an open of the file: the entry running
    /// past the file's last write cut back to it, the writes it had no
    /// time for marked so, and the epoch moved on so that no entry a
    /// crashed process wrote past that point counts again -- written and
    /// synced before the first entry of this one, which writes over them.
    fn settle(&mut self, now: u64) -> io::Result<()> {
        let mut keep = self.top;
        let mut cut = None;
        while keep.last > now {
            match before(&self.map, &self.head, &keep) {
                Some(p) if p.last >= now => keep = p,
                Some(p) => {
                    cut = Some(Entry { last: now, ..keep });
                    keep = p;
                    break;
                }
                // Nothing leads to the file's end: the times start over.
                None => {
                    self.head.base = keep.n;
                    keep = Entry {
                        n: keep.n,
                        last: now,
                        ms: UNKNOWN,
                        epoch: self.head.epoch + 1,
                    };
                    cut = Some(keep);
                    break;
                }
            }
        }
        if let Some(c) = cut {
            keep = c;
        }
        self.head.epoch += 1;
        self.head.base = keep.n;
        if let Some(c) = cut {
            let c = Entry {
                epoch: self.head.epoch,
                ..c
            };
            keep = c;
            self.file.write_all_at(
                &entry_bytes(&c, self.head.generation),
                slot_at(c.n, self.head.slots) as u64,
            )?;
        }
        self.top = keep;
        self.mine = false;
        let mut head = self.head.encode().to_vec();
        head.extend_from_slice(&keep.n.to_le_bytes());
        self.file.write_all_at(&head, 0)?;
        self.file.sync_all()?;
        if keep.last < now {
            // Writes the file holds past every entry -- written through as
            // they were appended, a kill before their entry -- have none.
            self.push(now, UNKNOWN);
        }
        Ok(())
    }

    /// The record holding writes `first` to `last`, appended at `ms`. The
    /// writes between the last noted and `first` -- let go of by the feed
    /// before they were noted -- get no time.
    pub fn note(&mut self, first: u64, last: u64, ms: u64) -> io::Result<()> {
        if let Some(now) = self.opened_at.take() {
            self.settle(now)?;
        }
        if last <= self.top.last {
            return Ok(());
        }
        if first > self.top.last + 1 {
            self.push(first - 1, UNKNOWN);
        }
        if self.mine && self.top.ms == ms {
            self.top.last = last;
            self.store(&self.top.clone());
        } else {
            self.push(last, ms);
        }
        Ok(())
    }

    /// No time for the writes up to `last`.
    pub fn gap(&mut self, last: u64) -> io::Result<()> {
        self.note(last, last, UNKNOWN)
    }

    fn push(&mut self, last: u64, ms: u64) {
        let e = Entry {
            n: self.top.n + 1,
            last,
            ms,
            epoch: self.head.epoch,
        };
        self.store(&e);
        self.map.word(HINT).store(e.n, Ordering::Release);
        self.top = e;
        self.mine = true;
    }
}

fn entry_bytes(e: &Entry, generation: u64) -> [u8; SLOT] {
    let mut b = [0u8; SLOT];
    for (i, w) in [e.n, e.last, e.ms, e.epoch, check(generation, e)]
        .iter()
        .enumerate()
    {
        b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    b
}

/// The times of the writes after a point, read for a reader of the file's
/// records.
#[derive(Debug)]
pub struct Times {
    /// The last write before the first run: nothing at or before it has a
    /// time here.
    fence: u64,
    /// `(last, ms)`, ascending: each run's writes from the one before's
    /// `last` on, up to its own.
    runs: Vec<(u64, u64)>,
}

impl Times {
    /// The times beside the database file `db` (`path` its name) of the
    /// writes after `since`, as far as the entries lead back to it: none
    /// where the file beside it is missing, names another file, or holds
    /// no entry reaching past `since`.
    pub fn read(db: &File, path: &Path, since: u64) -> Option<Times> {
        let file = File::open(path_for(path)).ok()?;
        let len = file.metadata().ok()?.len() as usize;
        if len < HEAD + SLOT {
            return None;
        }
        let map = Map::new(&file, len, false).ok()?;
        let head = Head::decode(&map.bytes(0, HINT))?;
        if len != HEAD + head.slots as usize * SLOT || !is(db, &head.id) {
            return None;
        }
        let mut e = newest(&map, &head)?;
        let mut runs = Vec::new();
        let fence = loop {
            if e.last <= since {
                break e.last;
            }
            runs.push((e.last, e.ms));
            match before(&map, &head, &e) {
                Some(p) => e = p,
                // Where it starts is gone: its run is no one's.
                None => {
                    runs.pop();
                    break e.last;
                }
            }
        };
        runs.reverse();
        Some(Times { fence, runs })
    }

    /// When the record whose last write is `last` was appended, if it is
    /// known.
    pub fn of(&self, last: u64) -> Option<u64> {
        if last <= self.fence {
            return None;
        }
        let k = self.runs.partition_point(|&(l, _)| l < last);
        self.runs
            .get(k)
            .map(|&(_, ms)| ms)
            .filter(|&ms| ms != UNKNOWN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fennec-times-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn db(d: &Path) -> PathBuf {
        let p = d.join("db.fennec");
        std::fs::write(&p, b"FENECDB\x01 a database's first bytes").unwrap();
        p
    }

    fn times(p: &Path, since: u64) -> Option<Times> {
        Times::read(&File::open(p).unwrap(), p, since)
    }

    #[test]
    fn a_reopened_file_gives_back_each_records_time() {
        let d = dir("reopened");
        let p = db(&d);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        w.note(11, 11, 100).unwrap();
        w.note(12, 14, 100).unwrap();
        w.note(15, 15, 105).unwrap();
        w.note(16, 20, 107).unwrap();
        drop(w);
        let t = times(&p, 10).unwrap();
        assert_eq!(t.of(10), None);
        assert_eq!(t.of(11), Some(100));
        assert_eq!(t.of(14), Some(100));
        assert_eq!(t.of(15), Some(105));
        assert_eq!(t.of(20), Some(107));
        assert_eq!(t.of(21), None);
        // From the middle of a run.
        let t = times(&p, 14).unwrap();
        assert_eq!(t.of(14), None);
        assert_eq!(t.of(15), Some(105));
        // Opened again at the same write: kept, and gone on from.
        let mut w = Writer::open(&p, 20, 1024).unwrap();
        w.note(21, 21, 200).unwrap();
        drop(w);
        let t = times(&p, 10).unwrap();
        assert_eq!(t.of(12), Some(100));
        assert_eq!(t.of(21), Some(200));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn entries_past_the_files_end_never_time_the_writes_after_it() {
        let d = dir("past-end");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 5, 100).unwrap();
        w.note(6, 9, 110).unwrap();
        drop(w);
        // A crash lost writes 8 and 9 from the file: it opens at 7.
        let mut w = Writer::open(&p, 7, 1024).unwrap();
        w.note(8, 8, 500).unwrap();
        w.note(9, 12, 510).unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(7), Some(110));
        assert_eq!(t.of(8), Some(500));
        assert_eq!(t.of(9), Some(510));
        assert_eq!(t.of(12), Some(510));
    }

    #[test]
    fn writes_with_no_entry_are_a_gap() {
        let d = dir("gap");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 3, 100).unwrap();
        // Writes 4 to 6 let go of before they were noted.
        w.note(7, 7, 130).unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(3), Some(100));
        assert_eq!(t.of(5), None);
        assert_eq!(t.of(7), Some(130));
        // The file holds writes up to 9 its times never saw: none for them.
        let mut w = Writer::open(&p, 9, 1024).unwrap();
        w.note(10, 10, 140).unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(7), Some(130));
        assert_eq!(t.of(9), None);
        assert_eq!(t.of(10), Some(140));
    }

    #[test]
    fn times_beside_another_file_are_none() {
        let d = dir("another");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 1, 100).unwrap();
        drop(w);
        assert!(times(&p, 0).is_some());
        // Another file renamed into its place.
        let q = d.join("new.fennec");
        std::fs::write(&q, b"FENECDB\x01 a database's first bytes").unwrap();
        std::fs::rename(&q, &p).unwrap();
        assert!(times(&p, 0).is_none());
        // Opened to write, it starts over: nothing before is timed.
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        w.note(2, 2, 200).unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), None);
        assert_eq!(t.of(2), Some(200));
        // A torn entry ends the chain where it is.
        let f = OpenOptions::new().write(true).open(path_for(&p)).unwrap();
        f.write_all_at(&[0xFF], (HEAD + SLOT + 8) as u64).unwrap();
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(2), None);
        // A missing file is none.
        std::fs::remove_file(path_for(&p)).unwrap();
        assert!(times(&p, 0).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_grew_past_what_its_head_names_is_still_its_own() {
        let d = dir("grew");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 1, 100).unwrap();
        drop(w);
        // Appended to past the first 4 KiB a head names at most.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        std::io::Write::write_all(&mut f, &[7u8; 10 << 10]).unwrap();
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        w.note(2, 2, 200).unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), Some(100));
        assert_eq!(t.of(2), Some(200));
        // Its first bytes another's: not its own.
        OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .write_all_at(b"X", 9)
            .unwrap();
        assert!(times(&p, 0).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_ring_keeps_its_newest_entries() {
        let d = dir("ring");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        for s in 1..=5000u64 {
            w.note(s, s, 1000 + s).unwrap();
        }
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5000), Some(6000));
        assert_eq!(t.of(5000 - 1000), Some(5000));
        assert_eq!(t.of(10), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
