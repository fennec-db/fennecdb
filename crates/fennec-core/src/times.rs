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
//! **Layout.** A head (4 KiB) and a ring of `slots` entries of 56 bytes,
//! written in place with `pwrite`, never grown:
//!
//! ```text
//! head   [magic 8][version u32][0 u32][generation u64][slots u64]
//!        [device u64][inode u64][print length u64][print crc u32][head crc u32]
//!        [epoch u64][base u64]                 (all under the head crc)
//!        [hint u64]                            (an entry at or before the newest)
//! entry  [n u64][last u64][ms u64][epoch u64][end u64][tail u64][check u64]
//! ```
//!
//! Entry `n` lies in slot `n % slots` and says the writes after entry
//! `n - 1`'s `last`, up to its own `last`, were appended at `ms` --
//! consecutive records of one millisecond are one entry -- or that no time
//! is known for them ([`UNKNOWN`]): a gap, which ends what is served there.
//! `check` binds an entry to its words, its file's generation and the
//! epoch it was written in; a torn one fails it.
//!
//! **Never through a writable mapping.** A store into a shared mapping's
//! page that the file system cannot allocate -- a full disk, the file made
//! sparse -- is a `SIGBUS`, the process's end and on a node every tenant's.
//! A `pwrite` that cannot is an error: it ends the times, the file beside
//! the database removed, and every reader behind is sent an image as
//! before; the database's writes go on. Read through a read-only mapping,
//! which allocates nothing.
//!
//! **Whose times they are.** The head names the database file it was
//! written beside -- device, inode and a CRC of its first 4 KiB, as the
//! sync log names its file -- and a reader takes no time from a file that
//! is not that one: a file renamed into the database's place (a compact, a
//! restore, an image a replica took) is another, and so is this file left
//! beside it. And each entry names the bytes it was noted after: `end`,
//! where the file's appends ended as it was noted -- every record it times
//! ends at or before it -- and `tail`, the 8 bytes before that point, the
//! last record's checksum among them. A reader takes an entry only where
//! the file holds those bytes there ([`Mark::held_by`]): a file only grows
//! and a crash cuts its end, so then it holds every record the entry times
//! as the process that noted it appended them. An entry for writes a crash
//! lost does not hold once another record takes their place, whoever wrote
//! it -- this binary after an open, an older one that kept no times, a
//! 32-bit build -- and times nothing: an image for a reader behind, never
//! another write's time.
//!
//! **Settled at the open.** Before the database serves, an open to write
//! cuts what of the times its file does not hold: the newest entry that
//! holds and whose writes the file has is kept, the epoch moved on past it
//! so that no entry a crashed process wrote after it counts again, written
//! and synced -- only where something was cut ([`Writer::open`]).
//!
//! **Never synced as it is written.** A process killed leaves what it
//! wrote in the page cache, so its times as well as its records. A machine
//! that loses power may lose either: a record whose entry it lost has no
//! time, a gap, and its reader is sent an image or a 410 as before.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"FENECTIM";
const VERSION: u32 = 1;
/// The head's own page.
const HEAD: usize = 4096;
/// An entry's bytes: seven words.
const SLOT: usize = 56;
/// What of the database's file names it beside its device and inode.
const PRINT: usize = 4096;
/// Where the hint lies in the head, past what its CRC covers.
const HINT: usize = 80;
/// The pushes between two stores of the hint: a reader walks forward from
/// it to the newest entry, at most this far, where a store at each push
/// was a second `pwrite` for every note.
const HINT_EVERY: u64 = 64;

/// The time of writes no time is known for.
pub const UNKNOWN: u64 = u64::MAX;

/// The times beside `db`: its whole name and `.times`.
pub fn path_for(db: &Path) -> PathBuf {
    crate::fs::beside(db, "times")
}

/// How many entries a feed of `buffer` bytes keeps beside its file: one a
/// KiB of it, between 1 024 and 65 536 -- a 3.5 MiB file for the default
/// 64 MiB, which holds the times of a minute or more of a sustained 1 000
/// writes a second, and far more where writes share a millisecond.
pub fn slots_for(buffer: usize) -> u64 {
    ((buffer >> 10) as u64).clamp(1 << 10, 1 << 16)
}

/// Where a file's appends stood as an entry was noted: the offset they
/// ended at and the 8 bytes before it, as little-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub end: u64,
    pub tail: u64,
}

impl Mark {
    /// Whether `bytes` -- a file's, as far as its reader maps it -- hold
    /// the mark: as long, and the same 8 bytes before its end.
    pub fn held_by(&self, bytes: &[u8]) -> bool {
        let Some(at) = self.end.checked_sub(8) else {
            return false;
        };
        let (Ok(at), Ok(end)) = (usize::try_from(at), usize::try_from(self.end)) else {
            return false;
        };
        bytes
            .get(at..end)
            .is_some_and(|b| u64::from_le_bytes(b.try_into().unwrap()) == self.tail)
    }

    /// [`Self::held_by`] of a file read where it stands, `len` bytes long.
    fn held_in(&self, file: &File, len: u64) -> bool {
        if self.end > len || self.end < 8 {
            return false;
        }
        let mut b = [0u8; 8];
        file.read_exact_at(&mut b, self.end - 8).is_ok() && u64::from_le_bytes(b) == self.tail
    }

    /// The file `len` bytes long, as it stands.
    fn of_file(file: &File, len: u64) -> io::Result<Mark> {
        if len < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a database file shorter than its signature",
            ));
        }
        let mut b = [0u8; 8];
        file.read_exact_at(&mut b, len - 8)?;
        Ok(Mark {
            end: len,
            tail: u64::from_le_bytes(b),
        })
    }
}

/// The 8 bytes a file ends in once `bytes` are appended to one ending in
/// `tail` ([`Mark::tail`]): what a sink keeping times follows as it
/// appends (fennec-http's `Tee`), a load of the last 8 for any record.
#[inline]
pub fn tail_after(tail: u64, bytes: &[u8]) -> u64 {
    match bytes.len() {
        n if n >= 8 => u64::from_le_bytes(bytes[n - 8..].try_into().unwrap()),
        0 => tail,
        n => (tail >> (8 * n)) | (tail_of_short(bytes) << (8 * (8 - n))),
    }
}

/// Fewer than 8 bytes as the low bytes of a word.
#[cold]
fn tail_of_short(bytes: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    b[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(b)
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

    /// A head of `slots` entries at least one -- what a ring can be laid
    /// out by -- or none.
    fn decode(b: &[u8]) -> Option<Head> {
        let b = b.get(..HINT)?;
        let word = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let half = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        if &b[..8] != MAGIC || half(8) != VERSION || half(60) != head_crc(b) || word(24) == 0 {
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

    /// The bytes of a file of this head's slots, if it can be one.
    fn size(&self) -> Option<usize> {
        usize::try_from(self.slots)
            .ok()?
            .checked_mul(SLOT)?
            .checked_add(HEAD)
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
    let mut x = 0x9e37_79b9_7f4a_7c15;
    for w in [
        e.mark.tail,
        e.mark.end,
        e.ms,
        e.last,
        e.n,
        e.epoch,
        generation,
    ] {
        x = mix(w ^ x);
    }
    x
}

/// One entry: the writes after the one before up to `last`, appended at
/// `ms`, noted where the file's appends stood at `mark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    n: u64,
    last: u64,
    ms: u64,
    epoch: u64,
    mark: Mark,
}

impl Entry {
    fn bytes(&self, generation: u64) -> [u8; SLOT] {
        let mut b = [0u8; SLOT];
        let words = [
            self.n,
            self.last,
            self.ms,
            self.epoch,
            self.mark.end,
            self.mark.tail,
            check(generation, self),
        ];
        for (i, w) in words.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        b
    }
}

/// What the entries are read from: a times file mapped to be read, or its
/// bytes (the fuzzer's [`read_bytes`]). `word(at)` is the word at byte
/// `at`, a multiple of 8 below the length: the callers check the length
/// against the head first.
trait Words {
    /// Whether a writer may be storing into the words as they are read --
    /// a mapping's -- so that an entry caught half way is read again.
    const LIVE: bool;
    fn word(&self, at: usize) -> u64;
}

impl Words for [u8] {
    const LIVE: bool = false;
    fn word(&self, at: usize) -> u64 {
        self.get(at..at + 8)
            .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
    }
}

/// A file's pages, mapped shared and read-only: what a `pwrite` stores is
/// seen here, and nothing stored here can fault for want of a block.
struct Map {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the pages are the file's, read-only, reached only through
// `word`'s atomics, and unmapped once, by the drop.
unsafe impl Send for Map {}
// SAFETY: as above; every access is an atomic load of an aligned word.
unsafe impl Sync for Map {}

extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
}

impl Map {
    fn new(file: &File, len: usize) -> io::Result<Map> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const MAP_SHARED: i32 = 1;
        // SAFETY: no address is asked for, so the system picks one that
        // overlaps nothing of the process's; the descriptor is open across
        // the call. A failure is `MAP_FAILED`, checked below. The file is
        // `len` bytes long, set so before it is mapped (`Writer::open`) or
        // looked at (`Times::read`), and nothing cuts it: only a writer
        // under the database's `<file>.lock` sets its length, once, before
        // anything reads it, and a removal leaves a mapping its pages.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ,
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

    fn bytes(&self, at: usize, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        for w in (at..at + n).step_by(8) {
            out.extend_from_slice(&self.word(w).to_le_bytes());
        }
        out.truncate(n);
        out
    }
}

impl Words for Map {
    const LIVE: bool = true;
    fn word(&self, at: usize) -> u64 {
        assert!(at.is_multiple_of(8) && at + 8 <= self.len);
        // SAFETY: in bounds and aligned (the mapping is page-aligned), live
        // for as long as `&self`; every access to the pages is an atomic
        // load, so a writer's `pwrite` into them -- this process's or
        // another's -- races no plain access.
        unsafe { AtomicU64::from_ptr(self.ptr.add(at) as *mut u64) }.load(Ordering::Acquire)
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
/// there. Where the slot holds entry `n` and its check fails it is read
/// again a few times: a writer's `pwrite` extending it in place, caught
/// half way, ends within them; one torn by a power cut stays torn.
fn read_slot<W: Words + ?Sized>(map: &W, head: &Head, n: u64) -> Option<Entry> {
    let at = slot_at(n, head.slots);
    for round in 0..64 {
        let c1 = map.word(at + 48);
        let e = Entry {
            n: map.word(at),
            last: map.word(at + 8),
            ms: map.word(at + 16),
            epoch: map.word(at + 24),
            mark: Mark {
                end: map.word(at + 32),
                tail: map.word(at + 40),
            },
        };
        let c2 = map.word(at + 48);
        if e.n != n && c1 == c2 {
            // Another wrap's, never written, or another file's.
            return None;
        }
        if e.n == n && c1 == c2 && c1 == check(head.generation, &e) {
            // Past the base only the epoch's own: the entries a crash's
            // process wrote past its file's end are an epoch before.
            return (e.n <= head.base || e.epoch == head.epoch).then_some(e);
        }
        if !W::LIVE {
            return None;
        }
        if round < 8 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
    None
}

/// The newest entry: from the hint on, while the next is whole and later.
fn newest<W: Words + ?Sized>(map: &W, head: &Head) -> Option<Entry> {
    let hint = map.word(HINT);
    let mut e = read_slot(map, head, hint).or_else(|| {
        // A hint a wrap of the ring went past, or a power cut kept the
        // entries and not it: the newest whole entry of the ring, looked
        // for once.
        (0..head.slots)
            .filter_map(|i| {
                let at = HEAD + i as usize * SLOT;
                read_slot(map, head, map.word(at))
            })
            .max_by_key(|e| e.n)
    })?;
    for _ in 0..head.slots {
        match e.n.checked_add(1).and_then(|n| read_slot(map, head, n)) {
            Some(next) if next.last > e.last => e = next,
            _ => break,
        }
    }
    Some(e)
}

/// The entry before `e`, where it leads to `e`.
fn before<W: Words + ?Sized>(map: &W, head: &Head, e: &Entry) -> Option<Entry> {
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
/// holds it, under the database's `<file>.lock`. Holds the file's
/// descriptor, and no mapping. What it notes it keeps for its caller to
/// write ([`Self::writes`]).
pub struct Writer {
    file: Arc<File>,
    head: Head,
    /// The newest entry, and whether this writer wrote it: only its own is
    /// extended in place.
    top: Entry,
    mine: bool,
    /// The entries noted since the last [`Self::writes`], each with its
    /// place in the file, and the hint to store once they are.
    queued: Vec<(u64, [u8; SLOT])>,
    hint: Option<u64>,
}

/// Entries a [`Writer`] noted, to be written before the bytes they time
/// reach the file: by the caller of a write behind the database's lock or
/// of its durability, once that lock is let go. Not under it: a `pwrite`
/// changes the file's modification time, which takes a handle on the file
/// system's journal (ext4's), and a commit of the database's own fsync can
/// hold that for milliseconds, every writer waiting meanwhile -- under
/// `--sync 250`, a pwrite an entry under the lock wrote 3-10% fewer rows.
/// Dropped unwritten, its entries are a gap: the times after them lead
/// back to no entry before.
#[must_use]
pub struct Writes {
    file: Arc<File>,
    entries: Vec<(u64, [u8; SLOT])>,
    hint: Option<u64>,
}

impl Writes {
    /// Each run of entries in slots one after another in one `pwrite` --
    /// a note's, as a rule, but where the ring wraps -- then the hint.
    pub fn write(self) -> io::Result<()> {
        let mut run: Vec<u8> = Vec::new();
        let mut at = 0;
        for (place, bytes) in &self.entries {
            if !run.is_empty() && *place != at + run.len() as u64 {
                self.file.write_all_at(&run, at)?;
                run.clear();
            }
            if run.is_empty() {
                at = *place;
            }
            run.extend_from_slice(bytes);
        }
        if !run.is_empty() {
            self.file.write_all_at(&run, at)?;
        }
        if let Some(n) = self.hint {
            self.file.write_all_at(&n.to_le_bytes(), HINT as u64)?;
        }
        Ok(())
    }
}

impl Writer {
    /// The times beside `db`, a database whose last write is `now`, as it
    /// is opened to be written: those its file holds kept, a new file's
    /// head written otherwise. What the file does not hold is cut first,
    /// before a write of this open can reach the file -- an entry noted for
    /// a write a crash lost, or past the writes it has -- the epoch moved
    /// on past the entry kept, and that synced: the one `fsync` an open
    /// may make, only where something was cut, before the database serves.
    /// Its own sink's writes are what a sink notes ([`Self::note`]).
    pub fn open(db: &Path, now: u64, slots: u64) -> io::Result<Writer> {
        let db_file = File::open(db)?;
        let len = db_file.metadata()?.len();
        let opened = Mark::of_file(&db_file, len)?;
        let path = path_for(db);
        let file =
            crate::fs::private_beside(OpenOptions::new().read(true).write(true).create(true))
                .open(&path)?;
        let size = (HEAD + slots as usize * SLOT) as u64;
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        // Its own head where it names this file: by the bytes it named,
        // which the file still begins with however long it has grown.
        let kept = {
            let map = Map::new(&file, size as usize)?;
            Head::decode(&map.bytes(0, HINT))
                .filter(|h| h.slots == slots && is(&db_file, &h.id))
                .and_then(|head| kept(&map, head, &db_file, len, now))
        };
        let file = Arc::new(file);
        if let Some((head, top, cut)) = kept {
            let mut w = Writer {
                file,
                head,
                top,
                mine: false,
                queued: Vec::new(),
                hint: None,
            };
            if cut {
                w.store_head()?;
                w.file.sync_data()?;
            }
            if top.last < now {
                // Writes the file holds past every entry it holds -- written
                // through as they were appended, a kill before their entry,
                // or by a database that kept none -- have none.
                w.push(now, UNKNOWN, opened);
                w.writes().map_or(Ok(()), Writes::write)?;
            }
            return Ok(w);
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
            mark: opened,
        };
        let mut w = Writer {
            file,
            head,
            top,
            mine: false,
            queued: Vec::new(),
            hint: None,
        };
        w.store(top);
        w.writes().map_or(Ok(()), Writes::write)?;
        w.store_head()?;
        Ok(w)
    }

    fn store_head(&self) -> io::Result<()> {
        let mut b = [0u8; HINT + 8];
        b[..HINT].copy_from_slice(&self.head.encode());
        b[HINT..].copy_from_slice(&self.top.n.to_le_bytes());
        self.file.write_all_at(&b, 0)
    }

    /// An entry queued for its slot, whole: written in one `pwrite` with
    /// those beside it ([`Writes::write`]), a reader meets the whole of it
    /// or fails its check. Stored again, the newest -- extended in place --
    /// takes the place of what was queued for it.
    fn store(&mut self, e: Entry) {
        let at = slot_at(e.n, self.head.slots) as u64;
        let bytes = e.bytes(self.head.generation);
        match self.queued.last_mut() {
            Some(last) if last.0 == at => last.1 = bytes,
            _ => self.queued.push((at, bytes)),
        }
    }

    /// The entries noted since this was last asked, for the caller to write
    /// before the bytes they time are written ([`Writes`]); `None` where
    /// there are none.
    pub fn writes(&mut self) -> Option<Writes> {
        if self.queued.is_empty() && self.hint.is_none() {
            return None;
        }
        Some(Writes {
            file: Arc::clone(&self.file),
            entries: std::mem::take(&mut self.queued),
            hint: self.hint.take(),
        })
    }

    /// The record holding writes `first` to `last`, appended at `ms`, the
    /// file's appends standing at `mark` once it was appended. The writes
    /// between the last noted and `first` -- let go of by the feed before
    /// they were noted -- get no time. Kept until [`Self::writes`] hands it
    /// out.
    pub fn note(&mut self, first: u64, last: u64, ms: u64, mark: Mark) {
        if last <= self.top.last {
            return;
        }
        if first > self.top.last + 1 {
            self.push(first - 1, UNKNOWN, mark);
        }
        if self.mine && self.top.ms == ms {
            self.top.last = last;
            self.top.mark = mark;
            self.store(self.top);
        } else {
            self.push(last, ms, mark);
        }
    }

    /// No time for the writes up to `last`.
    pub fn gap(&mut self, last: u64, mark: Mark) {
        self.note(last, last, UNKNOWN, mark)
    }

    fn push(&mut self, last: u64, ms: u64, mark: Mark) {
        let e = Entry {
            n: self.top.n + 1,
            last,
            ms,
            epoch: self.head.epoch,
            mark,
        };
        self.store(e);
        self.top = e;
        self.mine = true;
        if e.n.is_multiple_of(HINT_EVERY) {
            self.hint = Some(e.n);
        }
    }
}

impl Drop for Writer {
    /// What it still holds written, and the hint at the newest entry, for
    /// the next open's and readers' walk.
    fn drop(&mut self) {
        if let Some(w) = self.writes() {
            let _ = w.write();
        }
        let _ = self
            .file
            .write_all_at(&self.top.n.to_le_bytes(), HINT as u64);
    }
}

/// The newest entry of `head`'s times the database file `db` -- `len`
/// bytes, its last write `now` -- holds, for an open to go on from, and
/// whether entries after it were cut: the head moved to an epoch past it
/// where they were. `None` where none holds: the times start over.
fn kept(map: &Map, mut head: Head, db: &File, len: u64, now: u64) -> Option<(Head, Entry, bool)> {
    let newest = newest(map, &head)?;
    let mut e = newest;
    while e.last > now || !e.mark.held_in(db, len) {
        e = before(map, &head, &e)?;
    }
    let cut = e.n != newest.n;
    if cut {
        head.epoch += 1;
        head.base = e.n;
    }
    Some((head, e, cut))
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
    /// writes after `since` that `bytes` -- the file as its reader maps it
    /// -- hold, as far as the entries lead back to it: none where the file
    /// beside it is missing, names another file, or holds no entry reaching
    /// past `since` that the file holds.
    pub fn read(db: &File, path: &Path, since: u64, bytes: &[u8]) -> Option<Times> {
        let file = File::open(path_for(path)).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len < HEAD + SLOT {
            return None;
        }
        let map = Map::new(&file, len).ok()?;
        let head = Head::decode(&map.bytes(0, HINT))?;
        if head.size() != Some(len) || !is(db, &head.id) {
            return None;
        }
        Times::of_entries(&map, &head, bytes, since)
    }

    fn of_entries<W: Words + ?Sized>(
        map: &W,
        head: &Head,
        bytes: &[u8],
        since: u64,
    ) -> Option<Times> {
        // The newest entry the file holds: one noted ahead of bytes not yet
        // written is passed over, and so is one for writes a crash lost
        // that another record took the place of.
        let mut e = newest(map, head)?;
        while !e.mark.held_by(bytes) {
            e = before(map, head, &e)?;
        }
        let mut runs = Vec::new();
        let fence = loop {
            if e.last <= since {
                break e.last;
            }
            runs.push((e.last, e.ms));
            match before(map, head, &e).filter(|p| p.mark.held_by(bytes)) {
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

/// The fuzzer's way in (`fennec-fuzz`'s `times` target): `times`, a times
/// file's bytes, read as [`Times::read`] reads one beside `db`, a database
/// file's bytes, but for the head's naming of the file -- an inode no input
/// can know -- and the times of every write after `since` asked.
#[doc(hidden)]
pub fn read_bytes(times: &[u8], db: &[u8], since: u64) -> Option<Vec<Option<u64>>> {
    let head = Head::decode(times)?;
    if head.size() != Some(times.len()) {
        return None;
    }
    let t = Times::of_entries(times, &head, db, since)?;
    let top = t.runs.last().map_or(since, |r| r.0);
    Some(
        (since..=top.min(since.saturating_add(1 << 12)))
            .map(|l| t.of(l))
            .collect(),
    )
}

/// The fuzzer's other way in: `times` with its head's CRC and every slot's
/// check made anew -- where its magic and version are a head's and it is
/// as long as its slots say -- so that a mutation reaches what is read past
/// them, the way `engine::resum_all` lets one reach past a record's sum.
#[doc(hidden)]
pub fn resum(times: &mut [u8]) {
    let Some(b) = times.get_mut(..HINT) else {
        return;
    };
    if &b[..8] != MAGIC {
        return;
    }
    let crc = head_crc(b);
    b[60..64].copy_from_slice(&crc.to_le_bytes());
    let Some(head) = Head::decode(times) else {
        return;
    };
    if head.size() != Some(times.len()) {
        return;
    }
    for at in (HEAD..times.len()).step_by(SLOT) {
        let w = |i: usize| times.word(at + i * 8);
        let e = Entry {
            n: w(0),
            last: w(1),
            ms: w(2),
            epoch: w(3),
            mark: Mark {
                end: w(4),
                tail: w(5),
            },
        };
        times[at..at + SLOT].copy_from_slice(&e.bytes(head.generation));
    }
}

/// A times file as another process would have written it beside the
/// same bytes: its head's generation `generation` and its file's device
/// and inode `dev` and `ino`, each entry that held under the old
/// generation checked under the new -- what the fuzzer's seeds are made
/// with, the same in every process.
#[doc(hidden)]
pub fn renamed(times: &mut [u8], generation: u64, dev: u64, ino: u64) {
    let Some(mut head) = Head::decode(times) else {
        return;
    };
    if head.size() != Some(times.len()) {
        return;
    }
    for at in (HEAD..times.len()).step_by(SLOT) {
        let w = |i: usize| times.word(at + i * 8);
        let e = Entry {
            n: w(0),
            last: w(1),
            ms: w(2),
            epoch: w(3),
            mark: Mark {
                end: w(4),
                tail: w(5),
            },
        };
        if w(6) == check(head.generation, &e) {
            times[at..at + SLOT].copy_from_slice(&e.bytes(generation));
        }
    }
    head.generation = generation;
    head.id.dev = dev;
    head.id.ino = ino;
    times[..HINT].copy_from_slice(&head.encode());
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

    /// A database file of its signature and some bytes; each write after
    /// them is appended as 16 bytes of its own ([`append`]).
    fn db(d: &Path) -> PathBuf {
        let p = d.join("db.fennec");
        std::fs::write(&p, b"FENECDB\x01 a database's first bytes").unwrap();
        p
    }

    /// Writes `from` to `to` appended to the file, and the mark its appends
    /// then stand at.
    fn append(p: &Path, from: u64, to: u64) -> Mark {
        let mut f = OpenOptions::new().append(true).open(p).unwrap();
        for s in from..=to {
            let mut rec = [0u8; 16];
            rec[..8].copy_from_slice(&s.to_le_bytes());
            rec[8..].copy_from_slice(&mix(s).to_le_bytes());
            std::io::Write::write_all(&mut f, &rec).unwrap();
        }
        mark(p)
    }

    fn mark(p: &Path) -> Mark {
        let f = File::open(p).unwrap();
        Mark::of_file(&f, f.metadata().unwrap().len()).unwrap()
    }

    /// The file cut back to where it stood at `m`.
    fn cut_to(p: &Path, m: Mark) {
        OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_len(m.end)
            .unwrap();
    }

    /// A note, written as its caller writes it.
    fn noted(w: &mut Writer, first: u64, last: u64, ms: u64, mark: Mark) {
        w.note(first, last, ms, mark);
        if let Some(q) = w.writes() {
            q.write().unwrap();
        }
    }

    fn times(p: &Path, since: u64) -> Option<Times> {
        let bytes = std::fs::read(p).unwrap();
        Times::read(&File::open(p).unwrap(), p, since, &bytes)
    }

    #[test]
    fn a_reopened_file_gives_back_each_records_time() {
        let d = dir("reopened");
        let p = db(&d);
        append(&p, 1, 10);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        noted(&mut w, 11, 11, 100, append(&p, 11, 11));
        noted(&mut w, 12, 14, 100, append(&p, 12, 14));
        noted(&mut w, 15, 15, 105, append(&p, 15, 15));
        noted(&mut w, 16, 20, 107, append(&p, 16, 20));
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
        noted(&mut w, 21, 21, 200, append(&p, 21, 21));
        drop(w);
        let t = times(&p, 10).unwrap();
        assert_eq!(t.of(12), Some(100));
        assert_eq!(t.of(21), Some(200));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry noted ahead of its bytes -- a kill between the note and
    /// the write -- times nothing once another record takes their place:
    /// this binary's open cuts it, and one that kept no times, writing
    /// over it, leaves the file holding other bytes there.
    #[test]
    fn entries_past_the_files_end_never_time_the_writes_after_it() {
        let d = dir("past-end");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let seven = append(&p, 6, 7);
        noted(&mut w, 6, 9, 110, append(&p, 8, 9));
        drop(w);
        // A crash lost writes 8 and 9 from the file: it opens at 7.
        cut_to(&p, seven);
        let mut w = Writer::open(&p, 7, 1024).unwrap();
        noted(&mut w, 8, 8, 500, append(&p, 8, 8));
        noted(&mut w, 9, 12, 510, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        // The run 6 to 9 was noted after 9: nothing of it holds.
        assert_eq!(t.of(7), None);
        assert_eq!(t.of(8), Some(500));
        assert_eq!(t.of(9), Some(510));
        assert_eq!(t.of(12), Some(510));

        // The same loss, then writes made by a database that kept no times
        // and left the file beside it: the entries for the lost writes, and
        // the cut of them an open of this binary would have made, time none
        // of the writes made under their numbers.
        let d = dir("past-end-plain");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        noted(&mut w, 6, 9, 110, append(&p, 6, 9));
        drop(w);
        let five = {
            let f = File::open(&p).unwrap();
            Mark::of_file(&f, f.metadata().unwrap().len() - 4 * 16).unwrap()
        };
        cut_to(&p, five);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        std::io::Write::write_all(&mut f, &[0xA5; 4 * 16 + 3]).unwrap();
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(6), None);
        assert_eq!(t.of(9), None);
        // Opened by this binary after them: cut, and synced, before it serves.
        let w = Writer::open(&p, 9, 1024).unwrap();
        assert_eq!(w.top.last, 9);
        assert_eq!(w.top.ms, UNKNOWN);
        assert_eq!(w.head.base, 1);
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(9), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A note's entries reach the file only as its caller writes them --
    /// after the database's lock, before the bytes they time -- the run of
    /// them in one write.
    #[test]
    fn a_notes_entries_wait_for_their_caller_to_write_them() {
        let d = dir("queued");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        let m = append(&p, 1, 3);
        w.note(1, 1, 100, m);
        w.note(2, 2, 101, m);
        w.note(3, 3, 102, m);
        assert_eq!(times(&p, 0).unwrap().of(1), None);
        let q = w.writes().unwrap();
        assert_eq!(q.entries.len(), 3);
        q.write().unwrap();
        assert!(w.writes().is_none());
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), Some(100));
        assert_eq!(t.of(3), Some(102));
        drop(w);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn writes_with_no_entry_are_a_gap() {
        let d = dir("gap");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 3, 100, append(&p, 1, 3));
        // Writes 4 to 6 let go of before they were noted.
        noted(&mut w, 7, 7, 130, append(&p, 4, 7));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(3), Some(100));
        assert_eq!(t.of(5), None);
        assert_eq!(t.of(7), Some(130));
        // The file holds writes up to 9 its times never saw: none for them.
        append(&p, 8, 9);
        let mut w = Writer::open(&p, 9, 1024).unwrap();
        noted(&mut w, 10, 10, 140, append(&p, 10, 10));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(7), Some(130));
        assert_eq!(t.of(9), None);
        assert_eq!(t.of(10), Some(140));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry noted ahead of its bytes is passed over until they reach
    /// the file -- a reader in the process that noted it -- and the ones
    /// before it still time their writes.
    #[test]
    fn an_entry_ahead_of_its_bytes_waits_for_them() {
        let d = dir("ahead");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 2, 100, append(&p, 1, 2));
        let ahead = Mark {
            end: mark(&p).end + 16,
            tail: mix(3),
        };
        noted(&mut w, 3, 3, 120, ahead);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(2), Some(100));
        assert_eq!(t.of(3), None);
        assert_eq!(append(&p, 3, 3), ahead);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(3), Some(120));
        drop(w);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn times_beside_another_file_are_none() {
        let d = dir("another");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 1, 100, append(&p, 1, 1));
        drop(w);
        assert!(times(&p, 0).is_some());
        // Another file renamed into its place.
        let q = d.join("new.fennec");
        std::fs::copy(&p, &q).unwrap();
        std::fs::rename(&q, &p).unwrap();
        assert!(times(&p, 0).is_none());
        // Opened to write, it starts over: nothing before is timed.
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        noted(&mut w, 2, 2, 200, append(&p, 2, 2));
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
        noted(&mut w, 1, 1, 100, append(&p, 1, 1));
        drop(w);
        // Appended to past the first 4 KiB a head names at most.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        std::io::Write::write_all(&mut f, &[7u8; 10 << 10]).unwrap();
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        noted(&mut w, 2, 2, 200, append(&p, 2, 2));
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
            noted(&mut w, s, s, 1000 + s, append(&p, s, s));
        }
        // Read before the writer's drop stores its hint: from the last one
        // stored, walked forward.
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5000), Some(6000));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5000), Some(6000));
        assert_eq!(t.of(5000 - 1000), Some(5000));
        assert_eq!(t.of(10), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The bytes a sink follows as it appends end as the file does,
    /// whatever lengths the appends come in.
    #[test]
    fn the_tail_followed_is_the_files() {
        let mut file = b"FENECDB\x01".to_vec();
        let mut tail = tail_after(0, &file);
        for chunk in [
            &b"abc"[..],
            b"",
            b"defghijk",
            b"l",
            b"mnopqrstuvwxyz0123",
            b"45",
        ] {
            file.extend_from_slice(chunk);
            tail = tail_after(tail, chunk);
            let want = u64::from_le_bytes(file[file.len() - 8..].try_into().unwrap());
            assert_eq!(tail, want, "after {chunk:?}");
        }
    }
}
