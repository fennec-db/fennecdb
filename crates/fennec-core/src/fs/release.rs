//! A large file a database lets go of -- the one a compact or an image
//! replaced, a tenant's deleted, the scratch file of a compact in turn --
//! emptied a step at a time on a thread of its own, then closed: Linux and
//! Android alone (docs/design/storage.md#a-replaced-file-let-go-of-in-steps;
//! the rule is src/engine/CLAUDE.md's).
//!
//! Why: on a file system mounted with `discard` the last close of an
//! unlinked file sends a discard for every block it held, at once, and on a
//! device that discards slowly the disk's queue holds every read and fsync
//! behind them -- about 0.25 s a gigabyte in Docker Desktop's VM, whose ext4
//! is mounted so: a compact's 2 GB file let go of held every connection of a
//! `--sync always` server for 0.25 to 0.4 s, the thread with the write lock
//! waiting on a page fault or the sync log's fsync (`submit_bio_wait`,
//! `folio_wait_bit_common`). Cut a step at a time and each step's fsync
//! committed, the discards go a step's worth a commit, which is all a read
//! or an fsync waits behind. RocksDB lets go of a deleted file the same way
//! (`DeleteScheduler`, `bytes_max_delete_chunk`). macOS's APFS and
//! Windows' NTFS issue no discard as a file goes -- trims are the volume's
//! own business, later -- so there a file is closed as it always was.
//!
//! A file is cut only once nothing else can read it: no mapping of it left
//! in this process ([`mapped`], which every [`super::Mapping`] notes as it
//! is made and as it goes: the stores' and a pin's, a stream's seed or an
//! image going out among them -- cut under a mapping, a read of a page past
//! the new end is `SIGBUS`), and no open of it in this process but this
//! one, nor in another -- a `fennec --read-only`, a copy by `cp` -- which a
//! write lease is refused while one stands ([`alone`]), on a file system
//! whose lease is known to count every open and mapping of the file
//! ([`counted`]). And only a file with no name left (`st_nlink` 0): one a
//! hard link still names is another's file, closed as it is. A crash or a
//! kill partway leaves an unlinked inode alone, which the file system frees
//! -- at the process's end, or at the next mount after a power cut -- and
//! nothing reopens it: no name leads to it.

// A file let go of in steps: `fstatfs`, `mmap` and a thread of its own.
#![allow(unsafe_code)]

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What a step cuts off a file at most: the discards one commit carries.
/// Measured with a `--sync always` server beside a 1.5 GB file let go of
/// on the same disk (docs/design/storage.md).
const STEP: u64 = 32 << 20;

/// The wait after each step, and between two looks at a file not yet
/// alone. One step a pace whatever the number of files, so that 2 GB goes
/// in about four seconds.
const PACE: Duration = Duration::from_millis(50);

/// How long a file no mapping holds waits to be the only open of itself,
/// looked at with every pace: past it, closed as it is, the space held no
/// longer than before. Another process's open is the reader's to end; a
/// lease a file system refuses whatever stands (one keeping its own
/// counts) is refused for good, and is the case this bounds.
const ALONE_WITHIN: Duration = Duration::from_secs(5);

/// The looks at a file a mapping holds slow down to one every this many
/// paces, 5 s: a pin may stand for minutes (a backup streamed out), and the
/// thread then wakes 20 times a second for nothing.
const LOOKS_MOST: u32 = 100;

/// The most the files waiting to be let go of may hold together: a file
/// that would take them past it is closed as it is, unless it is the only
/// one -- a compact's file, the case all this is for, is let go of in steps
/// whatever its size. One step a pace gives back 640 MiB a second, so what
/// this holds goes in 13 s; a file is queued only past a step, so it holds
/// 256 descriptors at most, a quarter of the 1 024 a shell gives a process,
/// as `accept`'s held refusals keep to. Deleting a thousand tenants of 100
/// MB queued all of them: 100 GB held back for 160 s and a thousand
/// descriptors. Past it a file's discards go at once, as before, each
/// delete's with its own request rather than one burst.
const HELD_MOST: u64 = 8 << 30;

/// The room a volume keeps beyond what the files waiting on it hold: with
/// less, they go at once. It is what the database's writes have to land in
/// between two looks -- a pace, a step's fsync, the closes of the look
/// before -- without a refusal: a gigabyte is about half a second of a
/// sequential write on an NVMe disk. With none, the queue could hold back
/// all but the volume's last bytes (80 MB free, 70 held), and a write past
/// them is a storage error, which stops every write until the database is
/// opened again, where closing the files at once costs a pause. A volume
/// with less than this to spare lets its files go as they always did.
const RESERVE: u64 = 1 << 30;

/// The mappings alive in this process, by the device and inode of the
/// file each maps: what a file's release waits for. Rarely touched -- a
/// mapping is made at an open, a rewrite and a handover past the room --
/// and short.
static MAPPED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// The files being let go of, and whether the thread doing it runs.
static RELEASING: Mutex<Releasing> = Mutex::new(Releasing {
    files: Vec::new(),
    looking: 0,
    running: false,
});

/// A test's step and pace (0: [`STEP`], [`PACE`]): a file of a few
/// megabytes then takes several steps in a few milliseconds.
static STEP_SET: AtomicU64 = AtomicU64::new(0);
static PACE_SET: AtomicU64 = AtomicU64::new(0);

struct Releasing {
    files: Vec<Old>,
    /// What the files the thread took for its look hold: out of `files`
    /// meanwhile, and still held.
    looking: u64,
    running: bool,
}

/// A file being let go of: its handle, the only one left in this process,
/// and where it ends now.
struct Old {
    file: File,
    dev: u64,
    ino: u64,
    len: u64,
    steps: u32,
    /// The looks that found it mapped.
    mapped: u32,
    /// The looks that found it mapped or not yet alone: a test's event to
    /// wait on, rather than a time ([`ReleaseWatch::waited`]), read by
    /// nothing a release binary holds.
    #[cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]
    waited: u32,
    /// When it was first found unmapped, once it was; the paces to skip
    /// before the next look, and how many the last wait skipped.
    unmapped: Option<Instant>,
    skip: u32,
    skipped: u32,
    /// Known to be alone: nothing can open or map it after that, no name
    /// leading to it and its one handle this one.
    alone: bool,
}

/// What the files of one look still hold on a volume, and the room it has
/// left (`u64::MAX` where it cannot be asked). A volume is its device
/// number: Btrfs gives each subvolume its own, and its own `f_fsid` too
/// (the subvolume's id folded in), so the files on two subvolumes of one
/// pool are judged apart, each against the whole pool's room -- together
/// they may hold up to twice what it has to spare. Unfolding the pool's id
/// takes the subvolume's, from an ioctl of Btrfs' own or Linux 6.10's
/// `statx`: no key a `statfs` gives alone.
struct Room {
    dev: u64,
    held: u64,
    free: u64,
    /// A file on it closed since `free` was asked: asked again, through the
    /// next file on the volume, before that one is judged. Credited with the
    /// closed file's length instead, a look counted room no close gave: a
    /// file another open still holds frees nothing as it is closed here --
    /// on a 290 MB ext4 volume with 109 MiB free, two 40 MiB files closed
    /// under another's open left the free space as it was, and that look
    /// counted 80 MiB back. A file system that frees a closed file's blocks
    /// some time after the close shows them to a later look: meanwhile
    /// more files go at once than had to, a pause rather than a refusal.
    stale: bool,
}

impl Room {
    /// Whether the volume has less than [`RESERVE`] left beyond what the
    /// steps hold back on it: then a file goes at once, as many as it takes.
    fn short(&self) -> bool {
        self.held.saturating_add(RESERVE) > self.free
    }
}

/// The room `file`'s volume gives this process, `u64::MAX` where it cannot
/// be asked: a volume that cannot say is never short.
fn free(file: &File) -> u64 {
    volume(file).map_or(u64::MAX, |v| v.1)
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn step() -> u64 {
    match STEP_SET.load(Ordering::Relaxed) {
        0 => STEP,
        s => s,
    }
}

/// The largest file closed as it is, a step's: what its close lets go of
/// is what a step would.
pub(super) fn least() -> u64 {
    step()
}

fn pace() -> Duration {
    match PACE_SET.load(Ordering::Relaxed) {
        0 => PACE,
        us => Duration::from_micros(us),
    }
}

/// A mapping of `file` made: noted until [`unmapped`], by the key returned.
/// A file that cannot be asked has its mapping refused. A file is mapped
/// on a 64-bit target alone.
#[cfg(target_pointer_width = "64")]
pub(super) fn mapping(file: &File) -> std::io::Result<(u64, u64)> {
    let m = file.metadata()?;
    let key = (m.dev(), m.ino());
    locked(&MAPPED).push(key);
    Ok(key)
}

/// A mapping gone, after its `munmap`.
#[cfg(target_pointer_width = "64")]
pub(super) fn unmapped(key: (u64, u64)) {
    let mut m = locked(&MAPPED);
    if let Some(i) = m.iter().position(|k| *k == key) {
        m.swap_remove(i);
    }
}

fn mapped(dev: u64, ino: u64) -> bool {
    locked(&MAPPED).contains(&(dev, ino))
}

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn pthread_create(
        thread: *mut usize,
        attr: *const u8,
        start: extern "C" fn(*mut u8) -> *mut u8,
        arg: *mut u8,
    ) -> i32;
    fn pthread_detach(thread: usize) -> i32;
    // 64-bit counts on every target: `fstatfs64` where a 32-bit `fstatfs`
    // has 32-bit ones (glibc's; bionic's are the same struct either way),
    // musl's `fstatfs` having 64-bit counts and no other name.
    #[cfg_attr(
        all(target_pointer_width = "32", not(target_env = "musl")),
        link_name = "fstatfs64"
    )]
    fn fstatfs(fd: i32, buf: *mut [u64; 32]) -> i32;
}

/// The volume `file` is on: its kind (`statfs`'s `f_type`) and the bytes
/// it gives this process (`f_bavail` blocks of `f_frsize`, of `f_bsize`
/// where a kernel gives none); `None` where it cannot be asked. On a 64-bit
/// target every field is eight bytes; on a 32-bit one the kind and the
/// block size are four and the counts eight from byte 8 on, the fragment
/// size four at byte 60 (the kernel's `statfs64`, which glibc's, musl's and
/// bionic's lay out alike), read as a little-endian target lays it, as
/// every 32-bit one this ships for is. Where a kind is four bytes before
/// four of the block size -- a 32-bit big-endian target, s390x -- the kind
/// read is the block size, on no list, and nothing is cut.
fn volume(file: &File) -> Option<(u32, u64)> {
    // Larger than any of the structs (120 bytes), 8-aligned as they are.
    let mut b = [0u64; 32];
    // SAFETY: the descriptor is open across the call, and `b` is a writable
    // buffer longer than the struct the call fills; it keeps no pointer.
    if unsafe { fstatfs(file.as_raw_fd(), &mut b) } != 0 {
        return None;
    }
    #[cfg(target_pointer_width = "64")]
    let (kind, block, avail, fragment) = (b[0] as u32, b[1], b[4], b[9]);
    #[cfg(not(target_pointer_width = "64"))]
    let (kind, block, avail, fragment) = (b[0] as u32, b[0] >> 32, b[3], b[7] >> 32);
    let unit = match fragment {
        0 => block,
        f => f,
    };
    Some((kind, avail.saturating_mul(unit)))
}

/// Whether a write lease on a file of this kind of file system counts every
/// open and every mapping of it: ext2/3/4, XFS, Btrfs and F2FS, block file
/// systems whose mapping holds the file it was made through, and so that
/// file's count, until it goes -- each seen refusing the lease beside a
/// mapping whose descriptor was closed (this module's tests, kernel 6.12,
/// the last three on loop mounts). An allow-list, not a deny-list: overlayfs
/// points a mapping at the file beneath it, so a reader that mapped the
/// file and closed its descriptor counts on neither inode the lease asks
/// about -- Docker's root, kernel 6.12: the lease granted and the reader
/// `SIGBUS` at the first cut -- and a file system that keeps its own counts
/// (NFS, FUSE, a share) may grant one beside another machine's open. The
/// next such file system nobody named would be cut under its readers; one
/// left off this list is closed as it is, which costs a pause on a
/// `discard` mount, never a reader.
fn counted(kind: u32) -> bool {
    const EXT4: u32 = 0xEF53;
    const XFS: u32 = 0x5846_5342;
    const BTRFS: u32 = 0x9123_683E;
    const F2FS: u32 = 0xF2F5_2010;
    matches!(kind, EXT4 | XFS | BTRFS | F2FS)
}

/// Whether `file` is the only open of its inode, in this process and every
/// other: a write lease is granted only then (`F_SETLEASE`, `F_WRLCK`,
/// Linux 5.3's count of the opens to read and to write), and let go of at
/// once -- a lease is no lock anything here keeps. `None` where none can be
/// asked for -- leases turned off, a file this user does not own -- and the
/// file is closed as it is. No open can come between the grant and the cut
/// but one through `/proc/<pid>/fd`, no name leading to the file.
fn alone(file: &File) -> Option<bool> {
    const F_SETLEASE: i32 = 1024;
    const F_WRLCK: i32 = 1;
    const F_UNLCK: i32 = 2;
    // SAFETY: the descriptor is `file`'s, open across both calls, which take
    // an `int` and touch no memory of ours.
    if unsafe { fcntl(file.as_raw_fd(), F_SETLEASE, F_WRLCK) } == 0 {
        // SAFETY: as above.
        unsafe { fcntl(file.as_raw_fd(), F_SETLEASE, F_UNLCK) };
        return Some(true);
    }
    match std::io::Error::last_os_error() {
        e if e.kind() == std::io::ErrorKind::WouldBlock => Some(false),
        e => {
            said("a write lease", &e);
            None
        }
    }
}

/// A release that failed, on stderr: the file is then closed as it stands,
/// as it was before files were let go of in steps -- its discards at once,
/// the database going on -- and the same line is said once, not for every
/// file it happens to.
#[cold]
fn said(what: &str, e: &std::io::Error) {
    use std::io::Write;
    static SAID: Mutex<Option<String>> = Mutex::new(None);
    let line = format!(
        "a file being let go of in steps was closed as it stood, {what} having failed: {e}"
    );
    let mut said = locked(&SAID);
    if said.as_deref() != Some(line.as_str()) {
        let _ = std::io::stderr().write_all(format!("{line}\n").as_bytes());
        *said = Some(line);
    }
}

/// Lets go of `file` a step at a time ([`self`]) where it is an unlinked
/// regular file of more than a step on a file system whose lease counts
/// every open of it ([`counted`]), and the files waiting hold little enough
/// ([`HELD_MOST`]); else closes it here, as a drop would. Cheap enough for
/// the write lock a rewrite's swap holds: a `statx`, a `statfs`, a lock and
/// a push, and once in a while the thread made.
pub fn release(file: File) {
    let Ok(m) = file.metadata() else { return };
    // A test watching this file learns it was handed over.
    #[cfg(any(test, debug_assertions))]
    watch::handed(&m);
    if !(m.is_file() && m.len() > step()) {
        let_go(file, m.dev(), m.ino(), 0, 0);
        return;
    }
    // Asked before the lock, and only of a file a step could cut.
    let cut = m.nlink() == 0 && volume(&file).is_some_and(|v| counted(v.0));
    let mut r = locked(&RELEASING);
    let held = r
        .files
        .iter()
        .fold(r.looking, |n, o| n.saturating_add(o.len));
    if !cut || (held > 0 && held.saturating_add(m.len()) > HELD_MOST) {
        // Closed after the lock is let go of.
        drop(r);
        let_go(file, m.dev(), m.ino(), 0, 0);
        return;
    }
    r.files.push(Old {
        file,
        dev: m.dev(),
        ino: m.ino(),
        len: m.len(),
        steps: 0,
        mapped: 0,
        waited: 0,
        unmapped: None,
        skip: 0,
        skipped: 0,
        alone: false,
    });
    if !r.running {
        let mut thread = 0usize;
        // SAFETY: `thread` is written by the call; a null `attr` is the
        // default; `releasing` takes no argument and reads only the
        // statics, so the null one is never read.
        let made = unsafe {
            pthread_create(
                &mut thread,
                std::ptr::null(),
                releasing,
                std::ptr::null_mut(),
            )
        };
        match made {
            0 => {
                // SAFETY: a thread just made, never joined: its resources
                // go as it ends.
                unsafe { pthread_detach(thread) };
                r.running = true;
            }
            // No thread: closed here, as before.
            e => {
                let old = r.files.pop();
                drop(r);
                if let Some(o) = old {
                    o.let_go();
                }
                said("making its thread", &std::io::Error::from_raw_os_error(e));
            }
        }
    }
}

/// The releasing thread: a look at each file every pace, a step of the
/// first that may take one, until none is left. A thread of the system's,
/// as a compact's steps' (`fs::Steps`), running no Rust that may panic.
extern "C" fn releasing(_: *mut u8) -> *mut u8 {
    loop {
        std::thread::sleep(pace());
        let files = {
            let mut r = locked(&RELEASING);
            r.looking = r.files.iter().fold(0, |n, o| n.saturating_add(o.len));
            std::mem::take(&mut r.files)
        };
        // The room each volume has, asked once a look against all its
        // files hold: judged against one file's length, a thousand deleted
        // tenants each passed on a disk with room for any one of them.
        let mut rooms: Vec<Room> = Vec::new();
        let files: Vec<(Old, usize)> = files
            .into_iter()
            .map(|o| match rooms.iter().position(|r| r.dev == o.dev) {
                Some(i) => {
                    rooms[i].held = rooms[i].held.saturating_add(o.len);
                    (o, i)
                }
                None => {
                    rooms.push(Room {
                        dev: o.dev,
                        held: o.len,
                        free: free(&o.file),
                        stale: false,
                    });
                    (o, rooms.len() - 1)
                }
            })
            .collect();
        let mut kept = looked(files, &mut rooms);
        let mut r = locked(&RELEASING);
        r.looking = 0;
        // The files kept first, in the order they came: the oldest is cut.
        kept.append(&mut r.files);
        r.files = kept;
        if r.files.is_empty() {
            r.running = false;
            return std::ptr::null_mut();
        }
    }
}

/// One look at `files`, each on the volume of `rooms` its index names: the
/// files kept for the next, in their order. A file let go of is closed here
/// ([`let_go`]), and the next file on its volume asks the room again before
/// it is judged. No lock held across a step: its fsync waits for the
/// discards, and a swap's `release` under the write lock would wait for it.
fn looked(files: Vec<(Old, usize)>, rooms: &mut [Room]) -> Vec<Old> {
    let mut stepped = false;
    let mut kept = Vec::new();
    for (mut o, i) in files {
        let Some(room) = rooms.get_mut(i) else {
            kept.push(o);
            continue;
        };
        if std::mem::take(&mut room.stale) {
            room.free = free(&o.file);
        }
        if o.look(room, &mut stepped) {
            kept.push(o);
            continue;
        }
        room.held = room.held.saturating_sub(o.len);
        room.stale = true;
        o.let_go();
    }
    kept
}

/// Closes `file`, let go of in `steps` steps after `mapped` looks found it
/// mapped -- `(0, 0)`: closed as it was -- unless a test watches it
/// ([`ReleaseWatch`]), which then keeps it open, its inode number its own,
/// until it lets the watch go. A release binary has no watch, and closes
/// it here, as a drop would.
fn let_go(file: File, dev: u64, ino: u64, steps: u32, mapped: u32) {
    #[cfg(any(test, debug_assertions))]
    let Some(file) = watch::kept(file, (dev, ino), (steps, mapped)) else {
        return;
    };
    #[cfg(not(any(test, debug_assertions)))]
    let _ = (dev, ino, steps, mapped);
    drop(file);
}

impl Old {
    /// Closed: its look let it go, or no thread could be made for it.
    fn let_go(self) {
        let_go(self.file, self.dev, self.ino, self.steps, self.mapped);
    }

    /// One look: whether the file is kept for the next. A step at most
    /// across the files of a look (`stepped`).
    fn look(&mut self, room: &Room, stepped: &mut bool) -> bool {
        // A volume with less room left than the files waiting on it hold,
        // and `RESERVE`, has them back at once, the oldest first, until
        // what is left fits: a write refused for room is a storage error,
        // which stops every write until the database is opened again, where
        // a pause is a pause. Asked of a file a mapping holds too: closed,
        // it goes as the mapping does.
        if room.short() {
            return false;
        }
        if self.skip > 0 {
            self.skip -= 1;
            return true;
        }
        if !self.alone {
            if mapped(self.dev, self.ino) {
                self.mapped += 1;
                self.waited += 1;
                self.skipped = (self.skipped * 2).clamp(1, LOOKS_MOST);
                self.skip = self.skipped;
                return true;
            }
            let since = *self.unmapped.get_or_insert_with(Instant::now);
            match alone(&self.file) {
                Some(true) => self.alone = true,
                Some(false) if since.elapsed() < ALONE_WITHIN => {
                    self.waited += 1;
                    return true;
                }
                _ => return false,
            }
        }
        if std::mem::replace(stepped, true) {
            return true;
        }
        // The last step is the close: at most a step's blocks.
        let to = self.len.saturating_sub(step());
        if to == 0 {
            return false;
        }
        // Its fsync commits the step's freed blocks, and their discards,
        // now and alone: left to the next commit -- every 250 ms under
        // buffered writes, or the journal's 5 s -- the steps' discards
        // went out together. A failure closes it as it is.
        if let Err(e) = self.file.set_len(to).and_then(|_| self.file.sync_all()) {
            said("a step", &e);
            return false;
        }
        self.len = to;
        self.steps += 1;
        true
    }
}

/// Has every file let go of from here on step `step` bytes every `pace`
/// (`None`: the defaults): a test's file of a few megabytes then takes
/// several steps in a few milliseconds.
#[doc(hidden)]
pub fn release_in(step: Option<u64>, pace: Option<Duration>) {
    STEP_SET.store(step.unwrap_or(0), Ordering::Relaxed);
    PACE_SET.store(
        pace.map_or(0, |p| p.as_micros().max(1) as u64),
        Ordering::Relaxed,
    );
}

pub use watch::ReleaseWatch;

/// A test's watch on one file's release: made while the file still has its
/// name ([`ReleaseWatch::of`]) and asked whether the file was handed over,
/// in how many steps it went and how many looks found it mapped -- the
/// watch's own answers, never a record kept by inode number. Closed, a
/// file's number is the next file's -- ext4 gave it to the very next file
/// made in the directory -- and a record kept by number was erased as that
/// file was let go of, or read as another's: a restore's test that waited
/// on its file's record by number waited a minute and failed, the tests
/// beside it in one process making and letting go of files. So a file let
/// go of while watched is kept open rather than closed, a step's bytes at
/// most by then, until the watch goes: its number is given to no other
/// file, and no other file's release reaches its watch, which knows its
/// file by device, inode and birth time. Built where tests run --
/// `debug_assertions`, and fennec-core's own tests in any profile -- and
/// nowhere else: a release binary holds none of it, and a watch asked for
/// there is `None`.
#[cfg(any(test, debug_assertions))]
mod watch {
    use super::{locked, RELEASING};
    use std::fs::{File, Metadata};
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::SystemTime;

    /// The watches standing, each until its [`ReleaseWatch`] goes.
    static WATCHED: Mutex<Vec<Watched>> = Mutex::new(Vec::new());

    struct Watched {
        id: u64,
        dev: u64,
        ino: u64,
        /// When its file was made, where its file system keeps it: a file
        /// given the number of a watched one that was closed unhanded -- a
        /// test's own failure -- is another file, unless it was made in the
        /// same tick of the clock births are stamped by (the kernel's
        /// coarse one, a few milliseconds), which a file a test watches
        /// outlives before it is replaced.
        born: Option<SystemTime>,
        /// Handed to [`super::release`]: from then until the watch goes,
        /// its number is the file's alone, held by the queue and then by
        /// `kept`.
        handed: bool,
        /// The steps it was let go of in and the looks that found it
        /// mapped, once it was.
        record: Option<(u32, u32)>,
        kept: Option<File>,
    }

    /// A watch on a file's release: [`ReleaseWatch::of`].
    #[doc(hidden)]
    pub struct ReleaseWatch {
        id: u64,
    }

    impl ReleaseWatch {
        /// A watch on the file `m` was read of, made before the file is
        /// handed over -- while it still has its name, and its inode number
        /// is its own -- by a test that cannot hold its descriptor, the
        /// rename or the removal opening it themselves. `None` in a build
        /// that keeps no watch (no `debug_assertions`).
        pub fn of(m: &Metadata) -> Option<ReleaseWatch> {
            static IDS: AtomicU64 = AtomicU64::new(0);
            let id = IDS.fetch_add(1, Ordering::Relaxed);
            locked(&WATCHED).push(Watched {
                id,
                dev: m.dev(),
                ino: m.ino(),
                born: m.created().ok(),
                handed: false,
                record: None,
                kept: None,
            });
            Some(ReleaseWatch { id })
        }

        fn with<T>(&self, f: impl FnOnce(&Watched) -> T) -> T {
            let w = locked(&WATCHED);
            let its = w.iter().find(|w| w.id == self.id);
            f(its.expect("listed until it is dropped"))
        }

        /// Whether its file was handed over to be let go of: at once, as
        /// the call that replaced or removed it returned.
        pub fn handed(&self) -> bool {
            self.with(|w| w.handed)
        }

        /// How many steps its file was let go of in, once it was -- `(0,
        /// _)` for one closed as it was: a step's at most, off the list,
        /// past what the queue may hold -- and how many looks found it
        /// mapped first; `None` until then.
        pub fn released(&self) -> Option<(u32, u32)> {
            self.with(|w| w.record)
        }

        /// How many looks found its file still mapped, or not yet alone,
        /// while it waits to be let go of; `None` before it is queued, once
        /// it is let go of, and while a look has it. Its own file's: counted
        /// across every file, the looks at the files of the tests beside
        /// one could end its wait before any look at its own.
        pub fn waited(&self) -> Option<u32> {
            let key = self.with(|w| w.handed.then_some((w.dev, w.ino)))?;
            let r = locked(&RELEASING);
            let mut files = r.files.iter();
            files.find(|o| (o.dev, o.ino) == key).map(|o| o.waited)
        }
    }

    impl Drop for ReleaseWatch {
        /// Its file, if it kept one, closed once the list's lock is let go
        /// of.
        fn drop(&mut self) {
            let gone = {
                let mut w = locked(&WATCHED);
                let at = w.iter().position(|w| w.id == self.id);
                at.map(|i| w.swap_remove(i))
            };
            drop(gone);
        }
    }

    /// `release` was handed the file `m` was read of: the watch on it, if
    /// any, learns so.
    pub(super) fn handed(m: &Metadata) {
        let born = m.created().ok();
        let mut w = locked(&WATCHED);
        let its = |w: &&mut Watched| {
            !w.handed
                && (w.dev, w.ino) == (m.dev(), m.ino())
                && (w.born.is_none() || born.is_none() || w.born == born)
        };
        if let Some(w) = w.iter_mut().find(its) {
            w.handed = true;
        }
    }

    /// The file of `key` let go of after `record`: kept, and noted, where a
    /// watch was handed it; else given back to be closed. Run on the
    /// releasing thread too, so nothing here may panic.
    pub(super) fn kept(file: File, key: (u64, u64), record: (u32, u32)) -> Option<File> {
        let mut w = locked(&WATCHED);
        let its = |w: &&mut Watched| w.handed && w.record.is_none() && (w.dev, w.ino) == key;
        match w.iter_mut().find(its) {
            Some(w) => {
                w.record = Some(record);
                w.kept = Some(file);
                None
            }
            None => Some(file),
        }
    }
}

/// A build that keeps no watch: none can be made.
#[cfg(not(any(test, debug_assertions)))]
mod watch {
    /// A watch on a file's release, which this build cannot make.
    #[doc(hidden)]
    pub enum ReleaseWatch {}

    impl ReleaseWatch {
        /// `None`: this build keeps no watch (no `debug_assertions`).
        pub fn of(_: &std::fs::Metadata) -> Option<ReleaseWatch> {
            None
        }

        pub fn handed(&self) -> bool {
            match *self {}
        }

        pub fn released(&self) -> Option<(u32, u32)> {
            match *self {}
        }

        pub fn waited(&self) -> Option<u32> {
            match *self {}
        }
    }
}

/// Whether the volume `file` is on is one whose files are let go of in
/// steps ([`counted`]): a test's, where what it holds depends on it.
#[doc(hidden)]
pub fn release_steps_on(file: &File) -> bool {
    volume(file).is_some_and(|v| counted(v.0))
}

/// Waits until every file let go of so far is, `within` at most: whether
/// they were. A program about to exit -- `fennec restore --force`, whose
/// rename let go of the file it replaced -- would otherwise close what is
/// left in one go as it ends.
pub fn settled(within: Duration) -> bool {
    let until = Instant::now() + within;
    loop {
        if !locked(&RELEASING).running {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(pace());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    /// A file of `len` sevens, made at `tag` in a directory of the test's.
    fn made(tag: &str, len: usize) -> (PathBuf, File) {
        let dir = std::env::temp_dir().join(format!("fennecdb-release-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(tag);
        let _ = std::fs::remove_file(&path);
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        f.write_all(&vec![7u8; len]).unwrap();
        (path, f)
    }

    /// Waits for `what`, 60 s at most: an event, never a time.
    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < Duration::from_secs(60), "never: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Steps of 256 KiB a millisecond apart, every test of the binary alike.
    fn small_steps() {
        release_in(Some(256 << 10), Some(Duration::from_millis(1)));
    }

    /// Whether the tests' directory is on a file system files are let go
    /// of in steps on: where it is not (overlayfs, tmpfs), what holds there
    /// is that every file is closed as it is.
    fn steps_here() -> bool {
        release_steps_on(&File::open(std::env::temp_dir()).unwrap())
    }

    /// A watch on `f`'s release ([`ReleaseWatch`]), which every build of
    /// these tests keeps. Asked by inode number, a record was another
    /// file's: one let go of at once noted its (0, 0) under the number
    /// before this one read its file's 7 steps, in CI and in 4 runs in
    /// 3 600 of these tests on two threads in Docker beside busy loops,
    /// while they held no copy of the descriptor. A copy is the same open,
    /// which a lease does not count as another; a second open, `O_PATH`'s
    /// too (kernel 6.12), is refused the lease, and the file closed as it
    /// is -- so a test that cannot hold the descriptor has the watch hold
    /// it.
    fn watched(f: &File) -> ReleaseWatch {
        ReleaseWatch::of(&f.metadata().unwrap()).expect("a test build keeps watches")
    }

    /// Mapped, a file is looked at and left whole -- every page of the
    /// mapping read after the looks, which a cut would have made `SIGBUS`
    /// -- and cut in steps once the mapping goes. The look waited on ends
    /// at the file's release too, so that a releaser that never waits on a
    /// mapping fails here at once. Its looks are this file's: counted
    /// across the files of the tests beside it, the wait could end before
    /// any look at this one, and the mapping's drop leave none to find it
    /// mapped. Its watch answers for it ([`watched`]).
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_file_is_cut_only_once_no_mapping_holds_it() {
        small_steps();
        let (path, f) = made("mapped", 2 << 20);
        let m = super::super::Mapping::of(&f, 2 << 20).unwrap();
        let w = watched(&f);
        std::fs::remove_file(&path).unwrap();
        let steps = steps_here();
        release(f);
        until("looks finding it mapped, or its release", || {
            w.waited() >= Some(3) || w.released().is_some()
        });
        assert_eq!(w.released(), (!steps).then_some((0, 0)), "under a mapping");
        assert!(AsRef::<[u8]>::as_ref(&m).iter().all(|&b| b == 7));
        drop(m);
        until("its release", || w.released().is_some());
        let (stepped, mapped) = w.released().unwrap();
        match steps {
            true => assert!(
                stepped > 4 && mapped > 0,
                "{stepped} steps, {mapped} mapped"
            ),
            false => assert_eq!((stepped, mapped), (0, 0)),
        }
    }

    /// Open elsewhere -- another process's open is the same to the lease;
    /// this one's is a second open of the file -- it is left whole until
    /// that open closes, then cut in steps. Its watch answers for it
    /// ([`watched`]).
    #[test]
    fn a_file_another_open_holds_is_cut_only_once_that_one_closes() {
        small_steps();
        let (path, f) = made("opened", 2 << 20);
        let other = File::open(&path).unwrap();
        let w = watched(&f);
        std::fs::remove_file(&path).unwrap();
        let steps = steps_here();
        release(f);
        until("looks finding it open, or its release", || {
            w.waited() >= Some(3) || w.released().is_some()
        });
        assert_eq!(w.released(), (!steps).then_some((0, 0)), "under an open");
        assert_eq!(other.metadata().unwrap().len(), 2 << 20);
        drop(other);
        until("its release", || w.released().is_some());
        let (stepped, _) = w.released().unwrap();
        assert!(stepped > 4 || !steps, "{stepped} steps");
    }

    /// A name another link gives it keeps the file whole: closed as it is.
    #[test]
    fn a_file_another_name_holds_is_closed_as_it_is() {
        small_steps();
        let (path, f) = made("linked", 2 << 20);
        let link = path.with_extension("link");
        let _ = std::fs::remove_file(&link);
        std::fs::hard_link(&path, &link).unwrap();
        std::fs::remove_file(&path).unwrap();
        let w = watched(&f);
        release(f);
        assert_eq!(std::fs::metadata(&link).unwrap().len(), 2 << 20);
        assert_eq!(w.released(), Some((0, 0)), "closed as it is");
        std::fs::remove_file(&link).unwrap();
    }

    /// A watched file's number and record are its own until the watch
    /// goes: let go of, the file is kept open, so no file made after it is
    /// given its number, and the files let go of beside it reach none of
    /// its record. Closed instead -- this module before the watch, or with
    /// its keeping taken out -- ext4 gave the number to the very next file
    /// made in the directory, and that file let go of, a byte closed as it
    /// was, erased the record a test waited on: fennec-http's restore over
    /// a file waited a minute for its file's and failed.
    #[test]
    fn a_watched_files_number_and_record_are_its_own_until_the_watch_goes() {
        small_steps();
        let (path, f) = made("watched", 2 << 20);
        let ino = f.metadata().unwrap().ino();
        let w = watched(&f);
        std::fs::remove_file(&path).unwrap();
        release(f);
        assert!(w.handed(), "handed over as `release` was called");
        until("its release", || w.released().is_some());
        let record = w.released();
        // Every file made kept until all are: each is given the lowest
        // number free in the directory's group.
        let after: Vec<(PathBuf, File)> =
            (0..256).map(|i| made(&format!("watched-{i}"), 1)).collect();
        let took = after
            .iter()
            .position(|(_, g)| g.metadata().unwrap().ino() == ino);
        assert_eq!(took, None, "its number given to a file made after it");
        for (p, g) in after {
            std::fs::remove_file(&p).unwrap();
            release(g);
        }
        assert_eq!(w.released(), record, "its record, after theirs");
        match steps_here() {
            true => assert!(record.is_some_and(|r| r.0 > 4), "{record:?}"),
            false => assert_eq!(record, Some((0, 0))),
        }
    }

    /// A watch whose file was closed without being handed over -- a rename
    /// or a removal that let go of it as before -- is handed no other: the
    /// file given its number after is another by its birth time, and the
    /// watch says its own never came, where it would read the other's
    /// release as its own. Births are stamped by the kernel's coarse clock:
    /// a file made in the tick its file was is born at the same time, which
    /// 3 runs in 500 met beside busy loops, the watched file closed in the
    /// tick it was made in -- so it is closed once a file is born after it.
    /// Where the file system keeps no birth time, or gives the number to
    /// none of the files made (Btrfs never reuses one), there is nothing to
    /// tell apart.
    #[test]
    fn a_watch_is_handed_its_own_file_alone() {
        small_steps();
        let (path, f) = made("unhanded", 2 << 20);
        let m = f.metadata().unwrap();
        let Ok(born) = m.created() else { return };
        let w = watched(&f);
        // Made and removed while this one holds its number, and never let
        // go of: none of them is handed to `release`.
        until("a file born after it", || {
            let (p, g) = made("unhanded-probe", 0);
            let later = g.metadata().unwrap().created().unwrap() > born;
            std::fs::remove_file(p).unwrap();
            later
        });
        std::fs::remove_file(&path).unwrap();
        drop(f);
        let mut after = Vec::new();
        let mut other = None;
        for i in 0..256 {
            let (p, g) = made(&format!("unhanded-{i}"), 1);
            if g.metadata().unwrap().ino() == m.ino() {
                other = Some((p, g));
                break;
            }
            after.push(p);
        }
        for p in after {
            std::fs::remove_file(p).unwrap();
        }
        let Some((p, g)) = other else { return };
        std::fs::remove_file(&p).unwrap();
        release(g);
        assert!(!w.handed(), "handed another file of its number");
        assert_eq!(w.released(), None, "another file's release");
    }

    /// A mapping no `Mapping` noted -- made through an open since closed,
    /// as another process's read-only open left one before it kept its
    /// descriptor -- is never cut under: on a file system on the list its
    /// mapping is an open the lease counts, refused until the file is
    /// closed as it is; on overlayfs, whose lease counts no mapping, the
    /// file is closed as it is at once. Taken off the list, overlayfs cut
    /// it 7 steps and the read below was `SIGBUS`.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_mapping_noted_nowhere_is_never_cut_under() {
        const PROT_READ: i32 = 1;
        const MAP_SHARED: i32 = 1;
        small_steps();
        let len = 2 << 20;
        let (path, f) = made("unnoted", len);
        let ptr = {
            let reader = File::open(&path).unwrap();
            // SAFETY: no address asked for; the descriptor open across the
            // call, the mapping keeping the file and not the descriptor.
            unsafe {
                super::super::mmap(
                    std::ptr::null_mut(),
                    len,
                    PROT_READ,
                    MAP_SHARED,
                    reader.as_raw_fd(),
                    0,
                )
            }
        };
        assert_ne!(ptr as isize, -1, "mapped");
        let w = watched(&f);
        std::fs::remove_file(&path).unwrap();
        release(f);
        until("its release", || w.released().is_some());
        assert_eq!(w.released(), Some((0, 0)), "cut under a mapping");
        // SAFETY: `len` bytes from `ptr` are the mapping just made, unmapped
        // below, after the slice's last use.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        assert!(bytes.iter().all(|&b| b == 7), "the mapping reads the file");
        // SAFETY: what `mmap` made above, which nothing else holds.
        unsafe { super::super::munmap(ptr, len) };
    }

    /// A read-only open -- `fennec --read-only`, `fennec types` -- keeps its
    /// file's descriptor while its mapping lives, so a lease is refused
    /// beside it wherever leases are granted: overlayfs counts no mapping,
    /// only an open, and cut there, its reader was `SIGBUS`.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_read_only_opens_mapping_refuses_the_lease() {
        let dir = std::env::temp_dir().join(format!("fennecdb-release-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ro.fennec");
        {
            // A collection with a row: the reader's store keeps the
            // mapping, which an empty database lets go of at its load.
            use crate::query::{Expr, Statement};
            use crate::schema::{Field, Schema};
            use crate::value::{DataType, Value};
            let mut db = super::super::open(&path).unwrap();
            let schema = Schema::new("t", vec![Field::new("a", DataType::Text)]).unwrap();
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .unwrap();
            db.execute(&Statement::Put {
                collection: "t".into(),
                docs: vec![vec![("a".into(), Expr::Lit(Value::Text("one".into())))]],
                docs_param: None,
                insert: false,
                if_absent: false,
                else_set: None,
                require: None,
                pick: None,
            })
            .unwrap();
        }
        let writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let key = {
            let m = writer.metadata().unwrap();
            (m.dev(), m.ino())
        };
        // This process's descriptors of the file, through `/proc/self/fd`,
        // which opens nothing.
        let opens = || {
            std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|e| std::fs::metadata(e.path()).ok())
                .filter(|m| (m.dev(), m.ino()) == key)
                .count()
        };
        assert_eq!(opens(), 1, "the writer's alone");
        assert_ne!(alone(&writer), Some(false), "alone before the reader");
        let reader = super::super::open_read_only(&path).unwrap();
        assert_ne!(alone(&writer), Some(true), "a lease beside a reader");
        assert_eq!(opens(), 2, "the reader keeps its descriptor");
        drop(reader);
        assert_eq!(opens(), 1, "the reader's descriptor goes with it");
        assert_ne!(alone(&writer), Some(false), "alone once the reader went");
        drop(writer);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An unlinked file of 2 MiB waiting to be let go of, which a look
    /// keeps unless its volume is short: it skips the look, as a file a
    /// mapping holds does, and the room is judged first.
    fn waiting(tag: &str) -> Old {
        let (path, f) = made(tag, 2 << 20);
        let m = f.metadata().unwrap();
        std::fs::remove_file(path).unwrap();
        Old {
            file: f,
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            steps: 0,
            mapped: 0,
            waited: 0,
            unmapped: None,
            skip: 1,
            skipped: 1,
            alone: false,
        }
    }

    fn room(dev: u64, held: u64, free: u64) -> Room {
        Room {
            dev,
            held,
            free,
            stale: false,
        }
    }

    /// A volume keeps [`RESERVE`] beyond what waits on it: 70 MB waiting
    /// with 80 MB left is short, and the files go, where the queue held
    /// back all but 10 MB and a write past them stopped every write.
    #[test]
    fn a_volume_keeps_a_reserve_beyond_what_waits_on_it() {
        const MB: u64 = 1_000_000;
        let mut stepped = false;
        let mut a = waiting("reserve");
        assert!(
            !a.look(&room(a.dev, 70 * MB, 80 * MB), &mut stepped),
            "70 MB held of 80 MB left"
        );
        assert!(
            a.look(&room(a.dev, 70 * MB, 70 * MB + RESERVE), &mut stepped),
            "the reserve left beyond what is held"
        );
        assert!(!stepped, "a file kept waiting takes no step");
    }

    /// What the files waiting hold on a volume is judged against the room
    /// it has left, together: two files of 2 MiB with 3 MiB left beyond
    /// the reserve, the first goes at once. Judged one file at a time, each
    /// fit, and a thousand deleted tenants held back 100 GB of a nearly
    /// full disk.
    #[test]
    fn the_room_left_is_judged_against_every_file_waiting() {
        let mut stepped = false;
        let (mut a, mut b) = (waiting("room-a"), waiting("room-b"));
        let both = room(a.dev, a.len + b.len, RESERVE + (3 << 20));
        assert!(!a.look(&both, &mut stepped), "the first kept");
        let one = room(b.dev, b.len, RESERVE + (3 << 20));
        assert!(b.look(&one, &mut stepped), "a file the room holds");
    }

    /// Once a file is closed, the room is asked of the volume again before
    /// the next file is judged, never credited with the closed file's
    /// length: a file another open still holds frees nothing as it is
    /// closed. A look that began with the volume full closes the first
    /// file; the volume, asked again, has room for the second, which stays.
    /// Credited, the 2 MiB the first held were all the room the second
    /// was judged against, and it went too.
    #[test]
    fn the_room_is_asked_again_after_a_close() {
        let (a, b) = (waiting("asked-a"), waiting("asked-b"));
        let (first, second, dev) = (a.ino, b.ino, a.dev);
        let left = free(&b.file);
        let mut rooms = [room(dev, a.len + b.len, 0)];
        let kept: Vec<u64> = looked(vec![(a, 0), (b, 0)], &mut rooms)
            .iter()
            .map(|o| o.ino)
            .collect();
        assert!(!kept.contains(&first), "the first closed");
        // Only where the volume has the room: a test's volume with less
        // than the reserve to spare closes the second too.
        if left > RESERVE + (64 << 20) {
            assert_eq!(kept, [second], "the second kept");
            assert_eq!(rooms[0].held, 2 << 20);
            assert!(rooms[0].free > RESERVE, "the room asked again");
        }
    }

    /// Past what the files waiting may hold together, a file is closed as
    /// it is; alone, one is queued whatever its size. A sparse file stands
    /// for a large one. Each is watched ([`watched`]): the large one is
    /// let go of as `release` returns.
    #[test]
    fn a_file_past_what_the_queue_may_hold_is_closed_as_it_is() {
        small_steps();
        if !steps_here() {
            return;
        }
        let (path, f) = made("first", 2 << 20);
        let m = super::super::Mapping::of(&f, 2 << 20).unwrap();
        let first = watched(&f);
        std::fs::remove_file(&path).unwrap();
        release(f);
        let (path, big) = made("past", 1);
        big.set_len(HELD_MOST).unwrap();
        let w = watched(&big);
        std::fs::remove_file(&path).unwrap();
        release(big);
        assert_eq!(w.released(), Some((0, 0)), "queued past the most");
        assert_eq!(first.released(), None, "the first waits on its mapping");
        drop(m);
        until("the first's release", || first.released().is_some());
    }

    /// The list: block file systems whose mapping holds the file it was
    /// made through, and nothing that maps another file or counts its own.
    #[test]
    fn leases_are_trusted_on_the_listed_file_systems_alone() {
        for kind in [0xEF53, 0x5846_5342, 0x9123_683E, 0xF2F5_2010] {
            assert!(counted(kind), "{kind:#x}");
        }
        // overlayfs, tmpfs, NFS, FUSE, SMB2, 9p, virtiofs, squashfs.
        for kind in [
            0x794C_7630,
            0x0102_1994,
            0x6969,
            0x6573_5546,
            0xFE53_4D42,
            0x0102_1997,
            0x6A65_6A62,
            0x7371_7368,
        ] {
            assert!(!counted(kind), "{kind:#x}");
        }
    }
}
