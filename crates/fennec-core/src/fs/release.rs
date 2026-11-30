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
//! write lease is refused while one stands ([`alone`]). And only a file
//! with no name left (`st_nlink` 0): one a hard link still names is
//! another's file, closed as it is. A crash or a kill partway leaves an
//! unlinked inode alone, which the file system frees -- at the process's
//! end, or at the next mount after a power cut -- and nothing reopens it:
//! no name leads to it.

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

/// The mappings alive in this process, by the device and inode of the
/// file each maps: what a file's release waits for. Rarely touched -- a
/// mapping is made at an open, a rewrite and a handover past the room --
/// and short.
static MAPPED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// The files being let go of, and whether the thread doing it runs.
static RELEASING: Mutex<Releasing> = Mutex::new(Releasing {
    files: Vec::new(),
    running: false,
    done: Vec::new(),
});

/// A test's step and pace (0: [`STEP`], [`PACE`]): a file of a few
/// megabytes then takes several steps in a few milliseconds.
static STEP_SET: AtomicU64 = AtomicU64::new(0);
static PACE_SET: AtomicU64 = AtomicU64::new(0);

/// How many looks found a file still mapped or not yet alone: a test's
/// event to wait on, rather than a time.
static WAITED: AtomicU64 = AtomicU64::new(0);

struct Releasing {
    files: Vec<Old>,
    running: bool,
    /// The last files let go of -- their inode, the steps each took (0 for
    /// one closed as it was) and the looks that found it mapped -- for
    /// [`released`]; 64 at most.
    done: Vec<(u64, u32, u32)>,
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
    /// When it was first found unmapped, once it was; the paces to skip
    /// before the next look, and how many the last wait skipped.
    unmapped: Option<Instant>,
    skip: u32,
    skipped: u32,
    /// Known to be alone: nothing can open or map it after that, no name
    /// leading to it and its one handle this one.
    alone: bool,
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
}

/// Whether `file` is the only open of its inode, in this process and every
/// other: a write lease is granted only then (`F_SETLEASE`, `F_WRLCK`,
/// Linux 5.3's count of the opens to read and to write), and let go of at
/// once -- a lease is no lock anything here keeps. `None` where none can be
/// asked for -- a file system that keeps none (NFS, FUSE), a file this user
/// does not own, leases turned off -- and the file is closed as it is.
/// No open can come between the grant and the cut but one through
/// `/proc/<pid>/fd`, no name leading to the file.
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
    match std::io::Error::last_os_error().kind() {
        std::io::ErrorKind::WouldBlock => Some(false),
        _ => None,
    }
}

/// Lets go of `file` a step at a time ([`self`]) where it is an unlinked
/// regular file of more than a step; else closes it here, as a drop would.
/// Cheap enough for the write lock a rewrite's swap holds: a `statx`, a
/// lock and a push, and once in a while the thread made.
pub fn release(file: File) {
    let Ok(m) = file.metadata() else { return };
    let mut r = locked(&RELEASING);
    // What an earlier file of this inode's number was let go of in is
    // another file's: a freed inode's number is the next file's, and a
    // test asking `released` read the last one's steps as its own.
    r.done.retain(|d| d.0 != m.ino());
    if !m.is_file() || m.nlink() != 0 || m.len() <= step() {
        // Closed after the lock is let go of.
        drop(r);
        return;
    }
    r.files.push(Old {
        file,
        dev: m.dev(),
        ino: m.ino(),
        len: m.len(),
        steps: 0,
        mapped: 0,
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
            _ => drop(r.files.pop()),
        }
    }
}

/// The releasing thread: a look at each file every pace, a step of the
/// first that may take one, until none is left. A thread of the system's,
/// as a compact's steps' (`fs::Steps`), running no Rust that may panic.
extern "C" fn releasing(_: *mut u8) -> *mut u8 {
    loop {
        std::thread::sleep(pace());
        let files = std::mem::take(&mut locked(&RELEASING).files);
        // No lock held across a step: its fsync waits for the discards, and
        // a swap's `release` under the write lock would wait for it.
        let mut stepped = false;
        let (mut kept, mut gone) = (Vec::new(), Vec::new());
        for mut o in files {
            match o.look(&mut stepped) {
                true => kept.push(o),
                false => gone.push(o),
            }
        }
        let mut r = locked(&RELEASING);
        // The files kept first, in the order they came: the oldest is cut.
        kept.append(&mut r.files);
        r.files = kept;
        for o in &gone {
            if r.done.len() == 64 {
                r.done.remove(0);
            }
            r.done.push((o.ino, o.steps, o.mapped));
        }
        drop(r);
        // Closed once their records are kept: a file given a closed one's
        // inode number then forgets that record as it comes (`release`).
        drop(gone);
        let mut r = locked(&RELEASING);
        if r.files.is_empty() {
            r.running = false;
            return std::ptr::null_mut();
        }
    }
}

impl Old {
    /// One look: whether the file is kept for the next. A step at most
    /// across the files of a look (`stepped`).
    fn look(&mut self, stepped: &mut bool) -> bool {
        if self.skip > 0 {
            self.skip -= 1;
            return true;
        }
        if !self.alone {
            if mapped(self.dev, self.ino) {
                self.mapped += 1;
                WAITED.fetch_add(1, Ordering::Relaxed);
                self.skipped = (self.skipped * 2).clamp(1, LOOKS_MOST);
                self.skip = self.skipped;
                return true;
            }
            let since = *self.unmapped.get_or_insert_with(Instant::now);
            match alone(&self.file) {
                Some(true) => self.alone = true,
                Some(false) if since.elapsed() < ALONE_WITHIN => {
                    WAITED.fetch_add(1, Ordering::Relaxed);
                    return true;
                }
                _ => return false,
            }
        }
        if std::mem::replace(stepped, true) {
            return true;
        }
        // A volume with less room left than the file holds has it back at
        // once: a write refused for room is a storage error, which stops
        // every write until the database is opened again, where a pause
        // is a pause.
        #[cfg(target_pointer_width = "64")]
        if super::free_bytes(&self.file).is_some_and(|free| free < self.len) {
            return false;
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
        if self
            .file
            .set_len(to)
            .and_then(|_| self.file.sync_all())
            .is_err()
        {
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

/// How many steps the file of inode `ino` was let go of in, once it was --
/// 0 for one closed as it was -- and how many looks found it mapped first;
/// `None` while it is not (yet): a test's look, of the last 64.
#[doc(hidden)]
pub fn released(ino: u64) -> Option<(u32, u32)> {
    let r = locked(&RELEASING);
    r.done.iter().rev().find(|d| d.0 == ino).map(|d| (d.1, d.2))
}

/// How many looks so far found a file still mapped, or not yet alone.
#[doc(hidden)]
pub fn release_waited() -> u64 {
    WAITED.load(Ordering::Relaxed)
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

    /// Mapped, a file is looked at and left whole -- every page of the
    /// mapping read after the looks, which a cut would have made `SIGBUS`
    /// -- and cut in steps once the mapping goes.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_file_is_cut_only_once_no_mapping_holds_it() {
        small_steps();
        let (path, f) = made("mapped", 2 << 20);
        let m = super::super::Mapping::of(&f, 2 << 20).unwrap();
        let ino = f.metadata().unwrap().ino();
        std::fs::remove_file(&path).unwrap();
        let waited = release_waited();
        release(f);
        until("a look finding it mapped", || {
            release_waited() >= waited + 3
        });
        assert_eq!(released(ino), None);
        assert!(AsRef::<[u8]>::as_ref(&m).iter().all(|&b| b == 7));
        drop(m);
        until("its release", || released(ino).is_some());
        let (steps, mapped) = released(ino).unwrap();
        assert!(steps > 4 && mapped > 0, "{steps} steps, {mapped} mapped");
    }

    /// Open elsewhere -- another process's open is the same to the lease;
    /// this one's is a second open of the file -- it is left whole until
    /// that open closes, then cut in steps.
    #[test]
    fn a_file_another_open_holds_is_cut_only_once_that_one_closes() {
        small_steps();
        let (path, f) = made("opened", 2 << 20);
        let other = File::open(&path).unwrap();
        let ino = f.metadata().unwrap().ino();
        std::fs::remove_file(&path).unwrap();
        let waited = release_waited();
        release(f);
        until("a look finding it open", || release_waited() >= waited + 3);
        assert_eq!(released(ino), None);
        assert_eq!(other.metadata().unwrap().len(), 2 << 20);
        drop(other);
        until("its release", || released(ino).is_some());
        let (steps, _) = released(ino).unwrap();
        assert!(steps > 4, "{steps} steps");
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
        let ino = f.metadata().unwrap().ino();
        release(f);
        assert_eq!(std::fs::metadata(&link).unwrap().len(), 2 << 20);
        assert_eq!(released(ino), None, "never taken");
        std::fs::remove_file(&link).unwrap();
    }
}
