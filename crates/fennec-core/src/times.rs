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
//! consecutive records of one millisecond a note hands over are one entry
//! -- or that no time is known for them ([`UNKNOWN`]): a gap, which ends
//! what is served there. `check` binds an entry to its words, its file's
//! generation and the epoch it was written in; a torn one fails it. An
//! entry is written once, by the [`Writes`] it was handed out in, never
//! again with other words: those of two writers may reach the file in
//! either order, and one that never does leaves a gap.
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
//! holds and whose writes the file has is kept, and the epoch moved on past
//! every one the ring holds, so that no entry written after it -- by a
//! crashed process past its file's end, past a gap, or on its way from a
//! writer before -- counts again; synced only where an entry that counted
//! stops counting ([`Writer::open`]).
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
/// writes a second under `--sync always`, an entry a write, and far more
/// where a note hands over many writes of one millisecond as one entry (a
/// write behind's, under `--sync <ms>`).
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

/// A mapping an open to write reads ([`Writer::open`]): no writer of this
/// open stores into it yet, so an entry that fails its check is read once
/// rather than 64 times, 56 of them after a yield -- for each torn slot of
/// a ring an open reads whole. A store still on its way from a writer
/// before, in this process, is of an epoch the open moves past.
struct Still<'a>(&'a Map);

impl Words for Still<'_> {
    const LIVE: bool = false;
    fn word(&self, at: usize) -> u64 {
        self.0.word(at)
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

/// The words of the slot at byte `at`, and its check word.
fn words_at<W: Words + ?Sized>(map: &W, at: usize) -> (Entry, u64) {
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
    (e, map.word(at + 48))
}

/// Whether `e` counts under `head`: at or before the base, whatever its
/// epoch, and past it only the epoch's own -- the entries a process before
/// wrote past what its open kept are an epoch before (`Writer::open`).
fn counts(head: &Head, e: &Entry) -> bool {
    e.n <= head.base || e.epoch == head.epoch
}

/// Entry `n` as it stands, if a whole one of the file's generation is
/// there and counts. Where the slot holds entry `n` and its check fails it
/// is read again a few times: a writer's `pwrite` caught half way ends
/// within them; one torn by a power cut stays torn. A check word of zero
/// is a slot never written -- a real entry's is one in 2^64 -- read once.
fn read_slot<W: Words + ?Sized>(map: &W, head: &Head, n: u64) -> Option<Entry> {
    let at = slot_at(n, head.slots);
    for round in 0..64 {
        let c1 = map.word(at + 48);
        let (e, c2) = words_at(map, at);
        if c1 == c2 && (e.n != n || c1 == 0) {
            // Another wrap's, never written, or another file's.
            return None;
        }
        if e.n == n && c1 == c2 && c1 == check(head.generation, &e) {
            return counts(head, &e).then_some(e);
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
    /// The newest entry, and whether it is still this writer's alone --
    /// noted and not yet handed out ([`Self::writes`]): only then is it
    /// extended in place.
    top: Entry,
    mine: bool,
    /// The entries noted since the last [`Self::writes`], each with its
    /// place in the file, and the hint to store once they are. Its buffer
    /// is kept from note to note.
    queued: Vec<(u64, [u8; SLOT])>,
    hint: Option<u64>,
}

/// An entry's place in the file, and its bytes.
type Slot = (u64, [u8; SLOT]);

/// Entries a [`Writer`] noted, to be written by the caller of a write
/// behind the database's lock or of its durability, once that lock is let
/// go, before that call's own write to the file. Not under it: a `pwrite`
/// changes the file's modification time, which takes a handle on the file
/// system's journal (ext4's), and a commit of the database's own fsync can
/// hold that for milliseconds, every writer waiting meanwhile -- under
/// `--sync 250`, a pwrite an entry under the lock wrote 3-10% fewer rows.
///
/// Each entry is in one `Writes` alone, never written again with other
/// words (`Writer::writes`): the `Writes` of two writers may reach the
/// file in either order, and an entry whose `Writes` never does -- a
/// durability dropped unrun, a panic, a kill -- is a gap, the times after
/// it leading back to no entry before. Nor need it reach the file before
/// the bytes it times: a durability writes every writer's pending bytes,
/// whose entries their own callers write, and a reader takes an entry only
/// where the file holds the bytes it was noted after.
#[must_use]
pub struct Writes {
    file: Arc<File>,
    /// The entries: up to two here -- a note's as a rule, a write's under
    /// `--sync always` -- or every one in `more`, so that a note allocates
    /// nothing under the database's lock but where it hands over three or
    /// more (a write behind's, once in 64 KiB appended, or a sync's).
    two: [Slot; 2],
    held: usize,
    more: Vec<Slot>,
    hint: Option<u64>,
}

impl Writes {
    /// Each run of entries in slots one after another in one `pwrite` --
    /// a note's, as a rule, but where the ring wraps -- then the hint.
    pub fn write(&self) -> io::Result<()> {
        if self.more.is_empty() {
            write_runs(&self.file, &self.two[..self.held], &mut [0; 2 * SLOT])?;
        } else {
            write_runs(&self.file, &self.more, &mut vec![0; self.more.len() * SLOT])?;
        }
        if let Some(n) = self.hint {
            self.file.write_all_at(&n.to_le_bytes(), HINT as u64)?;
        }
        Ok(())
    }

    /// Whether `w` handed it out: an error writing it is news of `w`'s
    /// file alone.
    pub fn is_of(&self, w: &Writer) -> bool {
        Arc::ptr_eq(&self.file, &w.file)
    }

    /// How many entries it holds.
    pub fn len(&self) -> usize {
        self.held + self.more.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `entries` into `file`, those in slots one after another in one `pwrite`
/// through `run`, which holds them all.
fn write_runs(file: &File, entries: &[Slot], run: &mut [u8]) -> io::Result<()> {
    let (mut at, mut len) = (0, 0);
    for (place, bytes) in entries {
        if len > 0 && *place != at + len as u64 {
            file.write_all_at(&run[..len], at)?;
            len = 0;
        }
        if len == 0 {
            at = *place;
        }
        run[len..len + SLOT].copy_from_slice(bytes);
        len += SLOT;
    }
    if len > 0 {
        file.write_all_at(&run[..len], at)?;
    }
    Ok(())
}

impl Writer {
    /// The times beside `db`, a database whose last write is `now`, as it
    /// is opened to be written: those its file holds kept, a new file's
    /// head written otherwise. Settled first, before a write of this open
    /// can reach the file ([`kept`]): the newest entry the file holds is
    /// kept, and the epoch moved on past every epoch the ring holds, so
    /// that no entry past it counts again -- one noted for a write a crash
    /// lost, or past a gap a `Writes` never written left, or still on its
    /// way from a writer before. Synced only where an entry that counted
    /// stops counting, the open's one `fsync`, or two where an entry of an
    /// epoch before lies among those kept: it is zeroed and that synced
    /// before the head counts it. Its own sink's writes are what a sink
    /// notes ([`Self::note`]).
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
                .and_then(|head| kept(&Still(&map), head, &db_file, len, now))
        };
        let file = Arc::new(file);
        if let Some(k) = kept {
            let top = k.top;
            let mut w = Writer {
                file,
                head: k.head,
                top,
                mine: false,
                queued: Vec::new(),
                hint: None,
            };
            if !k.stale.is_empty() {
                for &at in &k.stale {
                    w.file.write_all_at(&[0; SLOT], at as u64)?;
                }
                w.file.sync_data()?;
            }
            w.store_head()?;
            if k.cut {
                w.file.sync_data()?;
            }
            if top.last < now {
                // Writes the file holds past every entry it holds -- written
                // through as they were appended, a kill before their entry,
                // or by a database that kept none -- have none.
                w.push(now, UNKNOWN, opened);
                w.writes().map_or(Ok(()), |q| q.write())?;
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
        w.writes().map_or(Ok(()), |q| q.write())?;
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
    /// or fails its check. Stored again before it is handed out, the newest
    /// -- extended in place -- takes the place of what was queued for it.
    fn store(&mut self, e: Entry) {
        let at = slot_at(e.n, self.head.slots) as u64;
        let bytes = e.bytes(self.head.generation);
        match self.queued.last_mut() {
            Some(last) if last.0 == at => last.1 = bytes,
            _ => self.queued.push((at, bytes)),
        }
    }

    /// The entries noted since this was last asked, for the caller to write
    /// ([`Writes`]); `None` where there are none. The newest of them is no
    /// longer extended in place: a note after it in the same millisecond
    /// takes an entry of its own. Extended, two copies of one slot went out
    /// in two `Writes`, and the older reaching the file last -- two
    /// durabilities run in the other order, or the newer never run -- left
    /// the slot short of the writes the entry after it starts from, those
    /// writes then sent with that entry's time, an hour later on a quiet
    /// primary (`two_notes_of_one_millisecond_written_in_the_other_order`).
    pub fn writes(&mut self) -> Option<Writes> {
        if self.queued.is_empty() && self.hint.is_none() {
            return None;
        }
        self.mine = false;
        let mut two = [(0, [0; SLOT]); 2];
        let (held, more) = match self.queued.len() {
            n @ 0..=2 => {
                two[..n].copy_from_slice(&self.queued);
                (n, Vec::new())
            }
            // A copy, the writer's buffer kept for the notes after.
            _ => (0, self.queued.to_vec()),
        };
        self.queued.clear();
        Some(Writes {
            file: Arc::clone(&self.file),
            two,
            held,
            more,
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

/// What an open keeps of its times ([`kept`]).
struct Kept {
    /// The head to go on under: an epoch past every one in the ring, its
    /// base the entry kept.
    head: Head,
    top: Entry,
    /// Whether an entry past `top` counted under the head before: the new
    /// head must reach the disk before the database serves, or a power cut
    /// brings that entry back.
    cut: bool,
    /// The places of entries of an epoch before that lie past the old base
    /// and at or before `top`: counted by the new base, they are zeroed
    /// first, and that synced.
    stale: Vec<usize>,
}

/// The newest entry of `head`'s times the database file `db` -- `len`
/// bytes, its last write `now` -- holds, for an open to go on from, and the
/// head to go on under. `None` where none holds: the times start over.
///
/// The walk to the newest stops at the first slot missing an entry, so an
/// entry past a gap -- a `Writes` never written, a page a power cut lost --
/// is not met by it: so every slot is read once (3.5 MiB at most, an open's
/// alone), and the epoch moved past every one they hold, at every open.
/// Moved only where the walk cut something, an entry past a gap kept its
/// epoch, and the next process's write made byte for byte at its place --
/// a client's retry, an id given again -- took its time
/// (`an_entry_past_a_gap_never_survives_the_open`). Moved past the ring's,
/// not the head's alone: a head a power cut lost leaves entries of the
/// epoch it named, which the next move would otherwise count again.
fn kept<W: Words + ?Sized>(map: &W, head: Head, db: &File, len: u64, now: u64) -> Option<Kept> {
    let mut top = newest(map, &head)?;
    while top.last > now || !top.mark.held_in(db, len) {
        top = before(map, &head, &top)?;
    }
    let (mut cut, mut stale, mut epoch) = (false, Vec::new(), head.epoch);
    for i in 0..head.slots {
        let at = HEAD + i as usize * SLOT;
        let (e, c) = words_at(map, at);
        if c == 0 || c != check(head.generation, &e) || slot_at(e.n, head.slots) != at {
            continue;
        }
        epoch = epoch.max(e.epoch);
        match (counts(&head, &e), e.n > top.n) {
            (true, true) => cut = true,
            (false, false) => stale.push(at),
            _ => {}
        }
    }
    Some(Kept {
        head: Head {
            epoch: epoch.checked_add(1)?,
            base: top.n,
            ..head
        },
        top,
        cut,
        stale,
    })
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
        assert_eq!(q.len(), 3);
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

    /// Two notes of one millisecond, each handed out, their `Writes` run on
    /// two threads after the lock, the later note's first: each its own
    /// entry, so whichever reaches the file last, every write keeps the
    /// time it was appended at. Extended in place, the older copy of the
    /// slot written last left it short, and write 8 went out with the next
    /// entry's time, an hour later.
    #[test]
    fn two_notes_of_one_millisecond_written_in_the_other_order() {
        let d = dir("order");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 5, 100, append(&p, 1, 5));
        let a = w.writes().unwrap();
        w.note(6, 8, 100, append(&p, 6, 8));
        let b = w.writes().unwrap();
        b.write().unwrap();
        a.write().unwrap();
        // The next write, an hour later.
        noted(&mut w, 9, 12, 3_600_100, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(12), Some(3_600_100));
        assert_eq!(t.of(8), Some(100), "write 8 was appended at 100");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same, the later note's `Writes` dropped unwritten -- a
    /// durability never run: a panic, an exit holding the lock: a gap, its
    /// writes timed by no entry after it.
    #[test]
    fn a_notes_writes_never_written_are_a_gap() {
        let d = dir("dropped");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        w.note(6, 8, 100, append(&p, 6, 8));
        drop(w.writes().unwrap());
        noted(&mut w, 9, 12, 3_600_100, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 timed by write 9's run");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry past a gap -- a later note's `Writes` written, an earlier
    /// one's not, then a kill that lost their records -- which the next
    /// open's walk does not reach, stopping at the gap, counts no more once
    /// it is open: the epoch moved past it, a record the next process makes
    /// byte for byte at its place is not given the lost one's time.
    #[test]
    fn an_entry_past_a_gap_never_survives_the_open() {
        let d = dir("hole");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        w.note(6, 8, 110, append(&p, 6, 8));
        let a = w.writes().unwrap();
        noted(&mut w, 9, 12, 120, append(&p, 9, 12));
        drop(a); // killed before its pwrite
        std::mem::forget(w); // a kill: no drop
        cut_to(&p, five); // the records were lost too
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        assert_eq!((w.head.epoch, w.head.base), (1, 1), "entry 3 cut");
        // The next process writes 6-8 (noted), then 9-12 with the same
        // bytes, written through and killed before its note.
        noted(&mut w, 6, 8, 500, append(&p, 6, 8));
        append(&p, 9, 12);
        std::mem::forget(w);
        let w = Writer::open(&p, 12, 1024).unwrap();
        drop(w);
        let t = times(&p, 5).unwrap();
        assert_eq!(t.of(8), Some(500));
        assert_eq!(t.of(12), None, "the lost write's time lent to write 12");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry of an epoch before, left in a slot whose own entry was
    /// never written, and counted by no head while it lay past the base,
    /// would count once an open moved the base past it: zeroed first, it
    /// lends a lost write's time to no write made byte for byte at its
    /// place.
    #[test]
    fn an_entry_of_an_epoch_before_among_those_kept_times_nothing() {
        let d = dir("stale");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 8, 110, append(&p, 6, 8));
        drop(w);
        // A crash lost writes 6 to 8; the next process makes them again,
        // byte for byte, its entry for them never written.
        cut_to(&p, five);
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        w.note(6, 8, 500, append(&p, 6, 8));
        drop(w.writes().unwrap());
        noted(&mut w, 9, 12, 600, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "the first entry 2 counts past the base");
        // Opened again, its base past entry 2.
        let w = Writer::open(&p, 12, 1024).unwrap();
        assert_eq!(w.head.base, 3);
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 given the lost write 8's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A note's `Writes` of a writer before, in this process, written after
    /// an open of the same file -- a tenant closed and opened again before a
    /// durability of the one before had run -- times nothing: the open
    /// moved the epoch though it cut nothing. Kept, the entry stood before
    /// the new writer's next, which starts past writes 9 and 10 the file
    /// held at the open with no time, and gave them its time.
    #[test]
    fn a_note_of_a_writer_before_written_after_the_open_times_nothing() {
        let d = dir("late");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        w.note(6, 8, 110, append(&p, 6, 8));
        let late = w.writes().unwrap();
        append(&p, 9, 10); // written through, never noted
        drop(w);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        late.write().unwrap();
        noted(&mut w, 11, 12, 500, append(&p, 11, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(10), None, "write 10 given write 12's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An open moves the epoch past every one its ring holds, not past its
    /// head's alone: a head a power cut lost -- the one before back in its
    /// place -- leaves entries of the epoch it named, which a move past the
    /// head's would count again, and a record made byte for byte at a lost
    /// one's place would take its time.
    #[test]
    fn an_entry_of_a_head_a_power_cut_lost_counts_no_more() {
        let d = dir("lost-head");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        drop(w);
        let five = mark(&p);
        let head = |b: Option<&[u8]>| {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path_for(&p))
                .unwrap();
            let mut h = vec![0u8; HEAD];
            match b {
                Some(b) => f.write_all_at(b, 0).unwrap(),
                None => f.read_exact_at(&mut h, 0).unwrap(),
            }
            h
        };
        let before = head(None);
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 8, 500, append(&p, 6, 8));
        drop(w);
        // The power cut: writes 6 to 8 lost, and the head this open wrote.
        cut_to(&p, five);
        head(Some(&before));
        // The next process makes them again, byte for byte, written through
        // and killed before its note.
        let w = Writer::open(&p, 5, 1024).unwrap();
        append(&p, 6, 8);
        std::mem::forget(w);
        drop(Writer::open(&p, 8, 1024).unwrap());
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 given the lost write 8's time");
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
