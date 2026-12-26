//! Native file persistence layer.
//!
//! The file's contents are in *the same format* as the engine's in-memory
//! byte image. A write = append to the file. Open = a single replay pass.
//! No separate WAL + data file pair, no checkpoint, no buffer pool of its own.

// The mapped file and the file system's calls: `mmap`, `madvise`, `fcntl`, a clone.
#![allow(unsafe_code)]

use crate::engine::{Database, Durability, ImageOut, Sink, Told, MAGIC};
use crate::error::Result;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Write buffer. One `write` call per document meant one syscall per
/// document; that was the dominant cost during bulk loading.
const WRITE_BUF: usize = 1 << 20;

/// What the buffer holds at most while a durability fsyncs the file: past
/// [`WRITE_BUF`] an append writes it unless the disk is busy, and past this
/// whether or not. A 60 ms fsync of a ledger's writes left 0.5 MB.
const WRITE_HELD: usize = 8 << 20;

/// What a write behind the database ([`Sink::write_behind`]) waits for the
/// buffer to hold: a block or a few, a write each. On macOS a write that
/// takes a file's dirty pages past each 8 MB waits for the disk -- 1.5 to
/// 11 ms, the file mapped or not -- and under the write lock, a buffer
/// written as it outgrew [`WRITE_BUF`] held four readers beside blocks of
/// 1 000 writes up to 6 ms every 8 MB.
#[cfg(not(target_arch = "wasm32"))]
const BEHIND_AT: usize = 64 << 10;

/// Appends collect in memory and reach the file only in `sync`, in the
/// durability `flush` hands out, or when they outgrow `WRITE_BUF`.
///
/// Not a `BufWriter` over the file. `flush` runs under the database's
/// exclusive lock, and a `write` there waits for the disk whenever an fsync
/// of the same file is under way on another thread -- on macOS's APFS, 27%
/// of them took 0.5-3.3 ms with eight writers under `--sync always`, the
/// lock held all the while. The bytes are therefore written by whoever
/// runs the fsync, outside the lock.
///
/// That is also where writes arriving together are made durable together.
/// Each durability knows how many bytes had been appended when it was
/// handed out; the first to take the disk writes and fsyncs everything
/// pending, and the ones queued behind it find their bytes already durable
/// and return without an fsync of their own.
pub struct FileSink {
    /// The appends not yet written.
    pending: Arc<Mutex<Pending>>,
    /// Bytes appended since the file was opened or rewritten.
    appended: u64,
    /// Held for every write and fsync, and taken before `pending` whenever
    /// bytes leave it, so they reach the file in the order they came.
    disk: Arc<Mutex<Disk>>,
    path: PathBuf,
    /// The file mapped with room past its end, which a mapped database's
    /// stores read from and take the records appended since in from
    /// ([`Sink::written_through`]). Let go of when a rewrite puts another
    /// file in its place.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    mapping: Option<Arc<Mapping>>,
    /// Whether a caller writes the buffer once it has let go of the
    /// database ([`Sink::write_behind`]): an append then leaves it for that
    /// until it holds [`WRITE_HELD`].
    behind: bool,
    /// How far the file is durable ([`Sink::durable`]): what each record
    /// appended claims, set by every fsync that completes, the sync log's
    /// included, to the bytes it covered.
    durable: Arc<AtomicU64>,
    /// Where the file ended, or was durable to if further, once a database
    /// took the sink ([`Sink::set_durable`]) or rewrote it: a close appends
    /// a mark where this sink appended past it and an fsync covered
    /// everything ([`Drop`]) -- a file opened and closed with nothing
    /// written gains no byte. `NO_MARKS` for a sink no database loaded,
    /// which appends nothing of its own: no durable point is past it.
    marks_past: u64,
    /// Where in the file the first byte appended went, or would have gone:
    /// the file's end at the open, less what was appended before a rewrite
    /// put another file in its place -- wrapping -- so that `origin +
    /// appended` is where the appends end ([`Sink::appended_end`]), asked
    /// with no lock: the disk's is held through every fsync.
    ///
    /// Kept within main's 88 bytes of the sink, `marks_past` a word rather
    /// than an `Option` and this last, every other field where main has it:
    /// at 96 bytes the sink went to musl's 112-byte class (a release's
    /// allocator) from main's 96-byte one, and a primary under `--sync 250`
    /// wrote 3-5% fewer rows than main's with no write doing more
    /// (docs/design/replication.md, *What it costs*; the size held by
    /// `the_file_sink_keeps_mains_size`).
    origin: u64,
}

/// [`FileSink::marks_past`] where no database loaded the sink.
const NO_MARKS: u64 = u64::MAX;

/// [`FileSink::marks_past`] where the open wrote the history it forked
/// (`Database::fork_if_unclean`), which a database taking the sink keeps:
/// a close then marks the file once an fsync covered everything, though
/// nothing was written after the fork. Left at the file's end, a tool that
/// opened and closed it left the fork last, and every writing open after
/// forked again, until something wrote and closed it.
const MARK_AT_CLOSE: u64 = 0;

/// What a [`FileSink`] holds that its file does not yet: the bytes
/// appended, and before them the records handed over whole
/// ([`Sink::append_deferred`]), each written from where its record
/// begins in the buffer it came in. A record is kept in the buffer it was
/// written into, never copied: a graph the keeper saves is one record,
/// about 75 MB of the P6 soak's worn `docs` graph, and copied into the
/// bytes appended it was held twice until the durability after the lock
/// wrote it. Not written under the lock instead: a record held the read
/// lock 18.3 ms p50 so, against 5.0 left to the durability, the same
/// bytes (docs/design/hnsw.md, graphs in the tail).
#[derive(Default)]
struct Pending {
    /// Written first, in the order they came: each buffer from its offset
    /// on, the bytes appended before a record handed in ahead of it.
    handed: Vec<(Vec<u8>, usize)>,
    /// Written after every buffer in `handed`.
    bytes: Vec<u8>,
}

impl Pending {
    /// Gated as its one caller is ([`Sink::written_all`]): the browser
    /// module's clippy refuses a method it never calls.
    #[cfg(not(target_arch = "wasm32"))]
    fn is_empty(&self) -> bool {
        self.handed.is_empty() && self.bytes.is_empty()
    }

    fn clear(&mut self) {
        self.handed.clear();
        self.bytes.clear();
    }
}

struct Disk {
    file: File,
    /// Bytes appended that have been written, and that have been fsynced.
    written: u64,
    synced: u64,
    /// Where the next byte written goes in the file, and the point every
    /// byte before which a completed fsync covered, shared with the sink.
    end: u64,
    durable: Arc<AtomicU64>,
    /// No fsync of this sink has run, and the file holds bytes it did not
    /// write: an earlier process's, which that process's crash may have
    /// left in the page cache alone. A durability ([`Sink::flush`]) fsyncs
    /// them once even where it covers nothing appended -- a replayed
    /// `Idempotency-Key` after a restart answers a write that process
    /// landed (`Database::durability`) -- the file itself, never through
    /// the sync log ([`Disk::sync_inherited`]). A plain sync, a close's,
    /// leaves them: the shell syncs as it exits, after a one-shot read
    /// too, which would fsync for nothing.
    inherited: bool,
    /// fsyncs run, for the test that they are shared.
    #[cfg(test)]
    fsyncs: usize,
    /// A failed write or fsync. The kernel may have dropped the pages it
    /// could not write, so nothing is reported durable after one.
    failed: Option<crate::error::Error>,
    /// Told of each image before its rename ([`Sink::on_swap`]). Here, not
    /// in the sink, which is held to its size ([`FileSink::origin`]).
    told: Option<Told>,
    /// What a sync writes into the sync log rather than fsync the file.
    #[cfg(unix)]
    tail: Tail,
}

#[cfg(unix)]
thread_local! {
    static KEEP_LOG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Has the files this thread opens keep a sync log ([`crate::synclog`])
/// where the platform would not -- macOS, whose `F_FULLFSYNC` costs the
/// same either way -- so that a test there goes through it.
#[doc(hidden)]
#[cfg(unix)]
pub fn keep_sync_log(on: bool) {
    KEEP_LOG.with(|k| k.set(on));
}

/// The bytes written since the last sync, which the next one puts into the
/// sync log ([`crate::synclog`]) and syncs there, rather than fsync the
/// file: on ext4 an fsync of a file that grew commits the journal, 356 us
/// in Docker's VM where the log's takes 65.
#[cfg(unix)]
struct Tail {
    /// Whether this sink keeps a log (`synclog::ENABLED`, or a test's).
    keeps: bool,
    log_path: PathBuf,
    /// Opened at the first sync that begins a generation; `None` where it
    /// could not be made, and every sync then fsyncs the file.
    log: Option<crate::synclog::SyncLog>,
    /// The log could not be made: not tried again until the next open,
    /// since each try writes its 260 KB -- on a full disk, at every sync.
    unmade: bool,
    /// The file's length: where the next byte written goes.
    end: u64,
    /// The bytes written since the last sync and where they start, while
    /// they fit an entry.
    since: Vec<u8>,
    since_at: u64,
    /// The next sync fsyncs the file itself and begins a generation: what
    /// was written since outgrew an entry, or the file is new to the sink
    /// -- whose bytes an earlier process may have left unsynced.
    direct: bool,
}

#[cfg(unix)]
impl Tail {
    fn new(path: &Path, end: u64) -> Tail {
        Tail {
            keeps: crate::synclog::ENABLED || KEEP_LOG.with(|k| k.get()),
            log_path: crate::synclog::path_for(path),
            log: None,
            unmade: false,
            end,
            since: Vec::new(),
            since_at: end,
            direct: true,
        }
    }

    /// `bytes` reached the file.
    fn wrote(&mut self, bytes: &[u8]) {
        self.end += bytes.len() as u64;
        if !self.keeps || self.direct {
            return;
        }
        if self.since.len() + bytes.len() > crate::synclog::ENTRY_MAX {
            self.direct = true;
            self.since = Vec::new();
        } else {
            self.since.extend_from_slice(bytes);
        }
    }

    /// The file starts again at `end`, synced: a cut, a rewrite.
    fn reset(&mut self, end: u64) {
        self.end = end;
        self.since.clear();
        self.since_at = end;
        self.direct = true;
    }

    /// Makes what was written since the last sync durable: through the log
    /// while it fits there, else by an fsync of the file, after which the
    /// log begins a generation from where the file now stands.
    fn sync(&mut self, file: &File) -> std::io::Result<()> {
        if self.keeps && !self.direct {
            if self.since.is_empty() {
                return Ok(());
            }
            if let Some(log) = self
                .log
                .as_mut()
                .filter(|l| l.takes(self.since_at, self.since.len()))
            {
                log.append(self.since_at, &self.since)?;
                self.since.clear();
                self.since_at = self.end;
                return Ok(());
            }
        }
        file.sync_data()?;
        self.since.clear();
        self.since_at = self.end;
        if self.keeps {
            if self.log.is_none() && !self.unmade {
                self.log = crate::synclog::SyncLog::open(&self.log_path, file).ok();
                self.unmade = self.log.is_none();
            }
            if let Some(log) = &mut self.log {
                log.begin(file, self.end)?;
                self.direct = false;
            }
        }
        Ok(())
    }

    /// Lets the log go before another file is renamed into this one's
    /// place: the file is synced first, so that nothing is durable only in
    /// the log, and the removal is made durable before the rename, so that
    /// no crash leaves the log beside the file that replaced this one.
    fn forget(&mut self, file: &File) -> std::io::Result<()> {
        if self.log.is_none() && !self.log_path.is_file() {
            return Ok(());
        }
        file.sync_data()?;
        self.log = None;
        remove_synced(&self.log_path)
    }

    /// The database closes: the file is synced and its log removed, so a
    /// node keeps no 260 KB beside each tenant that has closed. A crash
    /// leaves it, and the next open applies it. Whether the file was
    /// synced.
    ///
    /// None is begun after it: a server lets the log go before it exits
    /// ([`Sink::close_log`]), and a durability handed out before that and
    /// run after it -- a `--sync always` write's, its first sync not yet
    /// run -- fsyncs the file; begun again, the log was left beside the
    /// file the exit came after.
    fn close(&mut self, file: &File) -> bool {
        let kept = self.log.take().is_some() || (self.keeps && self.log_path.is_file());
        self.keeps = false;
        let synced = kept && file.sync_data().is_ok();
        if synced {
            let _ = std::fs::remove_file(&self.log_path);
        }
        synced
    }
}

/// The file `path` names once a symbolic link in its place is followed,
/// links to links too: what an open writes, a checkpoint or a compact
/// renames over and `<file>.lock` is named after. Renamed over as given, a
/// link was replaced by the new image -- a regular file of its own, beside
/// which a shell through the link wrote while the server wrote the file
/// the link had led to, and the file opened no more. A directory reached
/// through a link needs nothing, since the files beside go through the
/// same link to the same directory, so the path is resolved no further
/// than its last name: one `lstat` where it is no link. `canonicalize`
/// cost 20 us more an open, and fails for a file not made yet.
pub fn resolved(path: &Path) -> PathBuf {
    let mut real = path.to_path_buf();
    // As many links as the system follows in one path before it gives up.
    for _ in 0..40 {
        match std::fs::symlink_metadata(&real) {
            Ok(m) if m.file_type().is_symlink() => match std::fs::read_link(&real) {
                Ok(to) if to.is_absolute() => real = to,
                Ok(to) => {
                    let dir = real.parent().map(Path::to_path_buf);
                    real = dir.unwrap_or_default().join(to);
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    real
}

/// `path` with `.suffix` after its whole name: the files a database keeps
/// beside its own. Its extension replaced (`with_extension`), `x.db` and
/// `x.fennec` would share them.
pub fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// Whether `e`, an unlink's error, says no file can have the name it was
/// given: one past the system's limit for a name or a path -- `.times`
/// beside a file named in 250 to 255 bytes, or a path within 6 bytes of
/// `PATH_MAX` -- `ENAMETOOLONG` on Linux and macOS, `ERROR_INVALID_NAME`
/// or `ERROR_FILENAME_EXCED_RANGE` on Windows, each std's
/// `InvalidFilename`. None is there, as where the unlink found none: taken
/// for a removal that failed, every open to write of such a database was
/// refused, where it opened with no times before they were kept.
pub(crate) fn no_such_name(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::InvalidFilename
}

/// The side files whatever writes a database under `<file>.lock` writes
/// beside it ([`beside`]) that a crash leaves there, each as large as the
/// database and never read again: a replica's image as it arrives
/// (`Sink::image_side`), a rewrite under the lock (`rewrite_with`: a
/// checkpoint, a compact the sink writes whole), a rewrite beside the
/// database (`Sink::side`: `compact`, `create index`, the auto-compact) and
/// the shell's `.save` over the file (fennec-cli's `save`) -- a restore's
/// file too (fennec-http's `Archive::restore`, `unseal`) -- and the scratch
/// file a compact past the page cache sorts a collection's records through
/// ([`Scratch`]: on Windows, as large as the collection's live records,
/// where a power cut stops it, and empty where a kill falls between a
/// Unix's open of it and its unlink). Removed by the
/// open that writes the file ([`FileSink`]'s) and by a node as it starts,
/// under each tenant's lock (fennec-http's `sweep_left`), never by a tool
/// that only looks, nor where a lock file stands beside the side file
/// ([`remove_left`]). A crash in a compact beside a 1.4 GB database left its
/// `.beside` until the next compact, which the auto-compact starts only
/// once half the file is dead: the disk the database took, doubled
/// meanwhile (the soak harness, P6).
pub const LEFT_BESIDE: [&str; 5] = ["taking", "compacting", "beside", "saving", "sorting"];

/// A side file the open that writes a file found beside it
/// ([`LEFT_BESIDE`]), removed or kept, for whoever opened it to say
/// ([`Database::swept_on_open`]): a server, a node and the router log each,
/// the shell says each on its stderr, in the words of [`Swept::said`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Swept {
    /// Its name: beside the file a link at the database's name leads to,
    /// where the open writes ([`resolved`]).
    pub path: PathBuf,
    /// The bytes it held, or a link's own where one was there.
    pub bytes: u64,
    /// Kept, not removed: a lock file stands beside it (`<path>.lock`),
    /// which no writer of ours makes beside a side file -- so a database a
    /// user named so, opened once to be written, served or not.
    pub kept: bool,
    /// Renamed into the file's place, which no file had: a swap's image a
    /// cut left beside the name, read whole, the swap finished
    /// ([`finish_swap`]).
    pub taken: bool,
}

impl Swept {
    /// The line an opener says it in, `file` the database as it was named
    /// to it: the same in a server's log, a node's, the router's and on the
    /// shell's stderr, so a search for one finds them all.
    pub fn said(&self, file: &dyn std::fmt::Display) -> String {
        let (side, bytes) = (self.path.display(), self.bytes);
        match (self.kept, self.taken) {
            (_, true) => format!(
                "{side}: renamed to {file}, which was not there: the swap a cut left half done, \
                 finished with its image, {bytes} bytes read whole"
            ),
            (false, false) => format!(
                "{side}: removed, {bytes} bytes a process writing {file} left beside it as it ended"
            ),
            (true, false) => format!(
                "{side}: kept: a lock file beside it, as a database of that name has; \
                 {bytes} bytes beside {file}, to delete with its lock if it is no database"
            ),
        }
    }
}

/// Removes the side file at `side` a crash left beside a database
/// ([`LEFT_BESIDE`], a node's `.importing`), and says what it held: `None`
/// where nothing is there, or where a directory is -- no file of ours,
/// which the next rewrite of the name fails on as it did before. One with
/// a lock file beside it (`<side>.lock`, held or not) is kept and said so
/// ([`Swept::kept`]): no writer of ours makes a lock beside a side file,
/// so one there is a database a user named so, beside another, opened to
/// be written -- served, or stopped, never deleted -- whose writer a
/// removal would have left writing a file no name reaches (#682's
/// reviews). The lock file is looked at, never opened: a descriptor of a
/// lock this process holds, closed, would let its record lock go, and
/// another process's is its own. Looked at only once something is at the
/// name, so an open with nothing left makes one `lstat` a name where it
/// made one `unlink`. A crash's own leftover has no lock file beside it,
/// and goes. The removal is an `unlink`, which follows no link: one put at
/// the name goes, its lock not looked at -- whoever writes the file it
/// names keeps that file's name, whose lock is beside that file
/// (fennec-abi's `lock_path` follows a link) -- the file as it was.
#[cfg(not(target_arch = "wasm32"))]
pub fn remove_left(side: &Path) -> Option<Swept> {
    let meta = std::fs::symlink_metadata(side).ok()?;
    if meta.is_dir() {
        return None;
    }
    let kept = is_a_database(side, &meta);
    if !kept {
        // As large as the database: let go of in steps where the open runs
        // beside others on the disk, a node's tenant opened while the rest
        // serve.
        remove_in_steps(side).ok()?;
    }
    Some(Swept {
        path: side.to_path_buf(),
        bytes: meta.len(),
        kept,
        taken: false,
    })
}

/// Whether what `side`'s `lstat`, `meta`, found there is a database a user
/// named so: no directory, no link, and a lock file beside it
/// ([`remove_left`]).
#[cfg(not(target_arch = "wasm32"))]
fn is_a_database(side: &Path, meta: &std::fs::Metadata) -> bool {
    let of_its_own = !meta.is_dir() && !meta.file_type().is_symlink();
    of_its_own && std::fs::symlink_metadata(beside(side, "lock")).is_ok()
}

/// What [`remove_left`] would keep at `side`, nothing removed, so that no
/// lock need be held to ask: `None` where nothing is there, or what a
/// removal under the lock would take -- a crash's leftover, or the file of a
/// writer at work under it now.
#[cfg(not(target_arch = "wasm32"))]
pub fn would_keep(side: &Path) -> Option<Swept> {
    let meta = std::fs::symlink_metadata(side).ok()?;
    is_a_database(side, &meta).then(|| Swept {
        path: side.to_path_buf(),
        bytes: meta.len(),
        kept: true,
        taken: false,
    })
}

/// What a process writing the file at `path` left beside it as it ended
/// ([`LEFT_BESIDE`]), removed or kept ([`remove_left`]), in that order.
/// Each name is made in one buffer, sized once for the longest, which a
/// Unix's `lstat` reads off the stack: where nothing was left the buffer is
/// the one call to the allocator, one fewer than `.taking`'s name alone
/// made by [`beside`], where the four so made asked nine more (the perf
/// gate's `file-open`, #682's review).
#[cfg(not(target_arch = "wasm32"))]
fn sweep_beside(path: &Path) -> Vec<Swept> {
    let mut swept = Vec::new();
    let longest = LEFT_BESIDE.iter().map(|s| s.len()).max().unwrap_or(0);
    let mut name = std::ffi::OsString::with_capacity(path.as_os_str().len() + 1 + longest);
    for side in LEFT_BESIDE {
        name.clear();
        name.push(path);
        name.push(".");
        name.push(side);
        swept.extend(remove_left(Path::new(&name)));
    }
    swept
}

/// `options` made to make a file its owner's alone: mode 0600 on a Unix,
/// whatever the umask, set by the `open` that makes it -- never a `chmod`
/// after, which leaves the file a moment in the umask's mode, long enough
/// for another user's `open` to keep a descriptor. Every file fennecdb
/// makes holds rows, secrets or the server's `_` collections, and the
/// umask's 0644 let every user of the machine read them. A file there
/// already keeps the mode it has: an operator's `chmod 640` for a backup
/// group is never narrowed. On Windows a file takes its directory's access
/// list, and this changes nothing (a secret's file is `owner_only`'s,
/// fennec-http). `tools/file_create_check.py` holds every file the crates
/// make to these helpers.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// `open`'s `O_NOFOLLOW`: the path's last name is opened only where it is
/// no link (`ELOOP` otherwise). Each target's own number, as its libc's
/// `fcntl.h` has it, the way fennec-abi's `F_SETLK` is read: Linux's
/// differs by processor -- the kernel's generic `0o400000`, and
/// `0o100000` where an architecture's own header moves it (arm, arm64,
/// powerpc, m68k) -- the BSDs' and Apple's is `0x100`, illumos' `0x20000`.
/// A Unix not listed fails to build, naming this: a `0` there left every
/// open beside a database following a link, unsaid, as armv7 Android's
/// library did until this list. fennec-server's hand-over opens with it
/// too (`user::sys::AS_FOUND`).
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "loongarch64",
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "sparc64"
    )
))]
pub const NOFOLLOW: i32 = 0o400000;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "m68k"
    )
))]
pub const NOFOLLOW: i32 = 0o100000;
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub const NOFOLLOW: i32 = 0x100;
#[cfg(any(target_os = "illumos", target_os = "solaris"))]
pub const NOFOLLOW: i32 = 0x20000;
#[cfg(all(
    unix,
    not(any(
        all(
            any(target_os = "linux", target_os = "android"),
            any(
                target_arch = "x86",
                target_arch = "x86_64",
                target_arch = "riscv64",
                target_arch = "s390x",
                target_arch = "loongarch64",
                target_arch = "mips",
                target_arch = "mips64",
                target_arch = "sparc64",
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "powerpc",
                target_arch = "powerpc64",
                target_arch = "m68k"
            )
        ),
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "illumos",
        target_os = "solaris"
    ))
))]
compile_error!(
    "fennec_core::fs::NOFOLLOW: this Unix's O_NOFOLLOW is not known; add it from its libc's fcntl.h"
);

/// [`private`] for a file kept beside a database and opened again when
/// there -- its sync log, its lock -- never opened through a link put at
/// its name: the open would write, and a mode set land, on whatever file
/// the link names. A side file written whole is [`create_private`]'s.
pub fn private_beside(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, NOFOLLOW);
    private(options)
}

/// A side file made [`private`], written from its start and read back: an
/// image, a backup, a record renamed into its place. Made by this open
/// alone (`O_CREAT | O_EXCL`), which follows no link put at its name: one
/// there -- a link, or a file an earlier process left, wider under a
/// release that took the umask's mode -- is removed and the file made
/// anew. Truncated in place, a file kept its mode, and a reader that
/// opened it then read every byte written to it now; opened through a
/// link, the image went into the file the link names, and the mode set on
/// it after with it.
pub fn create_private(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        private(options.create_new(true));
        match options.open(path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                std::fs::remove_file(path)?;
                options.open(path)
            }
            made => made,
        }
    }
    #[cfg(not(unix))]
    options.create(true).truncate(true).open(path)
}

/// [`create_private`] for a small record to be renamed over `like`, given
/// `like`'s mode before a byte is written ([`mode_like`]).
pub fn create_like(path: &Path, like: &Path) -> std::io::Result<File> {
    let file = create_private(path)?;
    mode_like(&file, like)?;
    Ok(file)
}

/// `from` copied into a new file at `to`, made as [`create_private`]
/// makes one, and returned open to read back and to write on at its end:
/// nothing opens `to` again by its name. An archive's image into a
/// restore's `.saving` or a consolidating round's file (fennec-http's
/// `assemble_into`). On Apple's systems an image no other user may read is
/// cloned ([`cloned`]), APFS sharing its blocks, where a copy writes them
/// all: 1 GiB and its fsync took 0.004-0.008 s cloned and 0.81-1.98 s
/// copied on a Mac (docs/design/durability.md#files-modes).
/// Elsewhere through a 1 MiB buffer, which on Linux is no buffer at all:
/// `io::copy` from a `File` into a `BufWriter<File>` is std's
/// `kernel_copy`, the empty buffer flushed and both descriptors handed to
/// `copy_file_range` -- a reflink where the file system shares blocks --
/// as the system's `fs::copy` hands them. On Windows too it writes through
/// the one handle: a copy opened again after `CopyFileExW` could be held
/// between by a copier sharing no writer (32) -- a sync tool, an indexer
/// -- and a consolidating round's image refused.
pub fn copy_private(from: &Path, to: &Path) -> std::io::Result<File> {
    let mut source = File::open(from)?;
    #[cfg(target_vendor = "apple")]
    if let Some(mut clone) = cloned(&source, to)? {
        clone.seek(SeekFrom::End(0))?;
        return Ok(clone);
    }
    let mut out = BufWriter::with_capacity(WRITE_BUF, create_private(to)?);
    std::io::copy(&mut source, &mut out)?;
    out.into_inner()
        .map_err(std::io::IntoInnerError::into_error)
}

/// `source` cloned to `to` (`fclonefileat`), the clone open to read and
/// write, or `None` where it is to be copied instead. Only an image whose
/// mode gives its owner read and write and no one else anything: a clone
/// is made with its source's mode, so a wider image's -- one 0.2.0 made
/// with the umask's `0644` -- would be another user's to open until an
/// `fchmod`, long enough to keep a descriptor reading every write after,
/// and a `0400` one's could not be opened to be written. With
/// `CLONE_NOFOLLOW` a link at `to` is `EEXIST` as any file there is,
/// removed and the clone made again once, as `create_private` does;
/// without it the clone follows one that names no file and is made where
/// it points (macOS 26.1), which the system's `fs::copy`, passing no flag,
/// did. `CLONE_NOOWNERCOPY`: made by root, the clone is root's, as a file
/// root makes is, not the image's owner's. Another file system
/// (`ENOTSUP`), another volume (`EXDEV`) or a system without a flag
/// (`EINVAL`) copies instead. The clone gives back no descriptor, so the
/// name is opened again, as no link (`O_NOFOLLOW`), and held to what the
/// clone made -- one regular file of one name, the process's, on the
/// image's volume and of its length -- and to the name ([`still_named`]):
/// another file a writer of the directory put there between is refused,
/// but for one of the user's own of that length renamed there from beside
/// it, a writer the database's directory trusts anyway (SECURITY.md).
#[cfg(target_vendor = "apple")]
fn cloned(source: &File, to: &Path) -> std::io::Result<Option<File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    extern "C" {
        fn fclonefileat(src: i32, dst_dir: i32, dst: *const std::ffi::c_char, flags: u32) -> i32;
        fn geteuid() -> u32;
    }
    // <sys/fcntl.h>, <sys/clonefile.h> and <sys/errno.h>, the same on
    // every Apple system.
    const AT_FDCWD: i32 = -2;
    const CLONE_NOFOLLOW: u32 = 0x1;
    const CLONE_NOOWNERCOPY: u32 = 0x2;
    const EEXIST: i32 = 17;
    const EXDEV: i32 = 18;
    const EINVAL: i32 = 22;
    const ENOTSUP: i32 = 45;
    let image = source.metadata()?;
    if !image.is_file() || image.mode() & 0o677 != 0o600 {
        return Ok(None);
    }
    let name = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    let mut again = true;
    // SAFETY: a descriptor open across the call and a string it only reads.
    while unsafe {
        fclonefileat(
            source.as_raw_fd(),
            AT_FDCWD,
            name.as_ptr(),
            CLONE_NOFOLLOW | CLONE_NOOWNERCOPY,
        )
    } != 0
    {
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(EEXIST) if again => {
                again = false;
                match std::fs::remove_file(to) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            Some(ENOTSUP | EXDEV | EINVAL) => return Ok(None),
            _ => return Err(e),
        }
    }
    let clone = private_beside(OpenOptions::new().read(true).write(true)).open(to)?;
    let made = clone.metadata()?;
    // SAFETY: no argument, and it cannot fail.
    let me = unsafe { geteuid() };
    if !made.is_file()
        || made.nlink() != 1
        || made.uid() != me
        || (made.dev(), made.len()) != (image.dev(), image.len())
    {
        return Err(std::io::Error::other(format!(
            "{} is not the clone made of the image: another file was put at its name",
            to.display()
        )));
    }
    still_named(&clone, to)?;
    if made.mode() & 0o777 != 0o600 {
        clone.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(test)]
    CLONED_HERE.with(|c| c.set(c.get() + 1));
    Ok(Some(clone))
}

#[cfg(all(test, target_vendor = "apple"))]
thread_local! {
    /// The images [`cloned`] cloned on this thread, for a test that holds
    /// [`copy_private`] to its clone.
    static CLONED_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The permission bits a file `new` made by this process takes from
/// `like`, the file it is to stand for: `like`'s, but for a group's where
/// `new`'s group is another -- the process's or its directory's, where
/// `chgrp backup` gave `like` the backup group, whose read would go to
/// every member of the other: on macOS a directory's group, often `staff`,
/// every local user. `None` where `like` is not the process's user's, as
/// `new` is: a file another user put at a name fennecdb writes -- a link
/// in a shared directory -- lends it nothing (G14's review, F5). Set-id
/// bits are no data file's.
#[cfg(unix)]
pub fn kept_mode(new: &std::fs::Metadata, like: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    if like.uid() != new.uid() {
        return None;
    }
    let mode = like.mode() & 0o777;
    Some(match like.gid() == new.gid() {
        true => mode,
        false => mode & !0o070,
    })
}

/// Gives `new`, a file open to be renamed over `like`, the mode `like`
/// has ([`kept_mode`]): a file replaced -- by a checkpoint, a compact, a
/// restore or a backup with `--force`, a tenant's record -- keeps the mode
/// an operator set on it, which would otherwise go with the inode the
/// rename unlinks. On the open file (`fchmod`), never by its name, which a
/// link could have moved. Owner and group are the rename's, never chowned:
/// a group kept across a rewrite is a setgid directory's
/// (docs/design/durability.md#files-modes). Nothing where `like` is not
/// there: `new` stays its owner's alone. Nothing on Windows, where a
/// renamed file keeps the access list it was made with.
pub fn mode_like(new: &File, like: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let like = match std::fs::metadata(like) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let made = new.metadata()?;
        // Set only where it differs. A `chmod` is a metadata write the
        // file system journals: on APFS it cost each compact of the perf
        // gate's 10 000 rows some 100 000 instructions of the kernel's,
        // 1-2%, where an `fstat` costs next to nothing, and a database its
        // owner's alone -- the usual one -- has the image's mode already.
        if let Some(mode) = kept_mode(&made, &like) {
            if made.permissions().mode() & 0o777 != mode {
                new.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (new, like);
    Ok(())
}

/// Fails where `path` no longer names, as no link, the file `file` is
/// open on: what a rename by that name would move is then another file
/// than the one written through `file` -- a link or a file put there by a
/// writer of its directory since -- and is not renamed into a database's
/// place. An `fstat` and an `lstat`, a rewrite: `swap_in`'s, and before
/// each rename of fennec-http's archive, a backup and an unseal.
///
/// On Windows the name is opened as no link, for no access and sharing
/// everything, and its volume's serial number and file index compared with
/// the handle's (`GetFileInformationByHandle`): until the image review's
/// second round a rename there went by the name alone, held by nothing but
/// `<file>.lock` -- `Sink::adopt` was handed the follower's handle and let
/// it be.
#[cfg(any(unix, windows))]
pub fn still_named(file: &File, path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        let (open, there) = (file.metadata()?, std::fs::symlink_metadata(path)?);
        (open.dev(), open.ino()) == (there.dev(), there.ino())
    };
    #[cfg(windows)]
    let same = windows::named(file, path)?;
    if !same {
        return Err(std::io::Error::other(format!(
            "{} is no longer the file written: another was put at its name, which is not \
             renamed into the database's place",
            path.display()
        )));
    }
    Ok(())
}

/// `path` and the directories above it that are missing, each made its
/// owner's alone (0700 on a Unix) as [`private`] makes a file: a node's
/// tenants, an archive. One there already keeps its mode.
pub fn create_dir_private(path: &Path) -> std::io::Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(path)
}

/// One new directory at `path`, its owner's alone (0700 on a Unix): one
/// there already, or a link at the name, is refused (`AlreadyExists`)
/// rather than used. A directory of a process's own in one every user
/// writes -- `fennec verify`'s in the temp directory -- where a name made
/// by `recursive` or a file's open could be another user's, put there
/// first.
pub fn create_dir_new(path: &Path) -> std::io::Result<()> {
    // Borrowed mutably, not bound `mut`: only a Unix sets the mode, and a
    // `mut` no other build uses is denied there (`unused_mut`).
    let dir = &mut std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(dir, 0o700);
    dir.create(path)
}

/// Removes the file at `path`, if there is one, and makes its removal
/// durable.
#[cfg(unix)]
fn remove_synced(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => sync_dir(path).map_err(|e| std::io::Error::other(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes the sync log beside `path` ([`crate::synclog`]), durably: what
/// renames another file into a database's place -- a restore, a backup
/// unsealed, a tenant's import -- does it first, so that the log of the
/// file that was there is not applied to the new one. No log where the
/// platform keeps none; the times beside the file go in every build.
pub fn forget_sync_log(path: &Path) -> std::io::Result<()> {
    // The times beside the file go too (`times.rs`): they name the file
    // they were written beside, and each entry the bytes it was noted
    // after, so no reader takes them for the file renamed in whether the
    // removal lasts or not: it need not be durable. By their name, in a
    // build that keeps none too (a 32-bit one, Windows's), which has no
    // `times.rs` and puts files in a database's place all the same: the
    // next to open that file may be a build that reads them.
    let _ = std::fs::remove_file(beside(&resolved(path), "times"));
    #[cfg(unix)]
    return remove_synced(&crate::synclog::path_for(&resolved(path)));
    #[cfg(not(unix))]
    {
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Disk {
    /// Writes whatever is pending: the records handed over, in turn, then
    /// the bytes appended after them.
    fn write_pending(&mut self, pending: &Mutex<Pending>) -> Result<()> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let Pending { handed, bytes } = std::mem::take(&mut *lock(pending));
        // By value, each buffer let go of once it is written: borrowed, a
        // graph's record stayed in memory until the last one was. Nothing
        // needs them after a failed write: it fails the sink, which writes
        // nothing more until the file is opened again, and the bytes
        // appended are dropped with them, as they always were.
        for (buf, from) in handed {
            self.put(&buf[from..])?;
        }
        self.put(&bytes)
    }

    /// Writes whatever is pending and then `bytes`, which do not go through
    /// the buffer.
    fn write_through(&mut self, pending: &Mutex<Pending>, bytes: &[u8]) -> Result<()> {
        self.write_pending(pending)?;
        self.put(bytes)
    }

    /// Writes `bytes` at the file's end; a failure fails the sink.
    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        if let Err(e) = self.file.write_all(bytes) {
            self.failed = Some(e.into());
            return Err(self.failed.clone().unwrap());
        }
        self.written += bytes.len() as u64;
        self.end += bytes.len() as u64;
        #[cfg(unix)]
        self.tail.wrote(bytes);
        Ok(())
    }

    /// Makes the first `upto` appended bytes durable, unless they are --
    /// and, `inherited` asked, the bytes the file held before them, once.
    /// What `inherited` costs a durability: where its bytes are covered,
    /// the test of it below (and of the flag where it is asked); where it
    /// fsyncs, the store clearing the flag. A plain sync passes `false`.
    fn sync(&mut self, pending: &Mutex<Pending>, upto: u64, inherited: bool) -> Result<()> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        if self.synced >= upto {
            if inherited && self.inherited {
                return self.sync_inherited();
            }
            return Ok(());
        }
        self.write_pending(pending)?;
        #[cfg(unix)]
        let synced = self.tail.sync(&self.file);
        #[cfg(not(unix))]
        let synced = self.file.sync_data();
        if let Err(e) = synced {
            self.failed = Some(e.into());
            return Err(self.failed.clone().unwrap());
        }
        #[cfg(test)]
        {
            self.fsyncs += 1;
            FSYNCS_HERE.with(|n| n.set(n.get() + 1));
        }
        self.synced = self.written;
        self.inherited = false;
        self.durable.store(self.end, Ordering::Release);
        Ok(())
    }

    /// The bytes an earlier process left, fsynced by a durability that
    /// covers nothing appended: the file itself, as the first sync of an
    /// open does, but with no sync log begun -- the log is for the bytes
    /// this sink writes, and an app that opened its file and wrote
    /// nothing, whose `fennec_sync` lands here, made 260 KB of it on
    /// Android for this. What was written meanwhile is covered too, the
    /// fsync being the whole file's; the log's generation begins at the
    /// next sync, which still fsyncs the file (`Tail::direct`, set until
    /// a sync runs, as `inherited` is).
    #[cold]
    fn sync_inherited(&mut self) -> Result<()> {
        if let Err(e) = self.file.sync_data() {
            self.failed = Some(e.into());
            return Err(self.failed.clone().unwrap());
        }
        #[cfg(test)]
        {
            self.fsyncs += 1;
            FSYNCS_HERE.with(|n| n.set(n.get() + 1));
        }
        self.synced = self.written;
        self.inherited = false;
        self.durable.store(self.end, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    /// The fsyncs a file's sink ran on this thread, for a test that opens
    /// a database and holds no sink of its own to count them on.
    static FSYNCS_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// The fsyncs of a file as an open found it this thread ran
    /// ([`existing_synced_here`]).
    static EXISTING_SYNCED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many fsyncs of a file as its open found it this thread has run
/// (`Sink::sync_existing`): what fennec-http's test holds a database's
/// open to before its times are opened, whose first promise rests on it
/// (`times.rs`, *Settled at the open*), and which no test of another
/// crate sees otherwise.
#[doc(hidden)]
pub fn existing_synced_here() -> u64 {
    EXISTING_SYNCED.with(|n| n.get())
}

impl FileSink {
    /// Renames `from`, a whole image fsynced and open as `image`, over the
    /// file and appends to it from then on. Whatever was pending is in the
    /// image: written after it, it would be there twice. A failure after
    /// the rename leaves the sink failed, so nothing waiting is told its
    /// write is durable.
    fn swap_in(
        &self,
        disk: &mut Disk,
        #[cfg(not(windows))] image: File,
        // On Windows, whether `from` still named the file written as its
        // handle was let go ([`still_named`]), which fails the sink here as
        // a Unix's look below does.
        #[cfg(windows)] named: std::io::Result<()>,
        from: &Path,
    ) -> Result<()> {
        let swapped = (|| -> Result<File> {
            // The handle that wrote the image, or one that followed no link
            // to it ([`Sink::adopt`]), and the file the sink appends to
            // after: it takes the mode of the file it replaces on this
            // handle (`mode_like`), so an operator's `chmod 640` lasts
            // through every compact. Opened again by its name, as up to
            // G14's review, a link put at `.compacting` meanwhile led the
            // open, the `fchmod` and every append after to the file it
            // named.
            #[cfg(not(windows))]
            let mut f = image;
            #[cfg(not(windows))]
            mode_like(&f, &self.path)?;
            // The rename goes by the name: one another file was put at
            // since is renamed over nothing.
            #[cfg(unix)]
            still_named(&f, from)?;
            #[cfg(windows)]
            named?;
            #[cfg(unix)]
            disk.tail.forget(&disk.file)?;
            // Before the rename, the one place every image goes through.
            if let Some(told) = &disk.told {
                told(from);
            }
            #[cfg(not(windows))]
            std::fs::rename(from, &self.path)?;
            #[cfg(not(windows))]
            sync_dir(&self.path)?;
            // On Windows the rename is tried again while another handle
            // refuses it, and the file flushed through the handle opened
            // here before its directory is (docs/design/windows.md).
            #[cfg(windows)]
            let mut f = windows::swap(from, &self.path)?;
            f.seek(SeekFrom::End(0))?;
            Ok(f)
        })();
        lock(&self.pending).clear();
        match swapped {
            Ok(f) => {
                // Everything appended so far is in the image, and the image
                // is on disk.
                let len = f.metadata().map_or(0, |m| m.len());
                #[cfg(unix)]
                disk.tail.reset(len);
                // The file replaced, renamed over and so unlinked, is let go
                // of in steps once nothing maps it ([`release`]): closed
                // here, its last mapping's `munmap` sent every block's
                // discard at once.
                release(std::mem::replace(&mut disk.file, f));
                disk.written = self.appended;
                disk.synced = self.appended;
                disk.inherited = false;
                // The image is on disk whole, and nothing after it yet.
                disk.end = len;
                self.durable.store(len, Ordering::Release);
                Ok(())
            }
            Err(e) => {
                disk.failed = Some(e.clone());
                Err(e)
            }
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<(FileSink, Vec<u8>)> {
        let (sink, existing, _) = FileSink::open_sweeping(path)?;
        Ok((sink, existing))
    }

    /// [`Self::open`], and what it removed or kept beside the file
    /// ([`Swept`]).
    fn open_sweeping(path: impl AsRef<Path>) -> Result<(FileSink, Vec<u8>, Vec<Swept>)> {
        let (mut file, path, swept) = FileSink::create(path)?;
        let mut existing = Vec::new();
        file.read_to_end(&mut existing)?;
        file.seek(SeekFrom::End(0))?;
        Ok((FileSink::over(file, path), existing, swept))
    }

    /// Opens the file for reading and appending, creating it with the magic
    /// alone when it is missing or empty, and removes what a crash left
    /// beside it: what it removed or kept comes back with it.
    fn create(path: impl AsRef<Path>) -> Result<(File, PathBuf, Vec<Swept>)> {
        // The file a link leads to, kept as the sink's path: every rewrite
        // renames over it, leaving the link a link.
        let path = resolved(path.as_ref());
        // An existing file is the database: never truncated, its mode kept.
        // Opened first as one -- the same one `open` as with `O_CREAT`, so
        // an open finding its file pays nothing more (the perf gate's
        // `file-open`) -- and made only where no file has the name and no
        // swap a cut left half done stands beside it ([`finish_swap`],
        // which finishes it or refuses). Made at once, an empty database
        // stood where NTFS's replacing rename, half applied at a power cut,
        // left the name gone and a compact's whole image beside it, and the
        // sweep below removed the image: every write lost (the Windows
        // power-cut rig, docs/design/windows.md#torn-ntfs-log).
        let mut options = OpenOptions::new();
        options.read(true).write(true).truncate(false);
        #[cfg(not(target_arch = "wasm32"))]
        let (mut file, taken) = match options.open(&path) {
            Ok(file) => (file, None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let taken = finish_swap(&path)?;
                (private(options.create(true)).open(&path)?, taken)
            }
            Err(e) => return Err(e.into()),
        };
        #[cfg(target_arch = "wasm32")]
        let mut file = private(options.create(true)).open(&path)?;
        // What a process writing the file left beside it as it ended
        // ([`LEFT_BESIDE`]): an image its follower was taking, a rewrite's
        // `.compacting`, a compact's or an index's `.beside`, a `.save`'s
        // `.saving`, each as large as the database and never read. Removed
        // by whoever opens the file to write it, its owner under
        // `<file>.lock` -- a primary's, a copy's, an app's, the shell's --
        // never by a tool that only looks (`open_read_only`). None is being
        // written as this open runs: the lock, which a `.save` takes too,
        // refuses a second holder of the file in this process as in another,
        // and this database rewrites nothing before it is open.
        // A link at a name goes, not the file it names; a directory there,
        // and a file with a lock file beside it -- a database a user named
        // so -- stay ([`remove_left`]). Left to the follower as it
        // started, a copy started again as a primary kept its `.taking` for
        // good; left to the next compact, a crash in one doubled the disk
        // the database took until a compact ran again. A swap's image
        // taken in above is said first; what else stood beside it -- a
        // compact's `.sorting` -- goes after it as beside any file.
        #[cfg(not(target_arch = "wasm32"))]
        let swept = {
            let mut swept = sweep_beside(&path);
            if let Some(taken) = taken {
                swept.insert(0, taken);
            }
            swept
        };
        #[cfg(target_arch = "wasm32")]
        let swept = Vec::new();
        if file.metadata()?.len() == 0 {
            // A log left beside a file of that name is not this one's.
            #[cfg(unix)]
            let _ = std::fs::remove_file(crate::synclog::path_for(&path));
            // Out of the search indexer's reach, one handle fewer that may
            // refuse a rename over it.
            #[cfg(windows)]
            windows::mark_unindexed(&file);
            file.write_all(&MAGIC[..])?;
            file.flush()?;
            file.seek(SeekFrom::Start(0))?;
        } else {
            // What the last process made durable through the sync log and
            // the machine lost from the file goes back before it is read.
            #[cfg(unix)]
            crate::synclog::recover(&file, &crate::synclog::path_for(&path))?;
        }
        Ok((file, path, swept))
    }

    /// A sink appending to `file`, which is positioned at its end.
    fn over(file: File, path: PathBuf) -> FileSink {
        let end = file.metadata().map_or(0, |m| m.len());
        let durable = Arc::new(AtomicU64::new(0));
        FileSink {
            pending: Arc::new(Mutex::new(Pending::default())),
            appended: 0,
            origin: end,
            disk: Arc::new(Mutex::new(Disk {
                file,
                written: 0,
                synced: 0,
                end,
                durable: Arc::clone(&durable),
                inherited: true,
                #[cfg(test)]
                fsyncs: 0,
                failed: None,
                told: None,
                #[cfg(unix)]
                tail: Tail::new(&path, end),
            })),
            path,
            #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
            mapping: None,
            behind: false,
            durable,
            marks_past: NO_MARKS,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Cuts the file back to its first `len` bytes, before anything is
    /// appended: past them is a record a crash left cut short (see
    /// [`Database::load`]). Left there, it swallowed the first write
    /// appended after it -- acknowledged, and gone on the next open.
    /// `marked` (`Database::marks_cut`), a close's mark ends the records
    /// kept (`engine::synced_mark`): they are durable once this returns,
    /// and the mark claims them, so the next open reads the file as this
    /// one did. The records that claimed how far it was durable may have
    /// gone with the tail: left unmarked, the next open found it durable
    /// only as far as the records kept claim, and cut a synced record the
    /// disk had flipped a bit of, which this open read unchecked below that
    /// point, with every record after it
    /// (docs/design/storage.md#file-format). Where the file now ends, past
    /// the mark.
    ///
    /// Each step fsynced before the next, since the pages one fsync covers
    /// reach the disk in no set order, a file's length among them. A power
    /// cut after any step leaves a file every way of opening reads as this
    /// open read it -- given a disk that keeps of a write a power cut stops
    /// a part from one end, the rest as it was, and changes no byte the
    /// write did not cover: no sector is taken to land whole -- but between
    /// the zero and the mark's kind byte (step 2), where the walk stops at
    /// the zero and the kept records' claims alone say how far the file
    /// was durable: a row below this open's point that fails its sum is
    /// judged across what follows the zero, refused where the judgment
    /// reaches a whole record claiming past it, and cut with every record
    /// after it where it reaches none. Every record claiming past the row
    /// has its head under the bytes this cut writes, 19 and a fork's
    /// record -- a dead spill whose head the zero is, or the record after
    /// a torn record shorter than those bytes, whose head the others take
    /// -- or the torn record's text is made a record whole by its sum
    /// claiming nothing, which the judgment finds before the cut's bytes
    /// reach it, and a head past the end after it, where the judgment
    /// stops. The fork's record, whole by its sum and claiming nothing, is
    /// never where it stops: the head past the end, on the disk before the
    /// record is, is no head to a judgment (`engine::CUT_SHORT`), and the
    /// look goes on past both as where no fork is. A write or an fsync
    /// that fails there, the zero written, leaves that state for an open
    /// tried again with no power cut (docs/design/storage.md, *The cut's
    /// order*, each state and what it opens as).
    ///
    /// 1. The file, before anything claims it durable: the earlier
    ///    process's pages, which a mark under the same fsync could outlive
    ///    (the next open read a lost page's zeros as the rows it held), and
    ///    a close's mark ending what is kept, which the shorter length could
    ///    outlive (the next open then cut synced rows).
    /// 2. Marked, the mark over the torn record's first bytes, and after it
    ///    `engine::CUT_SHORT`, a head whose length runs past any file: the
    ///    walk stops there as at any torn tail, nothing of what the torn
    ///    record held read or judged, where after the mark alone it read
    ///    the record's next bytes as records -- a client's text whole by its
    ///    sum applied as a write -- and after a single zero judged them,
    ///    refusing the open where one claimed past it. Three writes, each
    ///    fsynced: a zero over the torn record's kind, then the rest, then
    ///    the mark's kind byte, so the head is the torn record's, a zero or
    ///    the whole mark and never a mix, whatever a power cut keeps of
    ///    each; four with `then`, the head past the end written on its own
    ///    after the zero, before the rest. Inside a 512-byte sector it was
    ///    one write, taken to land whole, which a disk need not do: NVMe
    ///    lands whole a command no longer than its atomic write unit for a
    ///    power failure (AWUPF, one logical block where it says no more),
    ///    and these bytes reach it as their page's writeback, eight blocks
    ///    of a 512-byte format, past an AWUPF of one; SATA promises
    ///    nothing. A part of the mark kept and the rest lost framed the
    ///    head anew -- the open could cut synced rows -- or the mark kept
    ///    whole and the head after it lost, a client's text after it read
    ///    as a write (docs/design/storage.md, *No sector taken whole*).
    /// 3. The cut after the mark (`set_len`), the length's alone where the
    ///    file is unmarked: a file of no sums, or one a whole mark already
    ///    ends the records of.
    ///
    /// `then`, a record kept after the mark -- the history an open forks
    /// where the file did not stop clean (`Database::fork_if_unclean`) --
    /// goes in the write of the mark's rest, between the mark and the head
    /// past the end: on the disk before the mark's kind byte is, so no
    /// state a power cut leaves ends with the mark alone, which reads as a
    /// clean stop, and after the head past the end is, so no state holds
    /// the record whole with the torn record's next bytes after it, which
    /// may read as a head that ends it to a judgment. Unmarked, it is
    /// written after the cut, and synced.
    pub fn cut(&mut self, len: usize, marked: bool, then: &[u8]) -> Result<u64> {
        // Out of the mapping first, which then covers no byte past the
        // file's end: a page wholly past it is the process's end to read
        // (`SIGBUS`), and the appends after the cut land in those bytes, in
        // place, under every slice of the mapping a reader takes
        // (`Mapping::as_ref`). Only an open cuts, before anything reads.
        // The mark is past what it covers too: no record points there.
        #[cfg(all(unix, target_pointer_width = "64"))]
        if let Some(m) = &self.mapping {
            m.cover(len);
        }
        let mut disk = lock(&self.disk);
        synced_step(&disk.file)?;
        let at = len as u64;
        let end = match marked {
            false => at,
            true => {
                // The mark, what is kept after it, then the head past the end.
                let mut head = crate::engine::synced_mark();
                head.extend_from_slice(then);
                let end = at + head.len() as u64;
                head.extend_from_slice(&crate::engine::CUT_SHORT);
                // Three writes wherever the cut falls in a sector: two
                // fsyncs more than one write (about 7 ms an open that cuts,
                // on macOS's `F_FULLFSYNC`), which took the disk to land
                // its bytes whole, as a disk need not (above).
                written_step(&disk.file, at, &[0])?;
                synced_step(&disk.file)?;
                // A fork's record goes on the disk after the head past the
                // end does, one fsync more (about 3.5 ms): written with it,
                // a power cut could keep the record whole and nothing of the
                // head, and the torn record's next bytes read as one that
                // ends it, which a judgment from the zero stops at (above).
                let rest = match then.is_empty() {
                    true => &head[1..],
                    false => {
                        written_step(&disk.file, end, &crate::engine::CUT_SHORT)?;
                        synced_step(&disk.file)?;
                        &head[1..head.len() - crate::engine::CUT_SHORT.len()]
                    }
                };
                written_step(&disk.file, at + 1, rest)?;
                synced_step(&disk.file)?;
                written_step(&disk.file, at, &head[..1])?;
                synced_step(&disk.file)?;
                end
            }
        };
        cut_file(&disk.file, end)?;
        synced_step(&disk.file)?;
        // Unmarked, the file ends with no mark a clean stop is read by:
        // what is kept goes after the cut.
        let end = match marked || then.is_empty() {
            true => end,
            false => {
                written_step(&disk.file, end, then)?;
                synced_step(&disk.file)?;
                end + then.len() as u64
            }
        };
        disk.file.seek(SeekFrom::End(0))?;
        if !then.is_empty() {
            self.marks_past = MARK_AT_CLOSE;
        }
        // The file's fsync, what the earlier process left among it.
        disk.inherited = false;
        disk.end = end;
        self.origin = end.wrapping_sub(disk.written);
        self.durable.store(end, Ordering::Release);
        #[cfg(unix)]
        disk.tail.reset(end);
        Ok(end)
    }
}

impl FileSink {
    /// `record` appended and the file fsynced by its own fsync, before a
    /// database takes the sink: the history an open forks where a file it
    /// cut nothing off did not stop clean (`Database::fork_if_unclean`).
    /// Where the file then ends, every byte before it durable.
    fn kept(&mut self, record: &[u8]) -> Result<u64> {
        self.append(record)?;
        self.sync_direct()?;
        self.marks_past = MARK_AT_CLOSE;
        Ok(lock(&self.disk).end)
    }
}

/// `file` cut, or grown, to `len` bytes ([`FileSink::cut`]). Windows cuts
/// no file a view of it maps, and says so by name (`windows::cut_refused`).
fn cut_file(file: &File, len: u64) -> Result<()> {
    let cut = file.set_len(len);
    #[cfg(test)]
    if cut.is_ok() {
        stepped(CutStep::SetLen(len));
    }
    match cut {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(e) => Err(windows::cut_refused(e)),
        #[cfg(not(windows))]
        Err(e) => Err(e.into()),
    }
}

/// `file`'s fsync, a step of [`FileSink::cut`].
fn synced_step(file: &File) -> Result<()> {
    file.sync_data()?;
    #[cfg(test)]
    stepped(CutStep::Sync);
    Ok(())
}

/// `bytes` written over `file` at `at`, a step of [`FileSink::cut`].
fn written_step(mut file: &File, at: u64, bytes: &[u8]) -> Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.write_all(bytes)?;
    #[cfg(test)]
    stepped(CutStep::Write(at, bytes.to_vec()));
    Ok(())
}

/// A step of [`FileSink::cut`] that completed, as a test replays what a
/// power cut after each leaves on the disk.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum CutStep {
    Sync,
    Write(u64, Vec<u8>),
    SetLen(u64),
}

#[cfg(test)]
thread_local! {
    /// The steps of the cuts this thread made since it last took them.
    static CUT_STEPS: std::cell::RefCell<Vec<CutStep>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn stepped(step: CutStep) {
    CUT_STEPS.with(|s| s.borrow_mut().push(step));
}

impl FileSink {
    /// Another file took this one's place, durable to its end: a close
    /// marks it only once an fsync covered more.
    fn rewritten(&mut self) {
        if self.marks_past != NO_MARKS {
            self.marks_past = self.durable.load(Ordering::Acquire);
        }
    }

    /// The buffer holding `held` bytes after an append: written behind the
    /// database -- by the caller once it lets the lock go -- unless that
    /// has fallen behind by `WRITE_HELD`.
    #[inline(always)]
    fn outgrown(&mut self, held: usize) -> Result<()> {
        if held >= WRITE_BUF && !(self.behind && held < WRITE_HELD) {
            // Not while a durability fsyncs the file, whose writes wait for
            // it: this runs under the database's lock, and every request
            // would wait out the fsync too. The first append past the
            // buffer once it is done writes them, or the next durability;
            // past `WRITE_HELD` they wait it out here.
            let disk = match self.disk.try_lock() {
                Ok(disk) => Some(disk),
                Err(std::sync::TryLockError::WouldBlock) if held < WRITE_HELD => None,
                Err(std::sync::TryLockError::WouldBlock) => Some(lock(&self.disk)),
                Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            };
            if let Some(mut disk) = disk {
                disk.write_pending(&self.pending)?;
            }
        }
        Ok(())
    }
}

impl Sink for FileSink {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.appended += bytes.len() as u64;
        // A record the buffer could not hold is written where it lies, as
        // the buffer would have been once it held it: copied in first, a
        // block of 50 000 768-dim rows was 154 MB more of heap for the
        // time of the write, which macOS's allocator then kept.
        if bytes.len() >= WRITE_BUF {
            return lock(&self.disk).write_through(&self.pending, bytes);
        }
        let held = {
            let mut pending = lock(&self.pending);
            pending.bytes.extend_from_slice(bytes);
            pending.bytes.len()
        };
        self.outgrown(held)
    }
    /// A replica's record, its claim this file's, as its parts: appended
    /// under one lock -- the buffer's, or the disk's for a record the
    /// buffer cannot hold -- so that no durability writes the file between
    /// them. A syncer takes its durability under the database's lock and
    /// runs it after: appended a part at a time, its fsync could write out
    /// the head and body alone and store the durable point inside the
    /// record, which every record after it then claimed, and a power cut
    /// that took the trailer alone refused the open where it cuts
    /// (`a_record_in_parts_is_never_split_by_a_sync`). Apart from
    /// [`Self::append`], which a lone write's record takes: a loop over
    /// one part there cost every write.
    fn record_parts(&mut self, _seq: u64, _original: &[u8], parts: &[&[u8]]) -> Result<()> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        self.appended += len as u64;
        if len >= WRITE_BUF {
            let mut disk = lock(&self.disk);
            for p in parts {
                disk.write_through(&self.pending, p)?;
            }
            return Ok(());
        }
        let held = {
            let mut pending = lock(&self.pending);
            for p in parts {
                pending.bytes.extend_from_slice(p);
            }
            pending.bytes.len()
        };
        self.outgrown(held)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn durable(&self) -> Option<Arc<AtomicU64>> {
        Some(Arc::clone(&self.durable))
    }
    fn set_durable(&mut self, at: u64) {
        self.durable.fetch_max(at, Ordering::AcqRel);
        let end = lock(&self.disk).end;
        if self.marks_past != MARK_AT_CLOSE {
            self.marks_past = self.durable.load(Ordering::Acquire).max(end);
        }
    }
    /// Pending until the durability runs, however large: written here, a
    /// kept graph's record waited out any fsync under way as well. The
    /// buffer is kept as it came ([`Pending`]), the bytes appended before
    /// it handed in ahead of it, so that what is appended after it goes
    /// after it. Only the bytes appended count against the buffer
    /// ([`Self::outgrown`]): a record waits for its durability, unless the
    /// appends after it outgrow the buffer first, which then write it
    /// ahead of them.
    fn append_deferred(&mut self, record: Vec<u8>, from: usize) -> Result<()> {
        self.appended += (record.len() - from) as u64;
        let mut pending = lock(&self.pending);
        if !pending.bytes.is_empty() {
            let before = std::mem::take(&mut pending.bytes);
            pending.handed.push((before, 0));
        }
        pending.handed.push((record, from));
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> Result<()> {
        self.rewrite_with(&mut |out| out.write(bytes))
    }

    /// The image goes to a side file that is renamed over the database, so
    /// until the rename the old file stands whole: an image that cannot be
    /// written -- a full disk during `compact` -- leaves the appends still
    /// pending there to reach the old file, and a durability waiting on them
    /// finds them on disk. They were cleared before the image once, and a
    /// failed one then let `--sync always` answer "durable" for a write in
    /// neither file. From the rename on, the new file holds them; a failure
    /// after it leaves the sink failed, so nothing waiting is told otherwise.
    fn rewrite_with(
        &mut self,
        image: &mut dyn FnMut(&mut dyn ImageOut) -> Result<()>,
    ) -> Result<()> {
        let mut disk = lock(&self.disk);
        if let Some(e) = &disk.failed {
            return Err(e.clone());
        }
        let tmp = beside(&self.path, "compacting");
        let written = (|| -> Result<File> {
            let mut out = FileImage {
                w: BufWriter::with_capacity(WRITE_BUF, create_private(&tmp)?),
                at: 0,
                db: Some(&self.path),
            };
            image(&mut out)?;
            let file = out
                .w
                .into_inner()
                .map_err(|e| crate::error::Error::Io(e.to_string()))?;
            file.sync_all()?;
            Ok(file)
        })();
        let written = match written {
            Ok(file) => file,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
        {
            self.mapping = None;
        }
        // Renamed in through the handle that wrote it, never opened again
        // by its name (`swap_in`).
        #[cfg(not(windows))]
        self.swap_in(&mut disk, written, &tmp)?;
        // Windows' swap opens it again itself, once this handle is closed:
        // the name held to it first.
        #[cfg(windows)]
        {
            let named = still_named(&written, &tmp);
            drop(written);
            self.swap_in(&mut disk, named, &tmp)?;
        }
        self.origin = disk.end.wrapping_sub(disk.written);
        drop(disk);
        self.rewritten();
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn side(&self) -> Option<PathBuf> {
        Some(beside(&self.path, "beside"))
    }

    /// The volume the side file goes to: the file's directory's.
    #[cfg(not(target_arch = "wasm32"))]
    fn free_bytes(&self) -> Option<u64> {
        match self.path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => free_in(dir),
            _ => free_in(Path::new(".")),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn image_side(&self) -> Option<PathBuf> {
        Some(beside(&self.path, "taking"))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn on_swap(&mut self, told: Told) {
        lock(&self.disk).told = Some(told);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(&mut self, side: &Path, written: &File) -> Result<()> {
        let mut disk = lock(&self.disk);
        if let Some(e) = &disk.failed {
            return Err(e.clone());
        }
        // The handle that wrote it, the file appended to after: whatever
        // was put at `side`'s name since -- a link, or a file, which an
        // open by the name (`O_NOFOLLOW`) took and renamed in -- is not the
        // one written, and `swap_in`'s `still_named` refuses it, the
        // database as it was. On Windows, whose swap opens the file again
        // by its name, the name is held to that handle's file the same way
        // (by its file index), which until the image review's second round
        // nothing did.
        #[cfg(not(windows))]
        let image = written.try_clone()?;
        #[cfg(windows)]
        let named = still_named(written, side);
        #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
        {
            self.mapping = None;
        }
        #[cfg(not(windows))]
        self.swap_in(&mut disk, image, side)?;
        #[cfg(windows)]
        self.swap_in(&mut disk, named, side)?;
        self.origin = disk.end.wrapping_sub(disk.written);
        drop(disk);
        self.rewritten();
        Ok(())
    }
    /// The file as it stands, mapped read-only, with room past its end:
    /// what a mapped database points its stores at after a rewrite. The
    /// mapping it had covers the file the rename replaced, which is
    /// unlinked and goes when the last location pointing into it does.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    fn remapped(&mut self) -> Option<crate::store::Base> {
        let disk = lock(&self.disk);
        let len = disk.file.metadata().ok()?.len() as usize;
        if len == 0 {
            return None;
        }
        let m = Arc::new(Mapping::with_room(&disk.file, len).ok()?);
        self.mapping = Some(m.clone());
        Some(m)
    }

    /// Writes what is pending -- under the database's lock, where the
    /// appends leave it to the durability, but only once a handover is due
    /// -- and hands back the file mapped as far as it now goes: the mapping
    /// the stores read from, grown over the appends, or where they outgrew
    /// its room a new one.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    fn written_through(&mut self) -> Result<Option<crate::store::Base>> {
        let mut disk = lock(&self.disk);
        disk.write_pending(&self.pending)?;
        let len = disk.file.metadata()?.len() as usize;
        if let Some(m) = self.mapping.as_ref().filter(|m| m.cover(len)) {
            return Ok(Some(m.clone()));
        }
        let m = Arc::new(Mapping::with_room(&disk.file, len)?);
        self.mapping = Some(m.clone());
        Ok(Some(m))
    }

    /// The disk is held by whoever writes or fsyncs the file, and nothing
    /// but a durability takes it without the database's lock: held, one is
    /// under way.
    #[cfg(not(target_arch = "wasm32"))]
    fn syncing(&self) -> bool {
        matches!(
            self.disk.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    /// Pushes the whole file to disk, the bytes an earlier process wrote
    /// and never synced included. After a crash of the process alone they
    /// are in the file but may be only in the kernel's cache: a primary
    /// calls this before it tells a replica they exist.
    /// The pending appends written, and no fsync: past the process's end,
    /// in the kernel's cache.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_out(&mut self) -> Result<()> {
        lock(&self.disk).write_pending(&self.pending)
    }

    /// Counts the bytes appended alone, `all` set or not: a record handed
    /// over ([`Sink::append_deferred`]) is left to the durability its
    /// caller, the keeper, runs as it lets the read lock go, and with only
    /// records pending this is `None` and a handover due waits for that
    /// durability ([`Sink::written_all`]). Counted, the write behind of
    /// whichever buffered write landed first after the keeper let go of the
    /// lock would write the graph's megabytes before that request was
    /// answered, which the keeper's durability writes a moment later
    /// anyway.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_behind(&mut self, all: bool) -> Option<Durability> {
        self.behind = true;
        let held = lock(&self.pending).bytes.len();
        if held == 0 || (held < BEHIND_AT && !all) {
            return None;
        }
        let (disk, pending) = (Arc::clone(&self.disk), Arc::clone(&self.pending));
        // Not while a durability fsyncs the file: it writes them itself, and
        // the request this runs for, a buffered write, would wait out the
        // fsync -- a ledger's transfer beside the syncer's waited 126 ms.
        // Left, they are the next write behind's.
        Some(Box::new(move || match disk.try_lock() {
            Ok(mut disk) => disk.write_pending(&pending),
            Err(std::sync::TryLockError::WouldBlock) => Ok(()),
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().write_pending(&pending),
        }))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn written_all(&self) -> bool {
        lock(&self.pending).is_empty()
    }

    /// The pending appends written and the file fsynced as
    /// [`Disk::sync_inherited`] fsyncs it: the log's generation, where none
    /// began, begins at the next sync, which still fsyncs the file.
    fn sync_direct(&mut self) -> Result<()> {
        let mut disk = lock(&self.disk);
        disk.write_pending(&self.pending)?;
        disk.sync_inherited()
    }

    fn sync_existing(&mut self) -> Result<()> {
        let mut disk = lock(&self.disk);
        disk.file.sync_data()?;
        EXISTING_SYNCED.with(|n| n.set(n.get() + 1));
        disk.inherited = false;
        self.durable.store(disk.end, Ordering::Release);
        Ok(())
    }

    /// Writes the pending appends and pushes them to disk. Because of the
    /// buffer, the last writes can be lost if the process dies before `sync`
    /// is called; fennecdb never fsyncs every write anyway -- this buffer
    /// extends that model.
    fn sync(&mut self) -> Result<()> {
        lock(&self.disk).sync(&self.pending, self.appended, false)
    }
    /// Touches no file: the write and the fsync are both the durability's,
    /// which runs without the database's lock. It covers what an earlier
    /// process left in the file as well (`Disk::inherited`): what an
    /// answer waits for covers every byte a request may have been shown.
    fn flush(&mut self) -> Result<Option<Durability>> {
        let (disk, pending, upto) = (
            Arc::clone(&self.disk),
            Arc::clone(&self.pending),
            self.appended,
        );
        Ok(Some(Box::new(move || {
            lock(&disk).sync(&pending, upto, true)
        })))
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn close_log(&mut self) {
        #[cfg(unix)]
        self.let_log_go(&mut lock(&self.disk));
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn appended_end(&self) -> Option<u64> {
        Some(self.origin.wrapping_add(self.appended))
    }
}

/// The image written straight into the side file a rewrite renames over the
/// database: `at` counts what went in, and a patch seeks back to it.
struct FileImage<'a> {
    w: BufWriter<File>,
    at: u64,
    /// The database's file, for a rewrite's image under the lock: beside
    /// it, `<file>.sorting`, a compact copying a store's records into this
    /// image in turn makes its scratch file (`store::InTurn`), the name made
    /// only then. `None` for a side file's, which asks for itself.
    #[cfg_attr(
        not(all(any(unix, windows), target_pointer_width = "64")),
        allow(dead_code)
    )]
    db: Option<&'a Path>,
}

impl ImageOut for FileImage<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.w.write_all(bytes)?;
        self.at += bytes.len() as u64;
        Ok(())
    }

    fn at(&self) -> u64 {
        self.at
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        // What is buffered has to be in the file before the seek moves off
        // its end.
        self.w.flush()?;
        let f = self.w.get_mut();
        f.seek(SeekFrom::Start(at))?;
        f.write_all(bytes)?;
        f.seek(SeekFrom::End(0))?;
        Ok(())
    }

    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    fn in_turn(&self, file: u64, live: u64) -> Option<crate::store::InTurn> {
        let db = self.db?;
        crate::store::InTurn::at(file, live, || beside(db, "sorting"))
    }
}

impl Drop for FileSink {
    fn drop(&mut self) {
        // Do not let buffered leftovers vanish silently.
        let mut disk = lock(&self.disk);
        let written = disk.write_pending(&self.pending);
        #[cfg(unix)]
        if written.is_ok() {
            self.let_log_go(&mut disk);
        }
        // Everything written is durable, and more than the open found: a
        // mark says so, and the next open checks nothing behind it -- a
        // bulk load synced once at its end left every record claiming the
        // open's point, and each open after checked them all. No fsync of
        // its own: lost, the claims before it stand.
        let durable = self.durable.load(Ordering::Acquire);
        if written.is_ok()
            && disk.failed.is_none()
            && durable == disk.end
            // Never past `NO_MARKS`: a sink no database loaded marks nothing.
            && durable > self.marks_past
        {
            let _ = disk.file.write_all(&crate::engine::synced_mark());
        }
    }
}

impl FileSink {
    /// The file synced and its sync log removed, as a close does, and none
    /// begun after ([`Tail::close`]): the drop's, and a server's before it
    /// exits ([`Sink::close_log`]). Nothing after a storage error, whose
    /// log may hold what the file lacks.
    #[cfg(unix)]
    fn let_log_go(&self, disk: &mut Disk) {
        if disk.failed.is_some() {
            return;
        }
        let Disk {
            tail,
            file,
            end,
            written,
            synced,
            inherited,
            ..
        } = disk;
        if tail.close(file) {
            // That fsync covered every byte written: a durability handed
            // out before the close and run after it finds its bytes synced.
            *synced = *written;
            *inherited = false;
            self.durable.store(*end, Ordering::Release);
        }
    }
}

/// A file mapped read-only into the address space: its pages come in as
/// they are read and can be dropped again by the operating system, which
/// writes nothing back -- they are the file's. `mmap` is declared here
/// rather than taken from a crate, as `signal` is in fennec-server.
///
/// What a mapping covers is never cut or written in place: writes append
/// past the mapped length, a rewrite (`compact`, `checkpoint`) renames a
/// new file over it, so the mapping keeps the old one's pages until it is
/// dropped, and the one cut, a torn tail at the open, takes the bytes past
/// it out of the mapping first ([`FileSink::cut`]) -- a reader's that takes
/// no lock reaches no page it cuts ([`Mapping::reading`]). A compact beside
/// the database patches its side file's head in place, before that file's
/// stores are the database's (`Database::finish_beside`).
///
/// A database's own file is mapped with room past its end (`with_room`),
/// which the appends grow into: the pages a write adds to the file are the
/// mapping's once the write is made, on Linux and on macOS alike, so the
/// records written since the open are taken in where they lie
/// ([`Database::hand_over`]) rather than through a new mapping, whose pages
/// every reader would fault in again -- and the old one's torn down under
/// the write lock.
#[cfg(all(unix, target_pointer_width = "64"))]
pub struct Mapping {
    ptr: *mut u8,
    /// What is mapped: the file's length when it was, and the room.
    reserved: usize,
    /// How much of it the file holds, as far as a reader looks.
    len: std::sync::atomic::AtomicUsize,
    /// The device and inode of the file mapped, noted while the mapping
    /// lives: a file let go of in steps is cut only once none maps it
    /// ([`release`]).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    of: (u64, u64),
    /// A reader's descriptor of the file, kept while the mapping lives
    /// ([`Mapping::reading`]): the open another process's lease counts.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    _open: Option<File>,
}

/// The room a database's file is mapped with past its end: the file's own
/// length, and a gigabyte at the least. It is address space alone, of which
/// a 64-bit process has terabytes, and it is taken again, twice the file's
/// length, only when the file outgrows it.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const ROOM: usize = 1 << 30;

// SAFETY: a `Mapping` owns its pages, which no other value points at, and
// `munmap` lets them go from whichever thread drops it.
#[cfg(all(unix, target_pointer_width = "64"))]
unsafe impl Send for Mapping {}
// SAFETY: through `&Mapping` the pages are only read -- they are mapped
// `PROT_READ` and nothing writes through `ptr` -- and the length a reader
// takes is an atomic (`cover`).
#[cfg(all(unix, target_pointer_width = "64"))]
unsafe impl Sync for Mapping {}

#[cfg(all(unix, target_pointer_width = "64"))]
extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn madvise(addr: *mut u8, len: usize, advice: i32) -> i32;
    fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
}

/// `mmap`'s memory of no file, zeros until written: Linux's and Android's
/// value, illumos' and every BSD's, macOS among them.
#[cfg(all(unix, target_pointer_width = "64"))]
const MAP_ANON: i32 = if cfg!(any(target_os = "linux", target_os = "android")) {
    0x20
} else if cfg!(any(target_os = "illumos", target_os = "solaris")) {
    0x100
} else {
    0x1000
};

/// The largest page a system this maps on has (arm64 Linux's 64 KiB; 16
/// KiB on Apple's, 4 KiB on x86_64): where a mapping's pages may be laid
/// over by others, a multiple of every one.
#[cfg(all(unix, target_pointer_width = "64"))]
const PAGE_MAX: usize = 64 << 10;

/// `madvise`'s "the pages will be needed": the kernel reads them in ahead
/// of the faults. 3 on Linux and on macOS.
#[cfg(all(unix, target_pointer_width = "64"))]
const MADV_WILLNEED: i32 = 3;

/// How much of a file [`touch`] asks for at a time.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const TOUCH_STEP: usize = 16 << 20;

#[cfg(all(test, any(unix, windows), target_pointer_width = "64"))]
thread_local! {
    /// The steps [`touch`] read on this thread: how a test sees a compact
    /// stop reading its side file in.
    static TOUCHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The steps [`touch`] read on this thread so far ([`TOUCHED`]).
#[cfg(all(test, any(unix, windows), target_pointer_width = "64"))]
pub(crate) fn touched() -> usize {
    TOUCHED.with(|t| t.get())
}

/// A step [`touch`] read ([`TOUCHED`]).
#[cfg(all(test, any(unix, windows), target_pointer_width = "64"))]
fn touched_step() {
    TOUCHED.with(|t| t.set(t.get() + 1));
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl Mapping {
    /// The first `len` bytes of `file`. A mapping cannot be empty; a file
    /// always holds at least the magic by then.
    fn of(file: &File, len: usize) -> Result<Mapping> {
        Mapping::reserving(file, len, len)
    }

    /// [`Self::of`], with room past the file's end for what is appended to
    /// it ([`ROOM`]); the file alone where the system will not map that
    /// much -- an address space limit -- and a handover then maps it anew.
    fn with_room(file: &File, len: usize) -> Result<Mapping> {
        Mapping::reserving(file, len, len + len.max(ROOM)).or_else(|_| Mapping::of(file, len))
    }

    /// The first `len` bytes of `file` for a reader that takes no lock
    /// ([`open_read_only`]), and the survey its load takes: mapped up to
    /// where no open to write the file cuts it ([`crate::engine::surveyed`],
    /// found by reading it, never through a mapping), and from the page
    /// holding that point on read into memory of its own -- none of it where
    /// the point is the file's end, as a file with nothing past its image
    /// has it. A server opening the file after a crash cuts its torn tail
    /// while the reader walks it, and a page of a mapping wholly past a
    /// file's end is the process's end to read (`SIGBUS`); bytes read are
    /// the reader's whatever happens to the file after.
    ///
    /// Its descriptor is kept while the mapping lives (Linux and Android):
    /// a server letting go of the file in steps cuts it only once a write
    /// lease says no other open of it stands ([`release`]), and overlayfs,
    /// which maps the file beneath it, counts a mapping whose descriptor
    /// was closed as no open -- the lease granted, this reader was `SIGBUS`
    /// at the first cut. Elsewhere the mapping is counted with or without.
    fn reading(file: &File, len: usize) -> Result<(Mapping, crate::engine::Survey)> {
        use std::os::unix::fs::FileExt;
        let (survey, uncut) = crate::engine::surveyed(&mut |buf, at| file.read_at(buf, at), len)?;
        #[cfg_attr(
            not(any(target_os = "linux", target_os = "android")),
            allow(unused_mut)
        )]
        let mut m = Mapping::of(file, len)?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            m._open = Some(file.try_clone()?);
        }
        // Nothing an open cuts: no page of the mapping ends up past the
        // file's end, the last one's part past it zeros as ever, and the
        // file is mapped whole -- a page rounded down to was up to 64 KiB
        // read into memory for nothing.
        let at = match uncut >= len {
            true => len,
            false => uncut / PAGE_MAX * PAGE_MAX,
        };
        if at >= len {
            return Ok((m, survey));
        }
        const PROT_READ: i32 = 1;
        const PROT_WRITE: i32 = 2;
        const MAP_PRIVATE: i32 = 2;
        const MAP_FIXED: i32 = 0x10;
        let tail = len - at;
        // SAFETY: `at < len = reserved`, a multiple of every page, so the
        // range from `ptr + at` to the mapping's end is pages of `m` alone,
        // which `MAP_FIXED` lays memory of no file over -- nothing has read
        // them, nor holds a pointer into them, `m` being this function's
        // until it returns. A failure is `MAP_FAILED`, checked below, and
        // `m`'s drop unmaps the range whatever lies there.
        let laid = unsafe {
            mmap(
                m.ptr.add(at),
                tail,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_FIXED | MAP_ANON,
                -1,
                0,
            )
        };
        if laid as isize == -1 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: those `tail` bytes from `ptr + at` are the memory just
        // laid there, readable and writable, and this is the one reference
        // to them until the `mprotect` below; they are zeros, so every one
        // is initialized.
        let into = unsafe { std::slice::from_raw_parts_mut(m.ptr.add(at), tail) };
        let mut got = 0;
        while got < tail {
            match file.read_at(&mut into[got..], (at + got) as u64) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        // Read-only, as the rest: nothing writes through a `&Mapping`.
        // SAFETY: the same pages, `into`'s last use above; a failure leaves
        // them writable, which nothing does, and is said.
        if unsafe { mprotect(m.ptr.add(at), tail, PROT_READ) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // A file cut meanwhile ended sooner: covered as far as it was read.
        m.cover(at + got);
        Ok((m, survey))
    }

    fn reserving(file: &File, len: usize, reserved: usize) -> Result<Mapping> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const MAP_SHARED: i32 = 1;
        // SAFETY: no address is asked for, so the system picks one that
        // overlaps nothing of the process's; the descriptor is `file`'s,
        // open across the call (the mapping keeps the file's pages after
        // it, not the descriptor). A failure is `MAP_FAILED`, checked below.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                reserved,
                PROT_READ,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr as isize == -1 {
            return Err(std::io::Error::last_os_error().into());
        }
        // Noted once mapped, so a mapping refused is never noted.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let of = match release::mapping(file) {
            Ok(of) => of,
            Err(e) => {
                // SAFETY: what `mmap` just made, which nothing else holds.
                unsafe { munmap(ptr, reserved) };
                return Err(e.into());
            }
        };
        Ok(Mapping {
            ptr,
            reserved,
            len: std::sync::atomic::AtomicUsize::new(len),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            of,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            _open: None,
        })
    }

    /// Takes the file as `len` bytes long, where the mapping reaches that
    /// far. A reader never looks past what the file holds: a page past its
    /// end is the process's end (`SIGBUS`).
    fn cover(&self, len: usize) -> bool {
        if len > self.reserved {
            return false;
        }
        // Grown under the database's write lock, which is what orders it
        // before the reads of what it covers.
        self.len.store(len, std::sync::atomic::Ordering::Relaxed);
        true
    }
}

/// Brings every page of `m` into memory before anything waits on one: a
/// step of it at a time asked for ahead ([`MADV_WILLNEED`]), then a byte of
/// each of its pages read. Read a fault at a time, the pages came in a few
/// at a time, and on this 8 GB Mac a compact's new 1.2 GB file took 3.0 to
/// 3.3 s at about 400 MB/s -- the writer beside it at 11-15k updates a
/// second, the file's old pages it read pushed out meanwhile, and the new
/// ones gone again by the swap: the 2 s after it ran at 21-39k. Asked for
/// first, the kernel reads a step in large requests: 0.6 to 0.8 s, and
/// 90-150k a second after the swap (`make compact-bench`). `stop` is asked
/// before each step, and once it says so the rest is left to the reads: a
/// compact whose database an image replaced meanwhile read a 600 MB side
/// file in for nothing, 0.3 to 0.4 s.
#[cfg(all(unix, target_pointer_width = "64"))]
pub fn touch(m: &crate::store::Base, stop: &dyn Fn() -> bool) {
    let bytes: &[u8] = (**m).as_ref();
    let mut sum = 0u8;
    // A step starts a whole number of steps into the mapping, which starts
    // on a page: what `madvise` asks of an address.
    for from in (0..bytes.len()).step_by(TOUCH_STEP) {
        if stop() {
            break;
        }
        #[cfg(test)]
        touched_step();
        let to = (from + TOUCH_STEP).min(bytes.len());
        // Advice: a refusal leaves the reads below to fault the pages in.
        // SAFETY: `from` is inside `bytes`, so the pointer is in bounds, and
        // `to - from` bytes from it are `bytes`' own. `MADV_WILLNEED` reads
        // pages ahead and changes no byte of them.
        unsafe {
            madvise(
                bytes.as_ptr().add(from) as *mut u8,
                to - from,
                MADV_WILLNEED,
            )
        };
        for at in (from..to).step_by(4096) {
            // Volatile, or the compiler drops reads whose result is unused.
            // SAFETY: `at < to <= bytes.len()`: a byte of `bytes`, which `m`
            // keeps mapped across the call.
            sum ^= unsafe { std::ptr::read_volatile(bytes.as_ptr().add(at)) };
        }
    }
    std::hint::black_box(sum);
}

/// The first `len` bytes of `file`, mapped to be read: the records a
/// replication feed reads from its database's file where its memory no
/// longer holds them (fennec-http's `FileTail`), in the process that holds
/// the file's `<file>.lock` -- so nothing cuts the file under it but a
/// let-go in steps, which waits for every mapping ([`release`]).
#[cfg(all(unix, target_pointer_width = "64"))]
pub fn map_to_read(file: &File, len: usize) -> Result<Mapping> {
    Mapping::of(file, len)
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl AsRef<[u8]> for Mapping {
    fn as_ref(&self) -> &[u8] {
        let len = self.len.load(std::sync::atomic::Ordering::Relaxed);
        // SAFETY: `ptr` starts a mapping of `reserved` bytes, live until
        // `drop` and so for as long as `&self`, and `len <= reserved`
        // (`cover` takes no more). `len` is never past what the file
        // holds, so no byte of the slice is on a page past its end, which
        // would fault: a mapping is made with the file's length, `cover`
        // grows it only over bytes written (`written_through`), and the one
        // cut, a torn tail at the open, takes the bytes past it out first
        // (`FileSink::cut`). Nor does a byte of it change while the slice
        // lives: appends land past `len`, a rewrite renames a new file over
        // this one (root CLAUDE.md, *A storage error stops writes*), and
        // the one write in place, the counter's head a compact beside the
        // database patches into its side file (`finish_beside`), lands
        // before that file's stores are the database's, on the one thread
        // holding them, no slice of its mapping alive across it. Another
        // process writing the file is what the `<file>.lock` every opener
        // of a file to write holds keeps out (*Single writer*). A reader
        // taking none (`open_read_only`) maps the file only up to where no
        // open to write it cuts it, found by reading it, and reads the rest
        // into memory of its own laid over the mapping (`Mapping::reading`),
        // so a server's open cutting a torn tail under it, during its walk
        // or after, takes no page of the file a slice of it spans
        // (docs/design/conventions.md#unsafe-code).
        unsafe { std::slice::from_raw_parts(self.ptr, len) }
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `reserved` are what `mmap` made, unmapped once,
        // here; a slice of it borrows `self`, so none outlives the drop.
        unsafe { munmap(self.ptr, self.reserved) };
        // After the `munmap`: from here a step may cut the file.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        release::unmapped(self.of);
    }
}

/// The file a rewrite beside the database writes (`compact` on a server):
/// the image with no lock held, and then, under the write lock, the writes
/// made meanwhile, before the sink takes it in place of the database's file
/// ([`Sink::adopt`]). Removed when dropped unless it was adopted.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
pub struct SideFile {
    path: PathBuf,
    out: FileImage<'static>,
    adopted: bool,
    /// Whether a compact copies a store's records into it in turn, past the
    /// page cache ([`Self::copies_in_turn`]).
    in_turn: bool,
    /// On Linux, whether the file is written past the page cache
    /// ([`Self::past_cache`]), and its steps there ([`Steps`]).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    past: bool,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    steps: Steps,
}

/// How much of a file a compact writes past the page cache -- its side file
/// ([`SideFile::past_cache`]), its scratch file ([`Scratch`]) -- is written
/// before its pages go to disk and are let go of, on Linux ([`Steps`]): a
/// sixteenth of `room`, the memory the page cache has (`cache::room`),
/// between 4 and 64 MiB. A written page stays in the cache until it is on
/// disk, and a cgroup cannot reclaim it before: a step dirty and the one
/// before it on its way to disk at most, an eighth of the room -- one file's
/// at a time, the other settled first -- where 64 MiB a file -- the scratch
/// file's last step left dirty as the side file took its first -- held 84
/// MB dirty in a 512 MB container that was then OOM-killed
/// (docs/design/storage.md#a-compacts-pages-on-their-way-to-disk; the rule
/// is src/engine/CLAUDE.md's, a file compacted before it outgrows the page
/// cache). The floor keeps the steps few, 256 a GiB, and each a write the
/// disk takes whole; the ceiling is what a step was before it followed the
/// room, reached from a GiB of it, where a step is synced where it ends.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
pub(crate) fn past_step(room: Option<u64>) -> u64 {
    room.map_or(PAST_STEP_MOST, |r| {
        (r / 16).clamp(PAST_STEP_LEAST, PAST_STEP_MOST)
    })
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const PAST_STEP_LEAST: u64 = 4 << 20;
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const PAST_STEP_MOST: u64 = 64 << 20;

#[cfg(all(unix, target_pointer_width = "64"))]
extern "C" {
    #[cfg(target_vendor = "apple")]
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
}

/// The cached pages of `len` bytes of `file` at `at` let go of -- all of
/// them where `len` is 0 -- but the dirty ones and those on their way to
/// disk, which `POSIX_FADV_DONTNEED` passes over: advice, nothing refused.
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
fn let_go_pages(file: &File, at: u64, len: u64) {
    use std::os::fd::AsRawFd;
    const POSIX_FADV_DONTNEED: i32 = 4;
    // SAFETY: the descriptor is `file`'s, open across the call; the advice
    // is about the file's cached pages, none of ours.
    unsafe { posix_fadvise(file.as_raw_fd(), at as i64, len as i64, POSIX_FADV_DONTNEED) };
}

/// The steps of a file written past the page cache, on Linux and Android
/// ([`past_step`]): its step, the bytes written since the last one ended --
/// fewer than a step -- and, below the ceiling, the last one's fdatasync on
/// a thread of its own while the compact writes the next, waited for as
/// that one ends and its pages then let go of: a step dirty and the one
/// before it on its way to disk at most, an eighth of the room, the disk
/// writing one while the compact fills the next. At the ceiling -- a GiB of
/// room or more, or a room not known -- each step is synced where it ends,
/// as every step was before steps followed the room: a step dirty at most,
/// and on a thread the compact took 4% longer there for a bound its room
/// does not need. The compact's own fdatasync, never `sync_file_range`
/// alone: that puts the pages on the disk and leaves the disk's cache to
/// the next fsync of the volume, the database's own -- whose syncs, every
/// 250 ms beside a compact, then took 53-64 ms at the median against 3-5
/// (docs/design/storage.md#a-compacts-pages-on-their-way-to-disk).
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
struct Steps {
    step: u64,
    since: u64,
    /// The thread of the step on its way (a `pthread_t`) and the copy of
    /// the file's descriptor it syncs, closed once it is joined.
    on: Option<(usize, File)>,
}

#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
extern "C" {
    fn pthread_create(
        thread: *mut usize,
        attr: *const u8,
        start: extern "C" fn(*mut u8) -> *mut u8,
        arg: *mut u8,
    ) -> i32;
    fn pthread_join(thread: usize, out: *mut *mut u8) -> i32;
    fn fdatasync(fd: i32) -> i32;
}

/// A step's thread: the fdatasync of the descriptor it is handed, made
/// again where a signal cut it short ([`sync_failure`]), and the error
/// number it failed with, 0 for none. A thread of the system's
/// (`pthread_create`) running no Rust but this, rather than std's, whose
/// packet, spawn hooks, name and output capture no fdatasync uses: the
/// steps with std's grew the shell's code 3 264 bytes and took its binary
/// a page past its budget, with this one and their functions each kept
/// once 1 280, 1 344 with the call made again
/// (docs/design/storage.md#a-compacts-pages-on-their-way-to-disk).
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
extern "C" fn sync_step(fd: *mut u8) -> *mut u8 {
    loop {
        // SAFETY: `fd` is the number of a descriptor `Steps::step` keeps
        // open in `Steps::on` until this thread is joined; fdatasync takes
        // it by value and touches no memory of ours.
        if unsafe { fdatasync(fd.addr() as i32) } == 0 {
            return std::ptr::null_mut();
        }
        let errno = std::io::Error::last_os_error().raw_os_error();
        if let Some(e) = sync_failure(errno.unwrap_or(0)) {
            return std::ptr::without_provenance_mut(e);
        }
    }
}

/// What a step's thread ends with once its fdatasync failed leaving
/// `errno`: `None` where a signal cut it short, EINTR (4), to call it
/// again, as std's `sync_data` does (`cvt_r`) for a step synced where it
/// ends: a sync over NFS or FUSE is long enough to meet one, and the
/// compact would fail where an inline step goes on. Else the error number,
/// and EIO (5) where it reads 0, never a success.
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
fn sync_failure(errno: i32) -> Option<usize> {
    match errno {
        4 => None,
        e @ 1.. => Some(e as usize),
        _ => Some(5),
    }
}

#[cfg(all(
    test,
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
thread_local! {
    /// The step threads this thread joined ([`joined`]): a test's look at
    /// a file dropped with a step under way.
    static JOINED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Waits for a step's thread to end: its fdatasync's error, if it had one.
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
#[inline(never)]
fn joined(thread: usize) -> std::io::Result<()> {
    #[cfg(test)]
    JOINED.with(|j| j.set(j.get() + 1));
    let mut out = std::ptr::null_mut();
    // SAFETY: `thread` is one `pthread_create` made joinable, joined once:
    // its only holder, `Steps::on`, gives it up to be joined; `out` is
    // written by the call.
    let r = unsafe { pthread_join(thread, &mut out) };
    match (r, out.addr()) {
        (0, 0) => Ok(()),
        (0, e) => Err(std::io::Error::from_raw_os_error(e as i32)),
        (r, _) => Err(std::io::Error::from_raw_os_error(r)),
    }
}

#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
impl Steps {
    /// Steps of `step` bytes, never 0 whatever a caller passes: a write
    /// goes a step at a time.
    fn new(step: u64) -> Steps {
        Steps {
            step: step.max(1),
            since: 0,
            on: None,
        }
    }

    /// How many of `len` bytes the step under way takes.
    fn fits(&self, len: usize) -> usize {
        len.min((self.step - self.since) as usize)
    }

    /// `n` bytes of the step under way written: whether they ended it.
    fn wrote(&mut self, n: usize) -> bool {
        self.since += n as u64;
        let ended = self.since >= self.step;
        if ended {
            self.since = 0;
        }
        ended
    }

    /// The writes from here on end no step: those a sync follows at once,
    /// under the write lock (`SideFile::unstepped`).
    fn stop(&mut self) {
        self.step = u64::MAX;
    }

    /// A step of `file` written: the step before's fdatasync waited for and
    /// its pages let go of, and this one's begun on a thread of its own --
    /// or synced here, at the ceiling or where no thread or descriptor can
    /// be had.
    #[inline(never)]
    fn step(&mut self, file: &File) -> Result<()> {
        self.wait(file)?;
        if self.step < PAST_STEP_MOST {
            if let Ok(own) = file.try_clone() {
                use std::os::fd::AsRawFd;
                let mut thread = 0usize;
                // SAFETY: `thread` is written by the call; a null `attr` is
                // the default, a joinable thread; `sync_step` reads only
                // the descriptor's number, which `own`, kept in `self.on`
                // until the thread is joined (`Self::wait`, the drop),
                // keeps open.
                let made = unsafe {
                    pthread_create(
                        &mut thread,
                        std::ptr::null(),
                        sync_step,
                        std::ptr::without_provenance_mut(own.as_raw_fd() as usize),
                    )
                };
                if made == 0 {
                    self.on = Some((thread, own));
                    return Ok(());
                }
            }
        }
        synced(file)
    }

    /// The step under way, if any, on disk -- its fdatasync's error this
    /// one's -- and what is on disk let go of.
    #[inline(never)]
    fn wait(&mut self, file: &File) -> Result<()> {
        // Its descriptor closed once the thread is joined, as the block ends.
        if let Some((thread, _own)) = self.on.take() {
            joined(thread).map_err(failed)?;
            let_go_pages(file, 0, 0);
        }
        Ok(())
    }

    /// Every page of `file` on disk and let go of, and the next step begun.
    fn settle(&mut self, file: &File) -> Result<()> {
        self.since = 0;
        self.wait(file)?;
        synced(file)
    }
}

/// Every page of `file` on disk, here, and let go of: a step at the
/// ceiling, or the last of a file.
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
#[inline(never)]
fn synced(file: &File) -> Result<()> {
    file.sync_data().map_err(failed)?;
    let_go_pages(file, 0, 0);
    Ok(())
}

/// A step's io error as the crate's, made here alone: the conversion, its
/// `to_string`, inlined at each `?` of the steps' functions took a few
/// hundred bytes of the shell's code, whose budget had no room for them
/// (docs/design/storage.md#a-compacts-pages-on-their-way-to-disk).
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
#[cold]
#[inline(never)]
fn failed(e: std::io::Error) -> crate::error::Error {
    e.into()
}

/// A file dropped with a step's fdatasync under way -- a compact that
/// failed -- waits it out, so no thread of the compact's outlives it.
#[cfg(all(
    unix,
    target_pointer_width = "64",
    any(target_os = "linux", target_os = "android")
))]
impl Drop for Steps {
    // Once, not at each of a compact's ways out past a scratch file.
    #[inline(never)]
    fn drop(&mut self) {
        if let Some((thread, _own)) = self.on.take() {
            let _ = joined(thread);
        }
    }
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
impl SideFile {
    pub fn create(path: &Path) -> Result<SideFile> {
        // One a failed rewrite left, which a view may still map: Windows
        // refuses its truncation (`ERROR_USER_MAPPED_FILE`), not its delete.
        #[cfg(windows)]
        let _ = std::fs::remove_file(path);
        let file = create_private(path)?;
        Ok(SideFile {
            path: path.to_path_buf(),
            out: FileImage {
                w: BufWriter::with_capacity(WRITE_BUF, file),
                at: 0,
                db: None,
            },
            in_turn: false,
            adopted: false,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            past: false,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            steps: Steps::new(PAST_STEP_MOST),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file written, open: what a rename of it by its name is held to
    /// first ([`still_named`]) -- a tenant's import (fennec-http).
    pub fn file(&self) -> &File {
        self.out.w.get_ref()
    }

    /// Has what is written from here on kept out of the page cache, where
    /// the system lets a file ask: a compact whose new file would not fit
    /// in memory beside the old one ([`crate::cache::room`]). Written
    /// through the cache, its pages pushed out the old file's, which every
    /// read and update needs until the swap: a container held to 2 GB
    /// compacting a 1.5 GB file into 1.1 ran its writer at 5 to 6k updates
    /// a second through the compact, 8k with the pages dropped once the
    /// image was written, and 18 to 25k with them dropped as it went.
    /// macOS's `F_NOCACHE`; on Linux its pages put on disk and dropped
    /// (`POSIX_FADV_DONTNEED`) every [`past_step`] of `room`, the memory
    /// the page cache has ([`Steps`]).
    pub fn past_cache(&mut self, room: Option<u64>) {
        // What it took before, through the cache, counts toward no step.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            self.past = true;
            self.steps = Steps::new(past_step(room));
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = room;
        #[cfg(target_vendor = "apple")]
        {
            use std::os::fd::AsRawFd;
            const F_NOCACHE: i32 = 48;
            // Advice: refused, the file is written through the cache.
            // SAFETY: the descriptor is the image's, open across the call;
            // `F_NOCACHE` takes an `int` and touches no memory of ours.
            unsafe { fcntl(self.out.w.get_ref().as_raw_fd(), F_NOCACHE, 1i32) };
        }
    }

    /// Pushes what is written to disk: the image, before the lock is taken
    /// for the rest, so that the fsync under it covers only that.
    pub fn sync(&mut self) -> Result<()> {
        self.out.w.flush()?;
        // Past the cache, the step under way waited for, the rest synced and
        // the pages on disk let go of, which is advice too.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if self.past {
            return self.steps.settle(self.out.w.get_ref());
        }
        self.out.w.get_ref().sync_data()?;
        Ok(())
    }

    /// The writes from here to the next [`Self::sync`] end no step: those
    /// a rewrite beside the database makes under the write lock
    /// (`Database::finish_beside`), which that sync puts on disk at once --
    /// each step past the first would wait for the one before it under the
    /// lock, sixteen fdatasyncs where 64 MiB took one at the 4 MiB floor.
    /// What they leave dirty is the last round's few writes.
    pub fn unstepped(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        self.steps.stop();
    }

    /// The file as written so far, mapped: where the stores of the image
    /// read from once it is the database's file. Appends after it land past
    /// the mapping, as a database's own do.
    pub fn map(&mut self) -> Result<crate::store::Base> {
        self.out.w.flush()?;
        let m = Mapping::of(self.out.w.get_ref(), self.out.at as usize)?;
        Ok(Arc::new(m))
    }

    /// Taken in place of the database's file: not to be removed.
    pub fn adopted(&mut self) {
        self.adopted = true;
    }

    /// Lets a compact copy a store's live records into this file reading
    /// the old one in turn where it is past the page cache
    /// (`store::InTurn`), through a scratch file at `<file>.sorting`: this
    /// one's name, `<file>.beside`, with its last part so named.
    pub fn copies_in_turn(&mut self) {
        self.in_turn = true;
    }

    /// What is written so far, read back through the handle that wrote it:
    /// an image taken for a database held in memory (`--no-mmap`), which
    /// reads its file whole as its open would.
    pub fn read_back(&mut self) -> Result<Vec<u8>> {
        self.out.w.flush()?;
        let f = self.out.w.get_mut();
        let mut bytes = Vec::new();
        f.seek(SeekFrom::Start(0))?;
        f.read_to_end(&mut bytes)?;
        f.seek(SeekFrom::End(0))?;
        Ok(bytes)
    }
}

/// The scratch file a compact past the page cache deals a collection's live
/// records into as it reads the old file in turn, and reads back a bucket
/// at a time (`store::in_turn`). Made beside the database by its open
/// alone, and gone from its name at once: unlinked on a Unix, and on
/// Windows, where an open file keeps its name, opened to be deleted as its
/// last handle closes (`FILE_FLAG_DELETE_ON_CLOSE`), the process's end
/// included -- so a crash leaves nothing beside the file, but on Windows a
/// power cut, and a kill between a Unix's open and its unlink an empty
/// one, whose `.sorting` the writing open removes ([`LEFT_BESIDE`]).
/// Written and read past the page cache as a side file past it is
/// ([`SideFile::past_cache`]): its pages would push out the old file's,
/// which every read needs until the swap.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
pub struct Scratch {
    file: File,
    /// On Linux, its steps ([`Steps`]).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    steps: Steps,
}

#[cfg(test)]
thread_local! {
    /// The scratch files this thread settled ([`Scratch::settle`]).
    static SETTLED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How many scratch files this thread has settled so far: a test's look at
/// a deal's end.
#[cfg(test)]
pub(crate) fn scratch_settled() -> u32 {
    SETTLED.with(|s| s.get())
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
impl Scratch {
    /// Made at `path` where its volume gives this process `need` bytes:
    /// `None`, the records walked by id, where it cannot be made, the volume
    /// cannot be asked or has less room. Made by this open alone (`O_CREAT
    /// | O_EXCL`, `create_new`), following no link (`O_NOFOLLOW` on a
    /// Unix): whatever stands at the name -- a database a user named so,
    /// whose lock `fs::remove_left` keeps it by, held or not, a link, on
    /// Windows another compact's held open -- is left as it is, and so is
    /// the name but where the unlink right after the open fails, an empty
    /// file then that the writing open removes. `create_private`, which a
    /// side file written whole is made by, removes what stands there first.
    /// On Linux, written a `step` at a time ([`past_step`]).
    pub fn create(path: &Path, need: u64, step: u64) -> Option<Scratch> {
        #[cfg(unix)]
        let file = {
            let file = private_beside(OpenOptions::new().read(true).write(true).create_new(true))
                .open(path)
                .ok()?;
            std::fs::remove_file(path).ok()?;
            file
        };
        // Shared with no other open, as the `tempfile` crate makes its
        // unnamed files there: nothing else has a use for it. `CREATE_NEW`
        // fails on a link at the name as on a file.
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
            private(OpenOptions::new().read(true).write(true).create_new(true))
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(path)
                .ok()?
        };
        if free_bytes(&file)? < need {
            return None;
        }
        #[cfg(target_vendor = "apple")]
        {
            use std::os::fd::AsRawFd;
            const F_NOCACHE: i32 = 48;
            // Advice: refused, the file is written through the cache.
            // SAFETY: the descriptor is the scratch file's, open across the
            // call; `F_NOCACHE` takes an `int` and touches no memory of ours.
            unsafe { fcntl(file.as_raw_fd(), F_NOCACHE, 1i32) };
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = step;
        Some(Scratch {
            file,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            steps: Steps::new(step),
        })
    }

    /// `bytes` written at `at`. On Linux, a step at a time, its pages put on
    /// disk and let go of as each ends ([`Steps`]), as a side file past the
    /// cache's are: a written page stays in the cache until it is on disk,
    /// and a record longer than a step, written whole, would leave all of
    /// it dirty.
    pub fn write_at(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let (mut at, mut rest) = (at, bytes);
            while !rest.is_empty() {
                let n = self.steps.fits(rest.len());
                self.put(at, &rest[..n])?;
                (at, rest) = (at + n as u64, &rest[n..]);
                if self.steps.wrote(n) {
                    self.steps.step(&self.file)?;
                }
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            self.put(at, bytes)
        }
    }

    /// What its deal ends with: the step under way waited for, the rest
    /// synced, and every page let go of. Left to the kernel, the last step's
    /// -- up to 64 MiB when a step was that -- stayed dirty while the read
    /// back filled the side file's first step, as `POSIX_FADV_DONTNEED` lets
    /// no dirty page go. Nothing elsewhere:
    /// macOS writes past the cache (`F_NOCACHE`), and Windows asks nothing
    /// of it.
    pub fn settle(&mut self) -> Result<()> {
        #[cfg(test)]
        SETTLED.with(|s| s.set(s.get() + 1));
        #[cfg(any(target_os = "linux", target_os = "android"))]
        self.steps.settle(&self.file)?;
        Ok(())
    }

    /// `bytes` written at `at`, all of them or an error.
    fn put(&self, at: u64, bytes: &[u8]) -> Result<()> {
        #[cfg(unix)]
        std::os::unix::fs::FileExt::write_all_at(&self.file, bytes, at)?;
        #[cfg(windows)]
        {
            let mut done = 0;
            while done < bytes.len() {
                let n = std::os::windows::fs::FileExt::seek_write(
                    &self.file,
                    &bytes[done..],
                    at + done as u64,
                )?;
                if n == 0 {
                    return Err(crate::error::Error::Io(
                        "a compact's scratch file took no byte of a write".into(),
                    ));
                }
                done += n;
            }
        }
        Ok(())
    }

    /// `into.len()` bytes read from `at`, all of them or an error.
    pub fn read_at(&self, at: u64, into: &mut [u8]) -> Result<()> {
        #[cfg(unix)]
        std::os::unix::fs::FileExt::read_exact_at(&self.file, into, at)?;
        #[cfg(windows)]
        {
            let mut done = 0;
            while done < into.len() {
                let n = std::os::windows::fs::FileExt::seek_read(
                    &self.file,
                    &mut into[done..],
                    at + done as u64,
                )?;
                if n == 0 {
                    return Err(crate::error::Error::Io(
                        "a compact's scratch file ended before its bucket".into(),
                    ));
                }
                done += n;
            }
        }
        Ok(())
    }

    /// On Linux, the cached pages of the `len` bytes at `at` let go of --
    /// all of them where `len` is 0 -- once read back; advice, as a side
    /// file's is. Nothing elsewhere: macOS reads past the cache
    /// (`F_NOCACHE`), and Windows asks nothing of it.
    pub fn let_go(&self, at: u64, len: u64) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let_go_pages(&self.file, at, len);
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = (at, len);
    }
}

/// Unlinked as it was made, it goes with its last handle: as large as the
/// collection it dealt, let go of in steps ([`release`]) through a copy of
/// its descriptor, the scratch file's own closed as it drops.
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_pointer_width = "64"
))]
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Ok(copy) = self.file.try_clone() {
            release(copy);
        }
    }
}

/// The bytes the volume `file` is on gives this process: `f_bavail` blocks
/// of `f_frsize` on Linux and Android (`fstatvfs`, whose first eleven
/// fields are eight bytes each on a 64-bit target, glibc's, musl's and
/// bionic's alike), of `f_bsize` on Apple's systems (`fstatfs`, the 64-bit
/// layout: a `u32` block size, an `i32`, then the counts of blocks, free
/// and available, eight bytes each), the units given the caller on Windows
/// (`FILE_FS_FULL_SIZE_INFORMATION`); `None` where it cannot be asked.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
fn free_bytes(file: &File) -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn fstatvfs(fd: i32, buf: *mut [u64; 32]) -> i32;
        }
        // Larger than any `struct statvfs` (112 bytes), 8-aligned as it is.
        let mut b = [0u64; 32];
        // SAFETY: the descriptor is open across the call, and `b` is a
        // writable buffer longer than the struct the call fills; it keeps
        // no pointer.
        let ok = unsafe { fstatvfs(file.as_raw_fd(), &mut b) } == 0;
        ok.then(|| b[4].saturating_mul(b[1]))
    }
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd;
        extern "C" {
            // The 64-bit inode layout: the only one on arm64 and on iOS, by
            // this name on an Intel Mac's.
            #[cfg_attr(
                all(target_os = "macos", target_arch = "x86_64"),
                link_name = "fstatfs$INODE64"
            )]
            fn fstatfs(fd: i32, buf: *mut [u64; 272]) -> i32;
        }
        // Larger than `struct statfs` (2 168 bytes), 8-aligned as it is.
        let mut b = [0u64; 272];
        // SAFETY: the descriptor is open across the call, and `b` is a
        // writable buffer longer than the struct the call fills; it keeps
        // no pointer.
        let ok = unsafe { fstatfs(file.as_raw_fd(), &mut b) } == 0;
        ok.then(|| b[3].saturating_mul(b[0] as u32 as u64))
    }
    #[cfg(windows)]
    {
        windows::free_bytes(file)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    )))]
    {
        let _ = file;
        None
    }
}

#[cfg(test)]
thread_local! {
    /// What [`free_in`] says on this thread, where a test sets it: a
    /// volume as full as the test needs, with no volume filled.
    pub(crate) static FREE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The bytes the volume holding the directory `dir` gives this process
/// ([`free_bytes`]), asked through a handle to the directory opened for the
/// asking alone: what a compact asks before it writes its new file beside
/// the database ([`Sink::free_bytes`]), and `/_metrics` of a server's
/// volume. Never through a sink's own handle, whose lock a durability
/// holds through its fsync, and never the database's file opened again by
/// its name, which on Windows a rename over it would meet. `None` where
/// the directory cannot be opened or the volume does not say.
pub fn free_in(dir: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(free) = FREE.with(|f| f.get()) {
        return Some(free);
    }
    #[cfg(all(unix, target_pointer_width = "64"))]
    {
        free_bytes(&File::open(dir).ok()?)
    }
    #[cfg(all(windows, target_pointer_width = "64"))]
    {
        windows::free_in(dir)
    }
    #[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
    {
        let _ = dir;
        None
    }
}

/// `file` mapped whole, read-only: a database written beside and opened
/// through the handle that wrote it, never by its name -- an archive's end
/// as a consolidating round assembles it (fennec-http's `end_image`),
/// whose documents are then read where they lie rather than read into
/// memory.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
pub fn mapped(file: &File) -> Result<crate::store::Base> {
    let len = file.metadata()?.len() as usize;
    Ok(Arc::new(Mapping::of(file, len)?))
}

/// A side file as a byte stream: what a replica's image arriving off its
/// stream is copied into as it is checked (fennec-http's `take_image`).
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
impl std::io::Write for SideFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        ImageOut::write(self, bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.w.flush()
    }
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
impl ImageOut for SideFile {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        // Past the cache on Linux, a step at a time ([`Steps`]): a bucket a
        // compact copies in turn, 16 MiB, written whole left all of it
        // dirty whatever the step.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if self.past {
            let mut rest = bytes;
            while !rest.is_empty() {
                let n = self.steps.fits(rest.len());
                self.out.write(&rest[..n])?;
                rest = &rest[n..];
                if self.steps.wrote(n) {
                    // The buffer's bytes are the step's too: unflushed, up
                    // to `WRITE_BUF` of them would wait for the next.
                    self.out.w.flush()?;
                    self.steps.step(self.out.w.get_ref())?;
                }
            }
            return Ok(());
        }
        self.out.write(bytes)
    }
    fn at(&self) -> u64 {
        self.out.at()
    }
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        self.out.patch(at, bytes)
    }
    fn in_turn(&self, file: u64, live: u64) -> Option<crate::store::InTurn> {
        match self.in_turn {
            true => crate::store::InTurn::at(file, live, || self.path.with_extension("sorting")),
            false => None,
        }
    }
    /// Past the cache, its last step on disk and let go of before a deal
    /// fills the scratch file's first ([`Self::sync`]).
    fn settle(&mut self) -> Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if self.past {
            return self.sync();
        }
        Ok(())
    }
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
impl Drop for SideFile {
    fn drop(&mut self) {
        if !self.adopted {
            // A failed compact's, as large as the file it would replace:
            // let go of in steps, through a copy of its descriptor -- the
            // handle it was written through closes with it, and the stores
            // built over it may still map it.
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let copy = self.out.w.get_ref().try_clone();
            let _ = std::fs::remove_file(&self.path);
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if let Ok(copy) = copy {
                release(copy);
            }
        }
    }
}

/// Makes a rename or a removal in `path`'s directory durable. The new name
/// is an entry in the directory, and until the directory is synced a power
/// loss can bring back the old one: the file from before a `compact`,
/// without the writes the image had taken in. Public for the files a server
/// keeps beside a database (fennec-http's `.follows`). On Windows the
/// renamed file is flushed and then the directory, NTFS's log written
/// lazily (`windows::sync_dir`); nothing elsewhere.
#[cfg(unix)]
pub fn sync_dir(path: &Path) -> Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    File::open(dir)?.sync_all()?;
    #[cfg(test)]
    DIRS_SYNCED.with(|n| n.set(n.get() + 1));
    Ok(())
}

#[cfg(all(test, unix))]
thread_local! {
    /// The directories [`sync_dir`] synced on this thread.
    static DIRS_SYNCED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What this thread ran to make renames durable: the directories synced,
/// and on Windows the renamed files flushed beside them (`windows::swap`,
/// `windows::sync_dir`) -- a rename's durability, which no process sees
/// of its own, as a test holds it.
#[cfg(all(test, unix))]
pub(crate) fn synced_here() -> (usize, usize) {
    (DIRS_SYNCED.with(|n| n.get()), 0)
}

#[cfg(all(test, windows))]
pub(crate) fn synced_here() -> (usize, usize) {
    windows::flushes_here()
}

#[cfg(windows)]
pub fn sync_dir(path: &Path) -> Result<()> {
    windows::sync_dir(path)?;
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub fn sync_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod release;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use release::{release, release_in, release_steps_on, ReleaseWatch};

/// Closes `file`: on Linux and Android a large unlinked one is let go of in
/// steps ([`release`]), APFS and NTFS issuing no discard as a file goes.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn release(_: File) {}

/// Waits until every file let go of in steps so far is, `within` at most:
/// whether they were. A program about to exit calls it, or the rest of a
/// file goes in one go as the process ends; a server's stop never does
/// (crates/fennec-server/CLAUDE.md, the one shutdown) and leaves it so.
pub fn releases_settled(within: std::time::Duration) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    return release::settled(within);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = within;
        true
    }
}

/// The regular file at `path`, opened to be let go of in steps once its
/// name is gone: through no link, to write, as a step cuts it; `None` for
/// anything else, a file a step would take whole or one on a file system
/// files are not let go of in steps on, and the removal or the rename lets
/// go of it as before.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn to_release(path: &Path) -> Option<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.len() <= release::least() {
        return None;
    }
    // Its file system asked through an open to read first: on overlayfs,
    // off the list, an open to write copies a lower layer's file up whole.
    let looked = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW)
        .open(path)
        .ok()?;
    if !release_steps_on(&looked) {
        return None;
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(NOFOLLOW)
        .open(path)
        .ok()?;
    f.metadata().ok()?.is_file().then_some(f)
}

/// Removes the file at `path`, let go of in steps once nothing holds it
/// ([`release`]): a deleted tenant's, a leftover beside a database.
pub fn remove_in_steps(path: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let held = to_release(path);
    std::fs::remove_file(path)?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(f) = held {
        release(f);
    }
    Ok(())
}

/// Renames `from` over `to`, the file it replaces let go of in steps
/// ([`release`]): a restore's, a backup's or a `.save`'s with `--force`.
pub fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let held = to_release(to);
    std::fs::rename(from, to)?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(f) = held {
        release(f);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
mod swapped;
#[cfg(not(target_arch = "wasm32"))]
pub use swapped::{anything_beside, finish_swap, restore_left_alone};
#[cfg(windows)]
mod windows;
#[cfg(all(windows, target_pointer_width = "64"))]
pub use windows::{assume_room, placeholders, touch, Mapping};
#[cfg(windows)]
pub use windows::{mappable, rename_tried_again, sync_dir_alone, volume, Volume};

/// What wraps a file's sink before the database takes it: a primary's
/// `Tee` (fennec-http) goes around it here, fsyncing what the file already
/// holds before a replica can be sent any of it.
pub type Wrap<'a> = dyn FnOnce(Box<dyn Sink>) -> Result<Box<dyn Sink>> + 'a;

/// Opens a fennecdb file (creating it when missing): mapped where the target
/// maps files, read into memory where it does not. A 1 GB file of 2.3
/// million rows with a hash and an ordered index opened this way holds 188
/// MB rather than 1 095, and its `compact` peaks at 236 MB rather than
/// 2 012.
pub fn open(path: impl AsRef<Path>) -> Result<Database> {
    open_with(path, true, Box::new(Ok))
}

/// [`open`] -- or [`open_in_memory`] when `mapped` is false -- with the
/// file's sink wrapped before the database takes it. The flag reaches
/// every server path (`fennec-server --no-mmap`), replicated files and tenant
/// directories included.
pub fn open_with(path: impl AsRef<Path>, mapped: bool, wrap: Box<Wrap<'_>>) -> Result<Database> {
    open_into(Database::new(), path, mapped, wrap)
}

/// [`open_with`] as a server opens its file: the vectors the open would
/// link into a graph -- the writes after the last checkpoint, every vector
/// of a graph it cannot restore -- are left for a thread beside the queries
/// to link ([`Database::defer_linking`]), and the file opens in the time
/// its documents take to read.
pub fn open_serving(path: impl AsRef<Path>, mapped: bool, wrap: Box<Wrap<'_>>) -> Result<Database> {
    let mut db = Database::new();
    db.defer_linking();
    open_into(db, path, mapped, wrap)
}

fn open_into(
    db: Database,
    path: impl AsRef<Path>,
    mapped: bool,
    wrap: Box<Wrap<'_>>,
) -> Result<Database> {
    #[cfg(all(unix, target_pointer_width = "64"))]
    if mapped {
        return open_mapped_into(db, path, wrap);
    }
    // A volume whose renames another handle refuses, or a share whose read
    // errors a view would make the process's end, opens read into memory.
    #[cfg(all(windows, target_pointer_width = "64"))]
    if mapped && windows::mappable(path.as_ref()) {
        return open_mapped_into(db, path, wrap);
    }
    let _ = mapped;
    open_in_memory_into(db, path, wrap)
}

/// The times beside the file removed where the sink that writes it from
/// here keeps none ([`Sink::keeps_times`]) -- in a build that keeps none
/// at all, a 32-bit or a Windows one, whatever its sink answers --
/// durably, the directory synced where one was there: a writer that keeps
/// none writes into the file with none, and kept, they were what times its
/// writes after a power cut that took the unlink. Their entries name the
/// bytes they were noted after, and a write a kill lost, made again byte
/// for byte by this writer, is those bytes: left, the entry noted for the
/// lost one held once a writer that keeps times next opened the file, and
/// gave what lay at its writes' numbers their times, as it does after a
/// release from before the times, which removes nothing (`times.rs`,
/// *What they cannot settle*). Removed, a reader behind meets no file at
/// all. By their name: a build that keeps none has no `times.rs`.
///
/// Where they cannot be removed -- a writer of the database's group in a
/// directory only their owner may write, a sticky one, a handle on
/// Windows that refuses the delete -- or their removal made durable, the
/// open fails, naming them, before it writes anything: written on, the
/// file came to hold that byte-for-byte write beside them, as after such
/// a release. The operator removes them. None there -- not found, or a
/// name no file can have ([`no_such_name`]) -- nothing is synced: an
/// app's every open would pay a directory's fsync for nothing, and a kill
/// between an open's unlink and its directory's sync is the one window
/// that leaves the removal to the file system.
fn forget_times_unless_kept(sink: &dyn Sink, path: &Path) -> Result<()> {
    // Asked only where the build keeps times: fennec-http's `Tee` answers
    // that it keeps them in every build, and `Sink` has no such question
    // on the browser's target, which this file is built for too.
    #[cfg(all(unix, target_pointer_width = "64"))]
    if sink.keeps_times() {
        return Ok(());
    }
    let _ = sink;
    let times = beside(&resolved(path), "times");
    match std::fs::remove_file(&times) {
        Ok(()) => sync_dir(&times).map_err(|e| {
            crate::error::Error::Io(format!(
                "cannot make the removal of {} durable: {e}",
                times.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || no_such_name(&e) => Ok(()),
        Err(e) => Err(crate::error::Error::Io(format!(
            "cannot remove {}: {e}",
            times.display()
        ))),
    }
}

/// Opens a fennecdb file (creating it when missing) and reads it into memory,
/// records and all; a last record a crash cut short is cut off the file.
/// What a network file system wants, whose read errors a mapping would turn
/// into the process's death, and what has `--max-memory` count the data.
pub fn open_in_memory(path: impl AsRef<Path>) -> Result<Database> {
    open_in_memory_into(Database::new(), path, Box::new(Ok))
}

fn open_in_memory_into(
    mut db: Database,
    path: impl AsRef<Path>,
    wrap: Box<Wrap<'_>>,
) -> Result<Database> {
    let (mut sink, existing, swept) = FileSink::open_sweeping(path)?;
    db.said_swept(swept);
    // A new file is loaded too, as a mapped one is: it holds the magic by
    // now, which the bytes the database counts as its file's must include.
    if existing.len() >= MAGIC.len() {
        let whole = db.load(&existing)?;
        let forked = db.fork_if_unclean();
        if whole < existing.len() {
            let end = sink.cut(whole, db.marks_cut(), forked.as_deref().unwrap_or_default())?;
            db.cut_to(end);
        } else if let Some(record) = &forked {
            db.cut_to(sink.kept(record)?);
        }
    }
    let at = sink.path().to_path_buf();
    let sink = wrap(Box::new(sink))?;
    forget_times_unless_kept(&*sink, &at)?;
    db.set_sink(sink);
    Ok(db)
}

/// [`open_in_memory`], with the documents left in the file: it is mapped
/// rather than read, and a document is decoded from its pages. What the
/// process holds is what is derived from the documents -- the offset index,
/// the hash, ordered and text indexes, the graph -- and the documents
/// written since the open until they are handed over to the file
/// ([`Database::hand_over`]). A rewrite (`checkpoint`, `compact`) writes the
/// new file and the stores are pointed at it, so the old one is let go of.
///
/// This is what [`open`] does where the target maps files, which is every
/// one fennecdb serves from.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
pub fn open_mapped(path: impl AsRef<Path>) -> Result<Database> {
    open_mapped_into(Database::new(), path, Box::new(Ok))
}

#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
fn open_mapped_into(
    mut db: Database,
    path: impl AsRef<Path>,
    wrap: Box<Wrap<'_>>,
) -> Result<Database> {
    let (mut file, path, swept) = FileSink::create(path)?;
    db.said_swept(swept);
    let len = file.seek(SeekFrom::End(0))? as usize;
    let mapping = Arc::new(Mapping::with_room(&file, len)?);
    let mut sink = FileSink::over(file, path);
    sink.mapping = Some(mapping.clone());
    // A new file is loaded this way too -- it holds the magic by now -- so
    // the database is a mapped one from the start, and its first rewrite
    // points the stores at the file it wrote. Left out, a new file, a new
    // tenant and a replica taking its first image kept everything in
    // memory until the process restarted.
    // Windows cuts no file a view maps (`ERROR_USER_MAPPED_FILE`): the
    // database and its views go, the file is cut, and it opens again, as
    // this one was set up -- which the load forgets.
    #[cfg(windows)]
    let deferred = db.defer_links;
    let whole = db.load_mapped(mapping)?;
    // The open after Windows's cut finds the fork the cut kept, which is
    // this open's (`windows::cut_and_open`).
    #[cfg(windows)]
    let forked = match windows::cutting() {
        true => None,
        false => db.fork_if_unclean(),
    };
    #[cfg(not(windows))]
    let forked = db.fork_if_unclean();
    #[cfg(windows)]
    if whole < len {
        return windows::cut_and_open(db, deferred, sink, whole, forked, wrap);
    }
    if whole < len {
        // The pages past the cut stay mapped, past what the mapping covers
        // ([`FileSink::cut`]): no record points there.
        let end = sink.cut(whole, db.marks_cut(), forked.as_deref().unwrap_or_default())?;
        db.cut_to(end);
    } else if let Some(record) = &forked {
        db.cut_to(sink.kept(record)?);
    }
    let at = sink.path().to_path_buf();
    let sink = wrap(Box::new(sink))?;
    forget_times_unless_kept(&*sink, &at)?;
    db.set_sink(sink);
    Ok(db)
}

/// Opens a file to read it, and leaves it as it is: nothing is created,
/// cut, synced or written, and every write is refused. What a tool that
/// only looks -- `fennec types` -- opens a file a server may be writing
/// with: from outside, a record the server is in the middle of appending
/// looks torn, and cutting it there destroyed that write, and the file with
/// it once the server's next append landed past the cut.
///
/// Nor is the sync log beside it written back ([`crate::synclog`]): that
/// is a write. While the process that keeps the log runs, or after it
/// ended on its own, the file holds those writes already; after the machine
/// went down, they are in the log until the file is opened to be written,
/// and the file is read into memory with them put back
/// ([`read_with_sync_log`]) -- read as it was, the last durable writes were
/// damage their sums refused. A raw copy of the file taken then, before a
/// server or the library opens it again, may lack them.
pub fn open_read_only(path: impl AsRef<Path>) -> Result<Database> {
    let read = |bytes: &[u8]| -> Result<Database> {
        let mut db = Database::new();
        db.load(bytes)?;
        db.set_sink(Box::new(ReadOnly));
        Ok(db)
    };
    if let Some(bytes) = read_with_sync_log(path.as_ref())? {
        return read(&bytes);
    }
    // Where a server would not map the file, neither does a reader: a
    // share's read error would end it, and on FAT32 its view refuses the
    // server's rename.
    #[cfg(all(windows, target_pointer_width = "64"))]
    if !windows::mappable(path.as_ref()) {
        return read(&std::fs::read(path)?);
    }
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    return read_looked(looked(&File::open(path)?)?);
    #[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
    read(&std::fs::read(path)?)
}

/// The first of a read-only open's two steps: the file looked at -- on a
/// Unix surveyed by reading and mapped no further than an open to write it
/// could cut ([`Mapping::reading`]), the rest read into memory. On Windows
/// it is mapped at its length, and the reader's view refuses a cut
/// (`ERROR_USER_MAPPED_FILE`): a server's open after a crash fails by name
/// until the reader is gone. A test cuts the file between the two.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
fn looked(file: &File) -> Result<Looked> {
    let len = file.metadata()?.len() as usize;
    if len < MAGIC.len() {
        return Err(crate::error::Error::Corrupt(
            "invalid fennecdb signature".into(),
        ));
    }
    #[cfg(unix)]
    let (mapping, survey) = Mapping::reading(file, len)?;
    #[cfg(unix)]
    return Ok((Arc::new(mapping), Some(survey)));
    #[cfg(windows)]
    Ok((Arc::new(Mapping::of(file, len)?), None))
}

/// What [`looked`] made: the mapping, and on a Unix the survey the load
/// takes in the place of a walk of the mapping.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
type Looked = (Arc<Mapping>, Option<crate::engine::Survey>);

/// The second: the database read off what [`looked`] mapped, which it
/// covers no further than the records it took -- a torn tail past them is
/// nothing a slice of it hands out.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
fn read_looked((mapping, survey): Looked) -> Result<Database> {
    let mut db = Database::new();
    #[cfg_attr(not(unix), allow(unused_variables))]
    let whole = match survey {
        Some(s) => db.load_surveyed(mapping.clone(), s)?,
        None => db.load_mapped(mapping.clone())?,
    };
    #[cfg(unix)]
    mapping.cover(whole);
    db.set_sink(Box::new(ReadOnly));
    Ok(db)
}

/// The file at `path` with what the sync log beside it holds and the file
/// lost put back, writing neither, where a log names it and puts anything
/// back: what a tool that only looks -- [`open_read_only`], `fennec verify`
/// -- reads after the machine went down. `None` otherwise: the file is to
/// be read as it is.
pub fn read_with_sync_log(path: impl AsRef<Path>) -> Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    {
        let path = resolved(path.as_ref());
        let file = File::open(&path)?;
        Ok(crate::synclog::applied(
            &file,
            &crate::synclog::path_for(&path),
        )?)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

/// The sink of a database [`open_read_only`] opened.
struct ReadOnly;

impl Sink for ReadOnly {
    fn append(&mut self, _bytes: &[u8]) -> Result<()> {
        Err(crate::error::Error::ReadOnly(
            "the file was opened to be read".into(),
        ))
    }
    fn rewrite(&mut self, _bytes: &[u8]) -> Result<()> {
        self.append(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sink every write appends through stays main's 88 bytes, a block
    /// in musl's 96-byte class (a release's allocator: `n + 4` bytes or
    /// more). With `origin` beside an `Option` for `marks_past` it was 96,
    /// in the 112-byte class, and a primary under `--sync 250` wrote 3-5%
    /// fewer rows than main's with no write doing more; packed, as main's
    /// (docs/design/replication.md, *What it costs*). Unix's: Windows's
    /// paths are a word larger, and its allocator is not musl's.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn the_file_sink_keeps_mains_size() {
        let size = std::mem::size_of::<FileSink>();
        assert!(
            size <= 88,
            "the file's sink is {size} bytes, past main's 88"
        );
    }

    /// An open to write whose sink keeps no times removes those beside the
    /// file, in every build, one that keeps none at all among them (a
    /// 32-bit one, Windows's), where they went by `times.rs`'s own name
    /// for them and so stayed: the writes this open makes go into the file
    /// with no time, and one of them made byte for byte in the place of a
    /// write a kill lost is the bytes that write's entry was noted after.
    /// In such a build a sink that says it keeps them keeps none either,
    /// as fennec-http's `Tee` says in every build, and they go as well;
    /// where the build keeps times, that sink's are left to it. An open
    /// that only reads leaves them.
    #[test]
    fn an_open_whose_sink_keeps_no_times_removes_them() {
        struct Keeping(Box<dyn Sink>);
        impl Sink for Keeping {
            fn append(&mut self, bytes: &[u8]) -> Result<()> {
                self.0.append(bytes)
            }
            fn rewrite(&mut self, bytes: &[u8]) -> Result<()> {
                self.0.rewrite(bytes)
            }
            fn keeps_times(&self) -> bool {
                true
            }
        }
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-times-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A file of its own for each open, and times beside it as a writer
        // before left them. No name removed is made again: on Windows a
        // removed file can keep its name until its last handle is closed,
        // a scanner's too, and making it again is refused till then.
        let left = |name: String| {
            let path = dir.join(name);
            drop(open(&path).unwrap());
            let times = beside(&path, "times");
            std::fs::write(&times, b"a writer's before this one").unwrap();
            (path, times)
        };
        let (path, times) = left("read.fennec".into());
        drop(open_read_only(&path).unwrap());
        assert!(times.exists(), "an open to read removed the times");
        for mapped in [true, false] {
            let (path, times) = left(format!("none-{mapped}.fennec"));
            drop(open_with(&path, mapped, Box::new(Ok)).unwrap());
            assert!(
                !times.exists(),
                "an open keeping no times left them, mapped {mapped}"
            );
            let (path, times) = left(format!("says-{mapped}.fennec"));
            let keeping = |s| Ok(Box::new(Keeping(s)) as Box<dyn Sink>);
            drop(open_with(&path, mapped, Box::new(keeping)).unwrap());
            assert_eq!(
                times.exists(),
                cfg!(all(unix, target_pointer_width = "64")),
                "an open whose sink says it keeps times, mapped {mapped}: left only where \
                 the build keeps any"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An open to write that keeps no times and cannot remove them -- here
    /// in a directory it may not write, as a writer of the database's
    /// group meets one only its owner may -- fails, naming them, before it
    /// writes anything: gone on, a write it made byte for byte in the
    /// place of one a kill lost was what the lost write's entry was noted
    /// after, and a later server gave it that write's time. Removing them
    /// is the operator's. Skipped where the directory refuses no write, as
    /// to root.
    #[cfg(unix)]
    #[test]
    fn an_open_that_keeps_no_times_and_cannot_remove_them_fails() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("fennecdb-fs-times-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        drop(open(&path).unwrap());
        let times = beside(&path, "times");
        std::fs::write(&times, b"a writer's before this one").unwrap();
        let mode = |m: u32| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        if std::fs::write(dir.join("probe"), b"").is_ok() {
            mode(0o755).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!(
                "an_open_that_keeps_no_times_and_cannot_remove_them_fails: skipped, the \
                 directory refuses no write here (root)"
            );
            return;
        }
        let before = std::fs::read(&path).unwrap();
        for mapped in [true, false] {
            let refused = match open_with(&path, mapped, Box::new(Ok)) {
                Ok(_) => panic!("an open that could not remove the times went on, mapped {mapped}"),
                Err(e) => e.to_string(),
            };
            assert!(
                refused.contains(&format!("cannot remove {}", times.display())),
                "{refused}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before, "the file written");
            assert!(times.exists());
        }
        mode(0o755).unwrap();
        drop(open_with(&path, true, Box::new(Ok)).unwrap());
        assert!(!times.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An open to write that keeps no times, whose unlink of them its
    /// directory's sync cannot make durable -- here a directory it may
    /// write but not read, which no descriptor opens -- fails, naming
    /// them, before it writes anything: gone on, a power cut could undo
    /// the unlink, and a write this open made byte for byte in the place
    /// of one a kill lost was what the lost write's entry was noted
    /// after. Skipped where the directory opens all the same, as to root.
    #[cfg(unix)]
    #[test]
    fn an_open_that_keeps_no_times_and_cannot_make_their_removal_durable_fails() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("fennecdb-fs-times-unsynced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        drop(open(&path).unwrap());
        let times = beside(&path, "times");
        let mode = |m: u32| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m));
        mode(0o300).unwrap();
        if File::open(&dir).is_ok() {
            mode(0o755).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!(
                "an_open_that_keeps_no_times_and_cannot_make_their_removal_durable_fails: \
                 skipped, the directory opens here (root)"
            );
            return;
        }
        let before = std::fs::read(&path).unwrap();
        for mapped in [true, false] {
            std::fs::write(&times, b"a writer's before this one").unwrap();
            let refused = match open_with(&path, mapped, Box::new(Ok)) {
                Ok(_) => panic!("an open whose removal was not durable went on, mapped {mapped}"),
                Err(e) => e.to_string(),
            };
            assert!(
                refused.contains(&format!(
                    "cannot make the removal of {} durable",
                    times.display()
                )),
                "{refused}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before, "the file written");
        }
        mode(0o755).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A record appended in parts -- a replica's, its claim made this
    /// file's -- is never split by a durability, which a syncer runs after
    /// the database's lock is let go, beside the next append: every point
    /// it stores as durable is where a record ends. Appended a part at a
    /// time, one that ran between them stored a point inside the record,
    /// which every record after it claimed; a power cut that then took its
    /// trailer alone refused the open where it cuts. Large records too,
    /// written past the buffer under the disk's lock.
    #[test]
    fn a_record_in_parts_is_never_split_by_a_sync() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("parts.fennec");
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let durable = sink.durable().unwrap();
        let (disk, pending) = (Arc::clone(&sink.disk), Arc::clone(&sink.pending));
        let mut ends = vec![lock(&disk).end];
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let syncer = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut seen = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    lock(&disk).sync(&pending, u64::MAX, false).unwrap();
                    seen.push(durable.load(Ordering::Acquire));
                }
                seen
            })
        };
        let big = vec![7u8; WRITE_BUF];
        let trailer = [9u8; 5];
        for i in 0..20_000 {
            let body = match i % 500 {
                0 => &big[..],
                k => &big[..100 + k],
            };
            sink.record_parts(0, &[], &[body, &trailer]).unwrap();
            ends.push(ends[ends.len() - 1] + (body.len() + trailer.len()) as u64);
        }
        stop.store(true, Ordering::Release);
        let seen = syncer.join().unwrap();
        assert!(!seen.is_empty());
        for d in seen {
            assert!(
                ends.binary_search(&d).is_ok(),
                "a sync stored {d} as durable, inside a record"
            );
        }
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A torn tail cut at the open (`open_mapped_into`) is cut out of the
    /// mapping too. Left covered, a slice of the mapping held pages wholly
    /// past the file's new end, which are the process's end to read
    /// (`SIGBUS`), and the first appends after the cut landed in its bytes
    /// in place, under every slice a reader took: what `Mapping::as_ref`
    /// says never happens. The cut's mark goes past what it covers, and the
    /// appends after the mark.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_cut_takes_the_bytes_past_it_out_of_the_mapping() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cut.fennec");
        // Pages past the cut whatever the system's page: 4 KB, 16 KB, 64 KB.
        let len = 3 << 16;
        std::fs::write(&path, vec![7u8; len]).unwrap();
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let mapping = Arc::new(Mapping::with_room(&lock(&sink.disk).file, len).unwrap());
        sink.mapping = Some(mapping.clone());
        let mark = crate::engine::synced_mark();
        assert_eq!(sink.cut(100, true, &[]).unwrap(), 100 + mark.len() as u64);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 108);
        assert_eq!(std::fs::read(&path).unwrap()[100..], mark[..]);
        assert_eq!((*mapping).as_ref().len(), 100);
        // Every page of what it covers read: one past the file's end would
        // end this process.
        touch(&(mapping.clone() as crate::store::Base), &|| false);
        sink.append(&[1, 2, 3]).unwrap();
        sink.sync().unwrap();
        assert_eq!((*mapping).as_ref(), &[7u8; 100][..]);
        assert_eq!(std::fs::read(&path).unwrap()[108..], [1, 2, 3]);
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Where a sink says its appends end (`Sink::appended_end`) is where
    /// they end, once an open cut a torn tail -- marked or not -- and once
    /// another file took the place, a rewrite under the lock or an image
    /// adopted, a record handed over among the appends too: `origin` is
    /// set anew at each. Every time kept beside the file is bound to that
    /// place and the 8 bytes before it (`times::Mark`, fennec-http's
    /// `Tee::mark`), taken before the bytes are written, so the file holds
    /// the mark once they are. Left at the length the open found, each
    /// entry of that open names a place the file holds other bytes at, or
    /// none, and times nothing: a primary killed in the middle of an
    /// append and killed again sends every replica behind it an image,
    /// what the times are kept to spare it, and says nothing.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_sink_says_where_its_appends_end_after_a_cut_and_a_file_put_in_its_place() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // `record` appended, or handed over, and a mark taken as a `Tee`
        // takes one, its bytes not yet in the file: written, the file ends
        // at the mark, in its 8 bytes.
        let noted = |sink: &mut FileSink, record: &[u8], handed: bool, after: &str| {
            match handed {
                true => sink.append_deferred([&[0u8; 3][..], record].concat(), 3),
                false => sink.append(record),
            }
            .unwrap();
            let mark = crate::times::Mark {
                end: sink.appended_end().unwrap(),
                tail: u64::from_le_bytes(record[record.len() - 8..].try_into().unwrap()),
            };
            sink.sync().unwrap();
            let file = std::fs::read(sink.path()).unwrap();
            assert!(
                mark.held_by(&file) && mark.end == file.len() as u64,
                "after {after} the sink said its appends end at {}, and the file ends at {}: \
                 no time noted there is the file's",
                mark.end,
                file.len()
            );
        };
        for marked in [false, true] {
            let path = dir.join(format!("end-{marked}.fennec"));
            // Whole records, then a torn one: 23 bytes, not a mark's 8,
            // which a marked cut would put the end back at.
            std::fs::write(&path, [&[7u8; 300][..], &[9u8; 23]].concat()).unwrap();
            let (mut sink, _) = FileSink::open(&path).unwrap();
            sink.cut(300, marked, &[]).unwrap();
            noted(&mut sink, b"after the cut", false, "a cut");
            noted(&mut sink, b"handed over", true, "a record handed over");
            // An image no longer than what was appended, some of it still
            // pending, which the image holds: the place wraps.
            sink.append(b"pending, in the image").unwrap();
            sink.rewrite_with(&mut |out| out.write(&[5u8; 17])).unwrap();
            noted(&mut sink, b"after the rewrite", false, "a rewrite");
            let side = sink.side().unwrap();
            let image = create_private(&side).unwrap();
            (&image).write_all(&[6u8; 1234]).unwrap();
            image.sync_all().unwrap();
            sink.append(b"pending, in the image").unwrap();
            sink.adopt(&side, &image).unwrap();
            noted(&mut sink, b"after the image", false, "an image adopted");
            drop(sink);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every image is told of before its rename (`Sink::on_swap`): whole at
    /// the place named, the file before still the database's -- a rewrite's,
    /// one adopted, and each a database makes, under its lock and beside it.
    /// What names the file by its inode, a tenant's identity, names both
    /// then, and a kill on either side of the rename loses nothing.
    #[cfg(unix)]
    #[test]
    fn a_sink_tells_of_each_image_before_it_renames_it_in() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-told-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("told.fennec");
        let ino = |p: &Path| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).unwrap());
        // The file at the database's name and the image, as each was told.
        let told: Arc<Mutex<Vec<(u64, u64)>>> = Arc::default();
        let telling = || {
            let (told, path) = (Arc::clone(&told), path.clone());
            Box::new(move |side: &Path| lock(&told).push((ino(&path), ino(side))))
        };
        let swapped = |before: u64, by: &str| {
            let now = ino(&path);
            assert_eq!(std::mem::take(&mut *lock(&told)), [(before, now)], "{by}");
            now
        };
        let (mut sink, _) = FileSink::open(&path).unwrap();
        sink.on_swap(telling());
        let mut at = ino(&path);
        sink.append(b"one").unwrap();
        assert!(lock(&told).is_empty(), "an append renames nothing");
        sink.rewrite_with(&mut |out| out.write(&[5u8; 17])).unwrap();
        at = swapped(at, "a rewrite");
        let side = sink.image_side().unwrap();
        let image = create_private(&side).unwrap();
        (&image).write_all(&[6u8; 34]).unwrap();
        image.sync_all().unwrap();
        sink.adopt(&side, &image).unwrap();
        swapped(at, "an image adopted");
        drop(sink);

        std::fs::remove_file(&path).unwrap();
        let wrap = |mut sink: Box<dyn Sink>| {
            sink.on_swap(telling());
            Ok(sink)
        };
        let mut db = open_with(&path, true, Box::new(wrap)).unwrap();
        db.fork(7).unwrap();
        db.sync().unwrap();
        at = ino(&path);
        db.checkpoint().unwrap();
        at = swapped(at, "a checkpoint");
        let compact = crate::query::Statement::Compact(None);
        db.execute(&compact).unwrap();
        at = swapped(at, "a compact");
        let db = std::sync::RwLock::new(db);
        Database::maintain(&db, &compact).unwrap().unwrap();
        swapped(at, "a compact beside");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A touch asks its stop before each step, and once told reads no
    /// step more: a compact whose database an image replaced leaves its
    /// side file's pages there. On both platforms' touch, Windows's asking
    /// `PrefetchVirtualMemory`.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_touch_asks_its_stop_before_each_step() {
        let base: crate::store::Base = Arc::new(vec![1u8; 3 * TOUCH_STEP]);
        for (stop_at, asked, read) in [(usize::MAX, 3, 3), (1, 1, 0), (2, 2, 1)] {
            let looks = std::cell::Cell::new(0);
            let before = touched();
            touch(&base, &|| {
                looks.set(looks.get() + 1);
                looks.get() >= stop_at
            });
            assert_eq!(looks.get(), asked, "told at look {stop_at}");
            assert_eq!(
                touched() - before,
                read,
                "steps read, told at look {stop_at}"
            );
        }
    }

    /// What a power cut leaves of a file at every step of an open's cut
    /// ([`FileSink::cut`]), built from the steps the cutting open took:
    /// each write and length after the last fsync lost or kept -- a write
    /// whole, the length it grew the file to alone, or split at every
    /// byte, the bytes before the split landed and those after not, or the
    /// other way: each write torn from either end, as SQLite allows a
    /// sector to be, no sector taken to land whole -- and, while no fsync
    /// of the cut has run, bytes the earlier process never synced lost
    /// besides. Every such
    /// file, opened by every way a file opens, reads as the cutting open
    /// read it, cutting nothing it kept, and every way that writes leaves
    /// it as the cut does; but between the zero and the mark's kind byte,
    /// where it may be refused too, and in the cases left there, below.
    /// Each of the cut's three writes, four where it forks, is stopped in
    /// -- lost, torn at each byte from either end, whole -- and the open
    /// after it held so.
    ///
    /// The files: one torn as v0.2.0's `torn-wide` is -- the records
    /// claiming the last fsync go with the tail, and a synced row the disk
    /// flipped a bit of lies below the point they name, read unchecked --
    /// and one whose rows after the last fsync are kept, its last torn long
    /// and short: the earlier process's pages, durable only by the cut's
    /// own fsync. The torn record's bytes from its ninth as written, as
    /// `83 01 ff ff 7f` (a head whose length runs past the end), and as a
    /// record whole by its sum claiming its own start at its ninth byte
    /// and at its tenth -- a client's text can be one -- and one claiming
    /// nothing, that head after it. One ending in a block that spilled and
    /// never landed, its spill claiming the fsync past a flipped row. One
    /// whose torn record, a row of no text, is 13 bytes, shorter than the
    /// 19 the cut writes, and the one record after it the only one claiming
    /// past a flipped row. Each of those with a flipped row is cut again by
    /// an open that forks the history, its id fixed (`OPEN_FORK_ID`), as a
    /// primary's open of a file that did not stop clean does. And one
    /// ending in a close's mark, unsynced, then a torn record: the cut the
    /// length's. Where in a sector each is cut
    /// is nothing to the cut, which makes the same writes wherever it
    /// falls.
    ///
    /// The cases left, held to the window between the zero and the mark's
    /// kind byte (`window_case`): the walk stops at the zero, the kept
    /// records' claims alone say how far the file was durable, and the
    /// flipped row below the cutting open's point is judged across what
    /// follows the zero, cut with the synced rows after it where the
    /// judgment reaches no record claiming past it. Every record claiming
    /// past the row, one in each file built, has its head under the bytes
    /// the cut writes, 19 and the fork's record -- the dead spill, under
    /// the zero; the record after the torn record of 13 bytes, under the
    /// others -- or the crafted record claiming nothing sends the judgment
    /// to the head past the end before the records that claim past the
    /// row. The fork's record is not a case: whole, it has the head past
    /// the end after it, which the judgment takes for no head, and the
    /// look goes on past both.
    ///
    /// On 57f77b58 -- the mark alone in one write, and the cut after a
    /// close's mark before any fsync -- 679 opens of 52 files failed: the
    /// record whole at the torn record's ninth byte read as a write after
    /// the mark, inside a sector too; the mark torn across a sector's end
    /// cutting the flipped and the synced rows (`83 01 ff ff 7f`, the dead
    /// spill, the crafted record) or refusing the open; and the length cut
    /// after a close's mark kept with the mark lost, the flipped row and
    /// the four after it cut. Over the one write a cut inside a sector made
    /// until every marked cut took three, 395 opens of 8 files failed: a
    /// client's text crafted into the torn record read as a write (55), the
    /// flipped row and the synced rows after it cut (280), the open refused
    /// (60). With the fork's record in the mark's second write and the
    /// head past the end checked, 295 opens of 4 of the 7 files cut
    /// forking failed, `torn-wide`'s own among them, with no crafted text:
    /// the record found past the zero, claiming nothing, and that head
    /// after it, read as a torn tail, cut the flipped row and the synced
    /// rows after it.
    ///
    /// Forking, an open after the mark's kind byte reads the fork and the
    /// file, which did not stop clean, forks again: those files are held
    /// to the rows each open reads and where it cuts, not to the bytes it
    /// leaves.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_cut_a_power_cut_stops_at_any_step_opens_as_the_cutting_open_read_it() {
        crate::engine::NO_OPEN_FORK.with(|n| n.set(true));
        /// The end of the name of a file whose cutting open forks.
        const FORKING: &str = ", the history forked in the cut";
        use crate::query::{Expr, Statement};
        use crate::schema::{Field, Schema};
        use crate::value::{DataType, Value};
        use std::ops::Range;
        /// Where each record of `file` starts and ends, by its head.
        fn heads(file: &[u8]) -> Vec<(usize, usize)> {
            let varint = |p: &mut usize| {
                let (mut v, mut shift) = (0usize, 0);
                loop {
                    let b = file[*p];
                    *p += 1;
                    v |= usize::from(b & 0x7f) << shift;
                    if b < 0x80 {
                        return v;
                    }
                    shift += 7;
                }
            };
            let (mut out, mut at) = (Vec::new(), MAGIC.len());
            while at < file.len() {
                let mut p = at + 1;
                varint(&mut p);
                let len = varint(&mut p);
                out.push((at, p + len));
                at = p + len;
            }
            out
        }
        /// What a power cut left of a step.
        #[derive(Clone, Copy, Debug)]
        enum Left {
            Nothing,
            All,
            /// The length a write grew the file to, its bytes the disk's
            /// zeros.
            Length,
            /// A write's bytes before the split, the file grown to the
            /// write's end or not.
            Front(usize, bool),
            /// Its bytes from the split on.
            Back(usize),
        }
        /// What a power cut may leave of `step` over a file of `len` bytes:
        /// a write split at every byte, inside a sector as across one's end
        /// -- no sector is taken to land whole.
        fn lefts(step: &CutStep, len: usize) -> Vec<Left> {
            let CutStep::Write(at, b) = step else {
                return vec![Left::Nothing, Left::All];
            };
            let (at, end) = (*at as usize, *at as usize + b.len());
            let grows = end > len;
            let mut out = vec![Left::Nothing, Left::All];
            if grows {
                out.push(Left::Length);
            }
            for k in 1..b.len() {
                if grows {
                    out.push(Left::Front(k, true));
                }
                if at + k <= len {
                    out.push(Left::Front(k, false));
                }
                out.push(Left::Back(k));
            }
            out
        }
        /// `step` as a power cut left it; whether any of it.
        fn kept(file: &mut Vec<u8>, step: &CutStep, left: Left) -> bool {
            let (at, b) = match (step, left) {
                (CutStep::Sync, _) | (_, Left::Nothing) => return false,
                (CutStep::SetLen(n), _) => {
                    file.resize(*n as usize, 0);
                    return true;
                }
                (CutStep::Write(at, b), _) => (*at as usize, b),
            };
            let end = at + b.len();
            if !matches!(left, Left::Front(_, false)) && file.len() < end {
                file.resize(end, 0);
            }
            match left {
                Left::All => file[at..end].copy_from_slice(b),
                Left::Front(k, _) => file[at..at + k].copy_from_slice(&b[..k]),
                Left::Back(k) => file[at + k..end].copy_from_slice(&b[k..]),
                _ => {}
            }
            true
        }
        /// Every file a power cut after each of `steps` may leave of
        /// `torn`, each once, but those holding nothing of the cut: the
        /// earlier crash's own, `lost` -- bytes no fsync covered -- zeros.
        /// Each with what it holds, and the write no fsync covered yet that
        /// the power cut stopped in, by its place among `steps`.
        type Stopped = (String, Vec<u8>, Option<usize>);
        fn stopped(torn: &[u8], lost: &Range<usize>, steps: &[CutStep]) -> Vec<Stopped> {
            let mut out: Vec<Stopped> = Vec::new();
            for k in 0..=steps.len() {
                let done = &steps[..k];
                let synced = done.iter().rposition(|s| *s == CutStep::Sync);
                let (on_disk, after) = done.split_at(synced.map_or(0, |i| i + 1));
                for lose in [false, true] {
                    if lose && synced.is_some() {
                        continue;
                    }
                    let mut base = torn.to_vec();
                    if lose {
                        base[lost.clone()].fill(0);
                    }
                    for s in on_disk {
                        kept(&mut base, s, Left::All);
                    }
                    let choices: Vec<Vec<Left>> =
                        after.iter().map(|s| lefts(s, base.len())).collect();
                    for pick in 0..choices.iter().map(Vec::len).product::<usize>() {
                        let (mut file, mut p, mut said, mut any) =
                            (base.clone(), pick, Vec::new(), !on_disk.is_empty());
                        for (s, c) in after.iter().zip(&choices) {
                            let left = c[p % c.len()];
                            p /= c.len();
                            any |= kept(&mut file, s, left);
                            said.push(match s {
                                CutStep::Write(at, b) => format!("{left:?} of {} at {at}", b.len()),
                                CutStep::SetLen(n) => format!("{left:?} of the length {n}"),
                                CutStep::Sync => "an fsync".to_string(),
                            });
                        }
                        if (lose && !any) || out.iter().any(|(_, f, _)| *f == file) {
                            continue;
                        }
                        let stopped_in = after
                            .iter()
                            .rposition(|s| matches!(s, CutStep::Write(..)))
                            .map(|i| k - after.len() + i);
                        let what = format!(
                            "after {k} of {} steps, of the unsynced {}{}",
                            steps.len(),
                            match said.is_empty() {
                                true => "none".to_string(),
                                false => said.join(" and "),
                            },
                            if lose {
                                ", a page no fsync covered lost"
                            } else {
                                ""
                            }
                        );
                        out.push((what, file, stopped_in));
                    }
                }
            }
            out
        }
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stopped.fennec");
        let mark = crate::engine::synced_mark();
        let written_mark = [&mark[..], &crate::engine::CUT_SHORT[..]].concat();
        let put = |a: &str| Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a.to_string())))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        };
        // The file once each step ran -- a row put, or `None` an fsync --
        // written, and `close`d after an fsync or not. With `spilled`, a
        // block putting that row after them, spilled into the file and
        // never landed: a crash in the middle of it.
        let written = |steps: &[Option<String>], close: bool, spilled: Option<&str>| {
            let _ = std::fs::remove_file(&path);
            let mut db = open(&path).unwrap();
            let schema = Schema::new("t", vec![Field::new("a", DataType::Text)]).unwrap();
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .unwrap();
            for step in steps {
                match step {
                    None => db.sync().unwrap(),
                    Some(a) => {
                        db.execute(&put(a)).unwrap();
                    }
                }
            }
            if let Some(a) = spilled {
                db.set_spill(64);
                db.begin().unwrap();
                db.execute(&put(a)).unwrap();
            }
            db.write_out().unwrap();
            if close {
                db.sync().unwrap();
                drop(db);
            }
            std::fs::read(&path).unwrap()
        };
        let texts = |db: &Database| -> Vec<(u64, String)> {
            let c = db.collection("t").unwrap();
            let mut ids: Vec<u64> = c.store.iter_ids().collect();
            ids.sort_unstable();
            ids.into_iter()
                .map(|id| match c.store.read(&c.schema, id) {
                    Ok(Some(doc)) => match doc.fields.iter().find(|(f, _)| f == "a") {
                        Some((_, Value::Text(a))) => (id, a.clone()),
                        other => (id, format!("{other:?}")),
                    },
                    other => (id, format!("{other:?}")),
                })
                .collect()
        };
        let opened = |path: &Path, way: &str| match way {
            "mapped" => open(path),
            "in-memory" => open_in_memory(path),
            "serving" => open_serving(path, true, Box::new(Ok)),
            "serving in memory" => open_serving(path, false, Box::new(Ok)),
            _ => open_read_only(path),
        };
        let find = |file: &[u8], what: &str| {
            let what = what.as_bytes();
            file.windows(what.len()).position(|w| w == what).unwrap()
        };
        let row = |s: &str| Some(s.to_string());
        let first = || row("first");
        let torn_wide = || {
            let mut steps = vec![first(), None, row("the row a disk flipped a bit of")];
            // More than a page: the claims after the next fsync, rounded
            // down a page from their records, name a point past the row
            // before it.
            steps.extend([
                row(&"a synced row after it ".repeat(240)),
                None,
                row("the row a power cut lost a page of, and more of it"),
            ]);
            steps.extend((0..20).map(|n| row(&format!("after the fsync, {n}"))));
            let mut bad = written(&steps, false, None);
            let flipped = find(&bad, "the row a disk flipped") + 15;
            let lost = find(&bad, "the row a power cut lost") + 25;
            bad[flipped] ^= 0x20;
            bad[lost] ^= 0x20;
            let at = find(&bad, "after the fsync, 5");
            (bad, at..at + 18)
        };
        let unsynced = |tail: Option<usize>| {
            let mut steps = vec![first(), None];
            steps.extend((0..3).map(|n| row(&format!("a row no fsync covered, {n} ").repeat(60))));
            steps.push(row("a short row, 1"));
            steps.push(row(&"the row a crash tore ".repeat(20)));
            let good = written(&steps, false, None);
            let last = *heads(&good).last().unwrap();
            let tail = tail.unwrap_or((last.1 - last.0) / 2);
            // 1 200 bytes of the second row no fsync covered.
            let at = find(&good, "a row no fsync covered, 1");
            (good[..last.0 + tail].to_vec(), at + 100..at + 1300)
        };
        // The bytes of the record of `file` holding `text`, that text's
        // first six `FAKED!` and its claim `claim` -- 1 its own start, 0
        // none -- summed again: whole wherever it is put.
        let faked = |file: &[u8], text: &str, claim: u8| {
            let at = find(file, text);
            let (start, end) = heads(file)
                .into_iter()
                .find(|&(s, e)| s <= at && at < e)
                .unwrap();
            let mut r = file[start..end].to_vec();
            assert_eq!(r[0] & 0x60, 0, "a claim one byte wide");
            r[at - start..at - start + 6].copy_from_slice(b"FAKED!");
            let n = r.len();
            r[n - 5] = claim;
            let mut buf = [&MAGIC[..], &r[..]].concat();
            assert!(crate::engine::resum(&mut buf, MAGIC.len()));
            buf[MAGIC.len()..].to_vec()
        };
        let past = [0x83u8, 0x01, 0xff, 0xff, 0x7f];
        // Rows, an fsync, a block that spilled into the file and never
        // landed: its spill claims the fsync, past the row the disk flipped
        // a bit of, which the rows the cut keeps do not.
        let spilled = || {
            let mut steps = vec![first(), None, row("the row a disk flipped a bit of")];
            steps.extend((0..3).map(|n| row(&format!("a row the fsync covered, {n}"))));
            steps.push(None);
            let block = "a row of a block that never landed ".repeat(4);
            let mut bad = written(&steps, false, Some(&block));
            let flipped = find(&bad, "the row a disk flipped") + 15;
            bad[flipped] ^= 0x20;
            let at = find(&bad, "a row of a block");
            (bad, at..at + 4)
        };
        // Rows, an fsync and two rows after it, the first of no text --
        // its record shorter than the 19 bytes the cut writes -- torn, and
        // the second the only record claiming the fsync, past the row the
        // disk flipped a bit of: the cut's other 18 bytes write over its
        // head.
        let short_torn = || {
            let mut steps = vec![first(), None, row("the row a disk flipped a bit of")];
            // More than a page, as in `torn_wide`.
            steps.extend([
                row(&"a synced row after it ".repeat(240)),
                None,
                row(""),
                row("w"),
            ]);
            let mut bad = written(&steps, false, None);
            let flipped = find(&bad, "the row a disk flipped") + 15;
            bad[flipped] ^= 0x20;
            let all = heads(&bad);
            let (torn, after) = (all[all.len() - 2], all[all.len() - 1]);
            assert!(
                torn.1 - torn.0 < written_mark.len(),
                "a torn record of {} bytes, not under the cut's {}",
                torn.1 - torn.0,
                written_mark.len()
            );
            // Its sum.
            bad[torn.1 - 1] ^= 0x20;
            (bad, torn.0..after.1)
        };
        // A file built, its bytes no fsync covered, and where its open cuts
        // it.
        let cutting = |(file, lost): (Vec<u8>, Range<usize>)| {
            std::fs::write(&path, &file).unwrap();
            let db = open_read_only(&path).unwrap();
            let whole = db.cut_on_open().expect("nothing to cut").at as usize;
            drop(db);
            (file, lost, whole)
        };
        let mut files: Vec<(String, Vec<u8>, Range<usize>)> = Vec::new();
        let (wide, lost, whole) = cutting(torn_wide());
        let torn_end = heads(&wide).into_iter().find(|h| h.0 == whole).unwrap().1;
        let (long, long_lost, long_whole) = cutting(unsynced(None));
        let whole1 = faked(&wide, "after the fsync, 1", 1);
        let none1 = [&faked(&wide, "after the fsync, 1", 0)[..], &past[..]].concat();
        let long1 = faked(&long, "a short row, 1", 1);
        let long0 = [&faked(&long, "a short row, 1", 0)[..], &past[..]].concat();
        let inner: [(&str, usize, &[u8], &[u8]); 5] = [
            ("as written", 0, &[], &[]),
            ("83 01 ff ff 7f from its 9th byte", 8, &past, &past),
            ("a whole record from its 9th byte", 8, &whole1, &long1),
            ("a whole record from its 10th byte", 9, &whole1, &long1),
            (
                "a whole record of no claim from its 10th byte, 83 01 ff ff 7f after it",
                9,
                &none1,
                &long0,
            ),
        ];
        for (how, at, in_wide, in_long) in inner {
            let mut f = wide.clone();
            assert!(
                whole + at + in_wide.len() <= torn_end,
                "{how}: past the torn record"
            );
            f[whole + at..whole + at + in_wide.len()].copy_from_slice(in_wide);
            files.push((format!("torn-wide, its torn record {how}"), f, lost.clone()));
            let mut f = long.clone();
            assert!(
                long_whole + at + in_long.len() <= f.len(),
                "{how}: past the file"
            );
            f[long_whole + at..long_whole + at + in_long.len()].copy_from_slice(in_long);
            let name = format!("kept unsynced, torn long, its torn record {how}");
            files.push((name, f, long_lost.clone()));
        }
        let (short, lost) = unsynced(Some(3));
        files.push(("kept unsynced, torn short".into(), short, lost));
        let (dead, lost) = spilled();
        files.push(("a dead spill".into(), dead, lost));
        let (short, lost) = short_torn();
        let name = "a torn record shorter than the cut writes, then one record";
        files.push((name.into(), short, lost));
        // A close's mark, unsynced, then a record a later process appended,
        // torn: the first half of the last row's again.
        {
            let mut steps = vec![first(), None, row("the row a disk flipped a bit of")];
            steps.extend((0..4).map(|n| row(&format!("a row the close synced, {n}"))));
            let mut bad = written(&steps, true, None);
            assert!(bad.ends_with(&mark), "the close left no mark");
            let flipped = find(&bad, "the row a disk flipped") + 15;
            bad[flipped] ^= 0x20;
            let all = heads(&bad);
            let (last, whole) = (all[all.len() - 2], bad.len());
            let half = bad[last.0..(last.0 + last.1) / 2].to_vec();
            bad.extend_from_slice(&half);
            let lost = whole - mark.len()..whole;
            files.push(("a close's mark, unsynced, then torn".into(), bad, lost));
        }
        // Each file with a row the disk flipped below the cutting open's
        // point again, the open forking the history in its cut, as an open
        // of a primary's file that did not stop clean does.
        let forked: Vec<_> = files
            .iter()
            .filter(|(name, ..)| {
                name.starts_with("torn-wide")
                    || name.starts_with("a dead spill")
                    || name.starts_with("a torn record shorter")
            })
            .map(|(name, f, lost)| (format!("{name}{FORKING}"), f.clone(), lost.clone()))
            .collect();
        files.extend(forked);
        /// Whether `name` is one of the cases left between the zero and the
        /// mark's kind byte (above), where the flipped row is cut with the
        /// synced rows after it: every record claiming past the row has its
        /// head under the 19 bytes the cut writes -- a dead spill, under
        /// the zero; the record after a torn record shorter than those
        /// bytes, under the other 18 -- or the torn record's own bytes are
        /// a record whole by its sum claiming nothing, found before the
        /// cut's bytes reach it, and a head past the end after it, where
        /// the judgment stops short of the records claiming past the row (a
        /// client's text can be so made).
        fn window_case(name: &str) -> bool {
            name.contains("of no claim")
                || name.starts_with("a dead spill")
                || name.starts_with("a torn record shorter")
        }
        let ways = ["mapped", "in-memory", "serving", "serving in memory"];
        // The open that cuts `torn`, every way an open writes a file, then
        // every file a power cut during its cut may leave, opened every way:
        // the failures, the refusals, and where it cut by which steps.
        let check = |n: usize, name: &str, torn: &[u8], lost: &Range<usize>| {
            let fork = name.ends_with(FORKING);
            crate::engine::NO_OPEN_FORK.with(|n| n.set(!fork));
            crate::engine::OPEN_FORK_ID.with(|f| f.set(fork.then_some(0x5eed_f04c)));
            let path = dir.join(format!("stopped-{n}.fennec"));
            let mut cutting = None;
            for way in ways {
                std::fs::write(&path, torn).unwrap();
                CUT_STEPS.with(|s| s.borrow_mut().clear());
                let db = opened(&path, way).unwrap_or_else(|e| panic!("{name}, {way}: {e}"));
                let read = (
                    texts(&db),
                    db.cut_on_open().expect("the open cut nothing").at as usize,
                    CUT_STEPS.with(|s| std::mem::take(&mut *s.borrow_mut())),
                );
                drop(db);
                match &cutting {
                    None => cutting = Some(read),
                    Some(first) => assert!(*first == read, "{name}, {way}: another cut"),
                }
            }
            let (want, whole, steps) = cutting.unwrap();
            match name {
                n if n.starts_with("torn-wide") || n.starts_with("a torn record shorter") => {
                    assert!(
                        want[1].1.contains("Flipped") && want.len() == 3,
                        "{name}: the flipped row read unchecked: {want:?}"
                    )
                }
                n if n.starts_with("a close's") => assert!(
                    want[1].1.contains("Flipped") && want.len() == 6,
                    "{name}: the flipped row read unchecked: {want:?}"
                ),
                n if n.starts_with("a dead spill") => assert!(
                    want[1].1.contains("Flipped") && want.len() == 5,
                    "{name}: the flipped row read unchecked: {want:?}"
                ),
                _ => assert_eq!(want.len(), 5, "{name}"),
            }
            // The file the cut leaves uninterrupted.
            let mut left = torn.to_vec();
            for s in &steps {
                kept(&mut left, s, Left::All);
            }
            let open = window_case(name);
            let (mut fails, mut refused, mut left_open) = (Vec::new(), Vec::new(), Vec::new());
            let files = stopped(torn, lost, &steps);
            let mut stops = vec![0usize; steps.len()];
            for (what, file, stopped_in) in &files {
                if let Some(w) = stopped_in {
                    stops[*w] += 1;
                }
                let mid = file.get(whole) == Some(&0) && torn[whole] != 0;
                let mut bad = Vec::new();
                for &way in ways.iter().chain(&["read-only"]) {
                    let at = format!("{name}, {what}, {way}");
                    std::fs::write(&path, file).unwrap();
                    let db = match opened(&path, way) {
                        Ok(db) => db,
                        Err(crate::error::Error::Corrupt(e)) if mid => {
                            refused.push(format!("{at}: {e}"));
                            continue;
                        }
                        Err(e) => {
                            bad.push(format!("{at}: refused: {e}"));
                            continue;
                        }
                    };
                    if texts(&db) != want {
                        bad.push(format!("{at}: read {:?}", texts(&db)));
                    }
                    if let Some(c) = db.cut_on_open().filter(|c| c.at < whole as u64) {
                        bad.push(format!("{at}: cut what the cut kept: {c:?}"));
                    }
                    drop(db);
                    let now = std::fs::read(&path).unwrap();
                    if way == "read-only" {
                        assert!(now == *file, "{at}: the look wrote");
                        continue;
                    }
                    // Forked, an open after the mark's kind byte reads the
                    // fork and cuts the head past the end after it, and the
                    // file, which did not stop clean, forks again: held to
                    // the rows it reads alone.
                    if now != left && !fork {
                        bad.push(format!(
                            "{at}: left {} bytes, not {}",
                            now.len(),
                            left.len()
                        ));
                    }
                    let db = opened(&path, "read-only").unwrap();
                    if db.cut_on_open().is_some() || texts(&db) != want {
                        bad.push(format!("{at}, then read-only: {:?}", db.cut_on_open()));
                    }
                }
                match mid && open {
                    true => left_open.extend(bad),
                    false => fails.extend(bad),
                }
            }
            let _ = std::fs::remove_file(&path);
            (fails, refused, left_open, files.len(), whole, steps, stops)
        };
        // Each file on a thread of its own, eight at a time: every open
        // that cuts fsyncs up to six times.
        let mut done = Vec::new();
        std::thread::scope(|s| {
            for (k, chunk) in files.chunks(8).enumerate() {
                let running: Vec<_> = chunk
                    .iter()
                    .enumerate()
                    .map(|(i, (name, torn, lost))| {
                        let check = &check;
                        s.spawn(move || (name.clone(), check(k * 8 + i, name, torn, lost)))
                    })
                    .collect();
                done.extend(running.into_iter().map(|h| h.join().unwrap()));
            }
        });
        let (mut fails, mut refused, mut left_open, mut states) =
            (Vec::new(), Vec::new(), Vec::new(), 0);
        for (_, (f, r, o, n, ..)) in &done {
            fails.extend(f.iter().cloned());
            refused.extend(r.iter().cloned());
            left_open.extend(o.iter().cloned());
            states += n;
        }
        assert!(fails.is_empty(), "{}:\n{}", fails.len(), fails.join("\n"));
        // Each case the window leaves is one: a state in it is read
        // otherwise than the cutting open read the file.
        for (name, (_, _, o, ..)) in &done {
            if window_case(name) && !name.starts_with("kept") {
                assert!(
                    !o.is_empty(),
                    "{name}: the window read it as the cutting open did"
                );
            }
        }
        eprintln!(
            "{} files, {states} states, each opened 5 ways; refused between the zero and \
             the mark's kind byte ({}):\n{}\nnot as the cutting open read them there, the \
             cases left ({}):\n{}",
            files.len(),
            refused.len(),
            refused.join("\n"),
            left_open.len(),
            left_open.join("\n")
        );
        // The order each cut took: the file synced; a zero over the torn
        // record's kind, the rest of the mark and the head past the end,
        // then the mark's kind byte, each synced, wherever the cut is in a
        // sector; the cut synced. Forking, the head past the end on its own
        // after the zero, then the rest of the mark and the fork's record.
        // And each of the writes stopped in by a power cut, the open after
        // it held above.
        let (mut stopped_in, mut stopped_forking) = ([0usize; 3], [0usize; 4]);
        for (name, (_, _, _, _, whole, steps, stops)) in done {
            let (at, sync) = (whole as u64, CutStep::Sync);
            let order = if name.starts_with("a close's") {
                vec![sync.clone(), CutStep::SetLen(at), sync]
            } else if name.ends_with(FORKING) {
                let rest = match &steps[5] {
                    CutStep::Write(_, b) => b.clone(),
                    other => panic!("{name}: {other:?}, not the mark's rest"),
                };
                let record = &rest[mark.len() - 1..];
                assert_eq!(
                    record[0] & 0x1f,
                    crate::history::RECORD,
                    "{name}: no history after the mark"
                );
                let end = at + (mark.len() + record.len()) as u64;
                vec![
                    sync.clone(),
                    CutStep::Write(at, vec![0]),
                    sync.clone(),
                    CutStep::Write(end, crate::engine::CUT_SHORT.to_vec()),
                    sync.clone(),
                    CutStep::Write(at + 1, [&mark[1..], record].concat()),
                    sync.clone(),
                    CutStep::Write(at, mark[..1].to_vec()),
                    sync.clone(),
                    CutStep::SetLen(end),
                    sync,
                ]
            } else {
                vec![
                    sync.clone(),
                    CutStep::Write(at, vec![0]),
                    sync.clone(),
                    CutStep::Write(at + 1, written_mark[1..].to_vec()),
                    sync.clone(),
                    CutStep::Write(at, written_mark[..1].to_vec()),
                    sync.clone(),
                    CutStep::SetLen(at + mark.len() as u64),
                    sync,
                ]
            };
            assert_eq!(steps, order, "{name}");
            let writes = steps.iter().enumerate();
            let writes: Vec<usize> = writes
                .filter(|(_, s)| matches!(s, CutStep::Write(..)))
                .map(|(i, _)| i)
                .collect();
            for (n, &w) in writes.iter().enumerate() {
                assert!(
                    stops[w] > 0,
                    "{name}: no power cut stopped in the cut's write {} of {}",
                    n + 1,
                    writes.len()
                );
                match name.ends_with(FORKING) {
                    true => stopped_forking[n] += stops[w],
                    false => stopped_in[n] += stops[w],
                }
            }
        }
        eprintln!(
            "power cuts stopped in the zero's write {}, the rest's {}, the mark's kind \
             byte's {}; forking, in the zero's {}, the head past the end's {}, the rest's \
             {}, the mark's kind byte's {}",
            stopped_in[0],
            stopped_in[1],
            stopped_in[2],
            stopped_forking[0],
            stopped_forking[1],
            stopped_forking[2],
            stopped_forking[3]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reader that takes no lock (`open_read_only`) over a file a crash
    /// left a torn record at the end of is covered to the records its open
    /// took: a server opening the file then cuts the tail under it, and no
    /// slice the reader takes after reaches past the file's new end. Before,
    /// it kept the length the file had at its open: after the cut its slice
    /// was 131 139 bytes over a file of 40, the pages past the end a read of
    /// which ends the process (`SIGBUS`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_reader_is_covered_to_the_records_its_open_took() {
        use crate::query::{Expr, Statement};
        use crate::schema::{Field, Schema};
        use crate::value::{DataType, Value};
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-reader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("reader.fennec");
        let put = |a: String| Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a)))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        };
        {
            let mut db = open(&path).unwrap();
            let schema = Schema::new("t", vec![Field::new("a", DataType::Text)]).unwrap();
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .unwrap();
            db.execute(&put("one".into())).unwrap();
            // Pages past the cut whatever the system's page: 4 KB, 16 KB, 64 KB.
            db.execute(&put("x".repeat(3 << 16))).unwrap();
            db.sync().unwrap();
        }
        // The last record torn: the crash came in the middle of its append.
        let torn = std::fs::metadata(&path).unwrap().len() - (1 << 16);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(torn).unwrap();
        drop(f);
        let reader = open_read_only(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            torn,
            "the reader cut"
        );
        // A server's open after the crash, under the reader: the file cut,
        // and its close's mark after the cut (`FileSink::cut`), the history
        // the open forked after the mark.
        let db = open(&path).unwrap();
        let cut = db.cut_on_open().expect("the open cut nothing").at;
        let forked = db.history().record();
        drop(db);
        let mark = crate::engine::synced_mark();
        let file = std::fs::read(&path).unwrap();
        assert!(
            file[cut as usize..].starts_with(&[&mark[..], &forked[..]].concat()),
            "the cut unmarked"
        );
        assert!(cut < torn, "the open cut nothing: {cut} of {torn}");
        let t = reader.collection("t").unwrap();
        let base = t
            .store
            .mapped_base()
            .expect("the reader's records are mapped");
        assert_eq!((**base).as_ref().len() as u64, cut);
        // Every page of what it covers read: one past the file's end would
        // end this process.
        touch(base, &|| false);
        assert_eq!(t.stats().documents, 1);
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reader that takes no lock (`open_read_only`) stopped between its
    /// look at the file and its walk of it, a server's open cutting the
    /// torn tail in between: what it walks past the point no open cuts it
    /// read into memory at its look, so no page it reads is past the file's
    /// end, and it reads the whole records. Mapped at its length, as the
    /// reader was before, its walk summed the torn record's pages past the
    /// cut and the process ended (`SIGBUS`).
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_reader_that_looked_before_a_cut_walks_what_it_read() {
        use crate::query::{Expr, Statement};
        use crate::schema::{Field, Schema};
        use crate::value::{DataType, Value};
        use std::os::unix::fs::FileExt;
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-looked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("looked.fennec");
        let put = |a: String| Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a)))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        };
        let synced = {
            let mut db = open(&path).unwrap();
            let schema = Schema::new("t", vec![Field::new("a", DataType::Text)]).unwrap();
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .unwrap();
            // Pages before the point no open cuts, whatever the system's
            // page, so that the reader maps some of the file.
            db.execute(&put("y".repeat(3 << 16))).unwrap();
            db.sync().unwrap();
            db.execute(&put("one".into())).unwrap();
            db.sync().unwrap();
            db.execute(&put("x".repeat(3 << 16))).unwrap();
            db.sync().unwrap();
            std::fs::metadata(&path).unwrap().len()
        };
        // As a crash leaves it: no close's mark, and the last record's last
        // 64 KiB zeros, its length on the disk before its bytes.
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(synced - (1 << 16)).unwrap();
        f.set_len(synced).unwrap();
        drop(f);
        let _ = std::fs::remove_file(crate::synclog::path_for(&path));

        let file = File::open(&path).unwrap();
        let (_, floor) =
            crate::engine::surveyed(&mut |b, at| file.read_at(b, at), synced as usize).unwrap();
        assert!(floor >= PAGE_MAX, "the reader maps nothing: {floor}");
        let looked = looked(&file).unwrap();
        // A server's open after the crash, under the reader: the file cut,
        // and its close's mark after the cut (`FileSink::cut`).
        drop(open(&path).unwrap());
        let mark = crate::engine::synced_mark().len();
        let cut = std::fs::metadata(&path).unwrap().len() as usize - mark;
        assert!(
            cut < synced as usize,
            "the open cut nothing: {cut} of {synced}"
        );
        assert!(floor <= cut, "{floor} mapped past the cut at {cut}");
        let reader = read_looked(looked).unwrap();
        let t = reader.collection("t").unwrap();
        let base = t
            .store
            .mapped_base()
            .expect("the reader's records are mapped");
        // Every page of what it covers read: one past the file's end would
        // end this process.
        touch(base, &|| false);
        assert!((**base).as_ref().len() <= cut);
        let mut texts: Vec<String> = t
            .store
            .iter_ids()
            .map(
                |id| match t.store.read(&t.schema, id).unwrap().unwrap().get("a") {
                    Some(Value::Text(a)) => a.chars().take(3).collect(),
                    other => panic!("{other:?}"),
                },
            )
            .collect();
        texts.sort();
        assert_eq!(texts, ["one", "yyy"]);
        drop(reader);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A durability finds its bytes on disk when a later one got there
    /// first, and runs no fsync of its own; what it wrote is the file's
    /// tail, in the order it was appended, rewrite or not.
    #[test]
    fn durabilities_share_an_fsync_and_keep_the_order() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("share.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();

        sink.append(b"one ").unwrap();
        let first = sink.flush().unwrap().unwrap();
        sink.append(b"two ").unwrap();
        let second = sink.flush().unwrap().unwrap();
        // The later one writes both and fsyncs once; the earlier one then
        // has nothing left to do.
        second().unwrap();
        first().unwrap();
        assert_eq!(lock(&sink.disk).fsyncs, 1);

        sink.append(b"three").unwrap();
        sink.sync().unwrap();
        assert_eq!(lock(&sink.disk).fsyncs, 2);
        let on_disk = std::fs::read(&path).unwrap();
        assert!(on_disk.ends_with(b"one two three"), "{on_disk:?}");

        // A rewrite replaces the file with an image that already holds
        // everything appended: what was pending is not written after it.
        sink.append(b" lost").unwrap();
        let before = sink.flush().unwrap().unwrap();
        sink.rewrite(b"IMAGE").unwrap();
        before().unwrap();
        sink.append(b" after").unwrap();
        sink.sync().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"IMAGE after");

        drop(sink);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// What an earlier process left in the file -- in the page cache alone,
    /// had it crashed -- a durability fsyncs, once, though it covers nothing
    /// appended: a replayed `Idempotency-Key` after a restart answers a
    /// write that process landed. A close's sync leaves it, as it did.
    #[test]
    fn a_durability_covers_what_an_earlier_process_left() {
        let dir =
            std::env::temp_dir().join(format!("fennecdb-fs-inherited-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("left.fennec");
        let (mut earlier, _) = FileSink::open(&path).unwrap();
        earlier.append(b"landed").unwrap();
        earlier.write_out().unwrap();
        drop(earlier);

        let (mut sink, held) = FileSink::open(&path).unwrap();
        assert!(held.ends_with(b"landed"), "{held:?}");
        sink.sync().unwrap();
        assert_eq!(lock(&sink.disk).fsyncs, 0, "a close's sync fsynced");
        sink.flush().unwrap().unwrap()().unwrap();
        assert_eq!(
            lock(&sink.disk).fsyncs,
            1,
            "the inherited bytes went unsynced"
        );
        sink.flush().unwrap().unwrap()().unwrap();
        assert_eq!(
            lock(&sink.disk).fsyncs,
            1,
            "inherited bytes are fsynced once"
        );
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A server's run as its file says it (`Database::stopped_clean`): a
    /// new file and one a server's stop closed (`Database::close_log`, the
    /// process exiting with the database held) open stopped clean; a run's
    /// note (`Database::note_run`) is on disk before any write of the run,
    /// by the file's own fsync and with no sync log begun (kept here as
    /// Linux keeps one), so a power loss that takes every write after it
    /// -- the file cut back to the note -- opens not stopped clean, as a
    /// write after the note a crash left does. Without the note the cut
    /// file ended with the last stop's mark, and a server kept a history
    /// whose changes its streams were sent past. An image with nothing after
    /// it stopped clean, and a run's checkpoint writes the note after its
    /// image, so a cut back to it is not one.
    #[cfg(unix)]
    #[test]
    fn a_run_stops_clean_only_by_its_close() {
        use crate::query::{Expr, Statement};
        use crate::value::Value;
        let dir = std::env::temp_dir().join(format!(
            "fennecdb-fs-run-{}-{:?}",
            std::process::id(),
            std::time::Instant::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("run.fennec");
        let put = |a: &str| Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a.into())))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        };
        let len = || std::fs::metadata(&path).unwrap().len();
        // A server's stop: synced, marked, and the process gone.
        let stop = |mut db: crate::engine::Database| {
            db.close_log();
            std::mem::forget(db);
        };
        let db = open(&path).unwrap();
        assert!(db.stopped_clean(), "a new file holds nothing to lose");
        stop(db);
        let mut db = open(&path).unwrap();
        let schema = crate::schema::Schema::new(
            "t",
            vec![crate::schema::Field::new("a", crate::value::DataType::Text)],
        )
        .unwrap();
        db.execute(&Statement::CreateCollection {
            schema,
            if_not_exists: false,
        })
        .unwrap();
        db.execute(&put("one")).unwrap();
        stop(db);
        assert!(
            std::fs::read(&path)
                .unwrap()
                .ends_with(&crate::engine::synced_mark()),
            "a server's stop leaves no close's mark"
        );

        keep_sync_log(true);
        let mut db = open(&path).unwrap();
        keep_sync_log(false);
        assert!(db.stopped_clean(), "a server's stop read as unclean");
        let fsyncs = || FSYNCS_HERE.with(|n| n.get());
        let before = fsyncs();
        db.note_run().unwrap();
        assert_eq!(fsyncs(), before + 1, "the run's note is not on disk");
        let log = crate::synclog::path_for(&resolved(&path));
        assert!(!log.exists(), "the run's note began a sync log");
        let noted = len();
        db.execute(&put("two")).unwrap();
        db.write_out().unwrap();
        // Killed: the write after the note in the file, no drop.
        std::mem::forget(db);
        assert!(len() > noted);
        let db = open_read_only(&path).unwrap();
        assert!(!db.stopped_clean(), "a write after the run's note");
        drop(db);
        // A power loss took every write of the run: the note stands last.
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(noted).unwrap();
        drop(f);
        let mut db = open(&path).unwrap();
        assert!(
            !db.stopped_clean(),
            "a run whose writes a power loss took all of opens as stopped clean"
        );
        // An image with nothing after it, a writer at rest's -- a move's,
        // a restore's -- stopped clean.
        db.checkpoint().unwrap();
        std::mem::forget(db);
        let mut db = open(&path).unwrap();
        assert!(db.stopped_clean(), "an image alone read as unclean");
        // A run's checkpoint writes its note after the image: every write
        // after it taken by a power loss, the file is not the image alone.
        db.note_run().unwrap();
        db.checkpoint().unwrap();
        let imaged = len();
        db.execute(&put("three")).unwrap();
        db.write_out().unwrap();
        std::mem::forget(db);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(imaged).unwrap();
        drop(f);
        let mut db = open(&path).unwrap();
        assert!(
            !db.stopped_clean(),
            "a run's checkpoint left an image alone, read as stopped clean"
        );
        // And so does a compact beside the writes, a server's lone one.
        db.note_run().unwrap();
        let db = std::sync::RwLock::new(db);
        let compact = Statement::Compact(None);
        crate::engine::Database::maintain(&db, &compact)
            .expect("a compact runs beside the database")
            .unwrap();
        let mut db = db.into_inner().unwrap();
        let compacted = len();
        db.execute(&put("four")).unwrap();
        db.write_out().unwrap();
        std::mem::forget(db);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(compacted).unwrap();
        drop(f);
        let db = open(&path).unwrap();
        assert!(
            !db.stopped_clean(),
            "a run's compact beside left an image alone, read as stopped clean"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that did not stop clean keeps that said once anything opens
    /// it to write: the open forks its history at the change the file came
    /// back at, before anything it writes (`Database::fork_if_unclean`).
    /// Before, a server's start that cut a torn tail and stopped before it
    /// settled its run -- an address not yet bound, `exit::now` -- or a
    /// tool opening the file and closing it, or writing and closing it,
    /// ended the file with a close's mark, the next start read a clean stop
    /// and kept the history, and a stream resumed past the lost changes was
    /// answered from the ring, never told of the new ones under the same
    /// numbers (F3). Forked where the file came back, not after a tool's
    /// writes: those numbered changes a stream may have had. And inside the
    /// cut, after its mark: no state a power cut leaves of it ends with the
    /// mark alone on the old history.
    #[cfg(unix)]
    #[test]
    fn a_file_that_did_not_stop_clean_forks_at_the_first_open_that_writes_it() {
        use crate::query::{Expr, Statement};
        use crate::value::Value;
        let dir = std::env::temp_dir().join(format!(
            "fennecdb-fs-unclean-{}-{:?}",
            std::process::id(),
            std::time::Instant::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unclean.fennec");
        let put = |a: &str| Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a.into())))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        };
        let len = || std::fs::metadata(&path).unwrap().len();
        // A run whose last write a power loss takes, after a clean stop:
        // where the file came back, and the file as the run left it.
        let mut db = open(&path).unwrap();
        let schema = crate::schema::Schema::new(
            "t",
            vec![crate::schema::Field::new("a", crate::value::DataType::Text)],
        )
        .unwrap();
        db.execute(&Statement::CreateCollection {
            schema,
            if_not_exists: false,
        })
        .unwrap();
        db.execute(&put("one")).unwrap();
        db.close_log();
        std::mem::forget(db);
        let mut db = open(&path).unwrap();
        db.note_run().unwrap();
        db.execute(&put("two")).unwrap();
        db.write_out().unwrap();
        let (back, kept) = (db.change_seq(), len());
        db.execute(&put("three")).unwrap();
        db.write_out().unwrap();
        std::mem::forget(db);
        let ran = std::fs::read(&path).unwrap();
        // The lost record torn, three bytes short, or gone.
        let torn = ran[..ran.len() - 3].to_vec();
        let lost = ran[..kept as usize].to_vec();
        // The history the file holds now, and whether a stream at a change
        // the power loss took, on the history it was sent, resumes on it.
        let looked = || {
            let db = open_read_only(&path).unwrap();
            let h = db.history().clone();
            let resumed = h.holds(0, back + 1, db.change_seq() + 3);
            (h, resumed)
        };
        type Opener = fn(&Path);
        let ways: [(&str, &[u8], Opener); 5] = [
            (
                "a start killed after its cut, before it served",
                &torn[..],
                |p| {
                    let db = open_serving(p, true, Box::new(Ok)).unwrap();
                    assert!(db.cut_on_open().is_some(), "the torn tail was not cut");
                    std::mem::forget(db);
                },
            ),
            ("a tool's open and close over a torn tail", &torn[..], |p| {
                drop(open(p).unwrap())
            }),
            (
                "a tool's open and close in memory over a torn tail",
                &torn[..],
                |p| drop(open_in_memory(p).unwrap()),
            ),
            (
                "a tool's write and close over a lost tail",
                &lost[..],
                |p| {
                    let mut db = open(p).unwrap();
                    db.execute(&Statement::Put {
                        collection: "t".into(),
                        docs: vec![vec![("a".into(), Expr::Lit(Value::Text("tool".into())))]],
                        docs_param: None,
                        insert: false,
                        if_absent: false,
                        else_set: None,
                        require: None,
                        pick: None,
                    })
                    .unwrap();
                    db.sync().unwrap();
                    drop(db);
                },
            ),
            ("a tool's open and close over a lost tail", &lost[..], |p| {
                drop(open(p).unwrap())
            }),
        ];
        for (what, file, opener) in ways {
            std::fs::write(&path, file).unwrap();
            let (before, resumed) = looked();
            assert!(before.lineage.is_empty() && resumed, "{what}: the setup");
            opener(&path);
            let (after, resumed) = looked();
            assert!(
                !resumed,
                "{what}: a stream past the change the file came back at resumes: {after:?}"
            );
            assert_eq!(
                after.lineage.first().map(|e| e.1),
                Some(back),
                "{what}: not forked where the file came back"
            );
            // The next writing open, a server's, finds the fork it made.
            let db = open(&path).unwrap();
            assert_eq!(db.history_found().lineage.first().map(|e| e.1), Some(back));
            drop(db);
        }
        // The open says the fork it made, and the history as the file had it.
        std::fs::write(&path, &lost).unwrap();
        let db = open(&path).unwrap();
        assert!(!db.stopped_clean());
        let id = db.forked_on_open().expect("the open forked nothing");
        assert_eq!(db.history().lineage, vec![(id, back)]);
        assert!(db.history_found().lineage.is_empty());
        drop(db);

        // Every state a power cut leaves of the cut, its writes whole, read
        // as torn still or as forked: none ends with the mark alone, read as
        // a clean stop on the history the streams were sent.
        std::fs::write(&path, &torn).unwrap();
        CUT_STEPS.with(|s| s.borrow_mut().clear());
        drop(open(&path).unwrap());
        let steps = CUT_STEPS.with(|s| std::mem::take(&mut *s.borrow_mut()));
        assert!(
            steps.iter().any(|s| matches!(s, CutStep::Write(..))),
            "{steps:?}"
        );
        let mut state = torn.clone();
        for (k, step) in steps.iter().enumerate() {
            match step {
                CutStep::Sync => {}
                CutStep::SetLen(n) => state.resize(*n as usize, 0),
                CutStep::Write(at, b) => {
                    let at = *at as usize;
                    if state.len() < at + b.len() {
                        state.resize(at + b.len(), 0);
                    }
                    state[at..at + b.len()].copy_from_slice(b);
                }
            }
            std::fs::write(&path, &state).unwrap();
            let db = open_read_only(&path).unwrap();
            assert!(
                !(db.stopped_clean() && db.history().lineage.is_empty()),
                "after step {k} of {steps:?}, the file reads as a clean stop on its old history"
            );
            drop(db);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// As a server opens its file (`open_serving`) after a process that
    /// landed a write and was killed before its fsync: the write is in the
    /// file, in the page cache alone for all anyone knows. The first
    /// durability fsyncs it though it covers nothing appended -- a replayed
    /// `Idempotency-Key` waits for that fsync before it answers the write
    /// as made -- the file itself, with no sync log begun (kept here as
    /// Linux keeps one); a plain sync before it fsyncs nothing, and a
    /// durability after it none.
    #[cfg(unix)]
    #[test]
    fn a_servers_first_durability_fsyncs_what_a_killed_process_left() {
        let dir = std::env::temp_dir().join(format!(
            "fennecdb-fs-killed-{}-{:?}",
            std::process::id(),
            std::time::Instant::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("killed.fennec");
        // A replica's: a file that did not stop clean, and its open forks
        // nothing to fsync it by (`Database::fork_if_unclean`).
        let mut earlier = open(&path).unwrap();
        earlier.follow(vec![(7, 0)]).unwrap();
        earlier.write_out().unwrap();
        // Killed: nothing of its own runs after the write, no drop.
        std::mem::forget(earlier);

        keep_sync_log(true);
        let mut db = open_serving(&path, true, Box::new(Ok)).unwrap();
        keep_sync_log(false);
        assert!(
            db.history().lineage.iter().any(|&(id, _)| id == 7),
            "the killed process's write is not in the file"
        );
        let fsyncs = || FSYNCS_HERE.with(|n| n.get());
        let before = fsyncs();
        db.sync().unwrap();
        assert_eq!(fsyncs(), before, "a plain sync fsynced");
        db.durability().unwrap().expect("a durability")().unwrap();
        assert_eq!(fsyncs(), before + 1, "what the process left went unsynced");
        let log = crate::synclog::path_for(&resolved(&path));
        assert!(!log.exists(), "an fsync of what it left began a sync log");
        db.durability().unwrap().expect("a durability")().unwrap();
        assert_eq!(fsyncs(), before + 1, "what it left was fsynced twice");
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a sync log, durabilities handed out together share one entry
    /// as they share an fsync; and a log that cannot be written fails the
    /// sink as a file that cannot be synced does -- nothing after it is
    /// told it is durable.
    #[cfg(unix)]
    #[test]
    fn durabilities_share_a_log_entry_and_a_failed_one_stops_the_sink() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("share.fennec");
        keep_sync_log(true);
        let (mut sink, _) = FileSink::open(&path).unwrap();
        keep_sync_log(false);
        let log = crate::synclog::path_for(&path);

        sink.append(b"zero ").unwrap();
        sink.sync().unwrap();
        sink.append(b"one ").unwrap();
        sink.sync().unwrap();
        assert_eq!(crate::synclog::SyncLog::entries(&log), 1);
        sink.append(b"two ").unwrap();
        let first = sink.flush().unwrap().unwrap();
        sink.append(b"three ").unwrap();
        let second = sink.flush().unwrap().unwrap();
        second().unwrap();
        first().unwrap();
        assert_eq!(crate::synclog::SyncLog::entries(&log), 2);
        assert_eq!(lock(&sink.disk).fsyncs, 3);

        if let Some(l) = lock(&sink.disk).tail.log.as_mut() {
            l.break_writes(&log);
        }
        sink.append(b"four ").unwrap();
        assert!(sink.sync().is_err());
        sink.append(b"five ").unwrap();
        assert!(sink.sync().is_err(), "the sink stays failed");
        drop(sink);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A record appended for its durability waits for it, however far past
    /// the buffer it goes, and the durability puts it on disk in its place;
    /// a plain append that far past is written there and then.
    #[test]
    fn a_deferred_append_waits_for_its_durability() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-defer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("defer.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let len = |p: &Path| std::fs::metadata(p).unwrap().len() as usize;

        sink.append(b"head ").unwrap();
        let before = len(&path);
        let big = vec![7u8; 2 * WRITE_BUF];
        // Handed over with room before it, which is not written.
        let mut handed = vec![9u8; 3];
        handed.extend_from_slice(&big);
        sink.append_deferred(handed, 3).unwrap();
        assert_eq!(len(&path), before);
        let durable = sink.flush().unwrap().unwrap();
        durable().unwrap();
        let on_disk = std::fs::read(&path).unwrap();
        assert!(on_disk.ends_with(&big));
        assert!(on_disk[..on_disk.len() - big.len()].ends_with(b"head "));

        sink.append(&big).unwrap();
        assert_eq!(len(&path), on_disk.len() + big.len());

        drop(sink);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// Records handed over keep their place among the appends: the bytes
    /// appended before one are written before it, those appended after it
    /// after it, two records in the order they came -- each written from
    /// where it begins, by the durability, and the file is what appending
    /// each in turn writes, byte for byte. An append that outgrows the
    /// buffer after them writes them ahead of itself; one that does not
    /// leaves them to the durability, the bytes appended alone counting
    /// against the buffer.
    #[test]
    fn handed_records_keep_their_place_among_the_appends() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-handed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (handed_path, plain_path) = (dir.join("handed.fennec"), dir.join("plain.fennec"));
        let _ = std::fs::remove_file(&handed_path);
        let _ = std::fs::remove_file(&plain_path);
        let len = |p: &Path| std::fs::metadata(p).unwrap().len() as usize;
        let room = |r: &[u8], from: usize| {
            let mut v = vec![0xEEu8; from];
            v.extend_from_slice(r);
            v
        };
        let (one, two) = (vec![1u8; WRITE_BUF + 17], vec![2u8; 4096]);
        let (mut handed, _) = FileSink::open(&handed_path).unwrap();
        let (mut plain, _) = FileSink::open(&plain_path).unwrap();
        let start = len(&handed_path);

        handed.append(b"before ").unwrap();
        handed.append_deferred(room(&one, 5), 5).unwrap();
        handed.append_deferred(room(&two, 0), 0).unwrap();
        handed.append(b"after ").unwrap();
        assert_eq!(len(&handed_path), start, "written before its durability");
        assert!(!handed.written_all());
        // The appends after the records past the buffer: everything goes,
        // the records ahead of them.
        let past = vec![3u8; WRITE_BUF];
        handed.append(&past).unwrap();
        handed.append(b"last").unwrap();
        handed.flush().unwrap().unwrap()().unwrap();
        assert!(handed.written_all());

        for bytes in [&b"before "[..], &one, &two, b"after ", &past, b"last"] {
            plain.append(bytes).unwrap();
        }
        plain.flush().unwrap().unwrap()().unwrap();
        assert_eq!(
            std::fs::read(&handed_path).unwrap(),
            std::fs::read(&plain_path).unwrap()
        );

        drop((handed, plain));
        let _ = std::fs::remove_file(&handed_path);
        let _ = std::fs::remove_file(&plain_path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// A record handed over and dropped with the sink unwritten -- its
    /// durability never run -- is written as the sink closes, as the bytes
    /// appended are.
    #[test]
    fn a_handed_record_is_written_as_the_sink_closes() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-closes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("closes.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();
        sink.append(b"a write ").unwrap();
        sink.append_deferred(b"..a record".to_vec(), 2).unwrap();
        drop(sink);
        assert!(std::fs::read(&path).unwrap().ends_with(b"a write a record"));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// A record handed over does not count against the buffer: written
    /// behind the lock, appends past the buffer and under `WRITE_HELD` are
    /// left for the write behind, the record with them, where its
    /// megabytes counted would have taken them past `WRITE_HELD` and had
    /// the append write it there and then, under the database's lock.
    #[test]
    fn a_handed_record_does_not_count_against_the_buffer() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-counts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("counts.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let start = std::fs::metadata(&path).unwrap().len();
        // Written behind from here on; nothing held yet to write.
        assert!(sink.write_behind(false).is_none());
        sink.append_deferred(vec![5u8; 2 * WRITE_HELD], 0).unwrap();
        // Each under the buffer, together past it.
        sink.append(&vec![6u8; WRITE_BUF - 1]).unwrap();
        sink.append(&[6u8]).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), start);
        sink.flush().unwrap().unwrap()().unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        assert_eq!(len, start + (2 * WRITE_HELD + WRITE_BUF) as u64);
        drop(sink);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// An append past the buffer does not wait for a durability that holds
    /// the disk -- it runs under the database's lock, and the fsync would
    /// hold every request -- but keeps the bytes until it is done, up to
    /// `WRITE_HELD`, past which it waits; the bytes reach the file in the
    /// order they came. The disk is held here as an fsync holds it, and let
    /// go once the buffer is past `WRITE_HELD`, an event, not a time.
    #[test]
    fn an_append_past_the_buffer_does_not_wait_out_an_fsync() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("busy.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let len = |p: &Path| std::fs::metadata(p).unwrap().len() as usize;
        let start = len(&path);
        assert!(!sink.syncing());

        let (disk, pending) = (Arc::clone(&sink.disk), Arc::clone(&sink.pending));
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let guard = lock(&disk);
            held_tx.send(()).unwrap();
            while lock(&pending).bytes.len() < WRITE_HELD {
                std::thread::yield_now();
            }
            drop(guard);
        });
        held_rx.recv().unwrap();
        assert!(sink.syncing());
        let chunk = vec![1u8; WRITE_BUF / 4];
        let mut sent = Vec::new();
        for i in 0..8 {
            let chunk: Vec<u8> = chunk.iter().map(|b| b + i).collect();
            sink.append(&chunk).unwrap();
            sent.extend_from_slice(&chunk);
        }
        // Twice the buffer, and nothing written while the disk is held.
        assert_eq!(len(&path), start);
        while sent.len() < WRITE_HELD {
            sink.append(&chunk).unwrap();
            sent.extend_from_slice(&chunk);
        }
        // Past `WRITE_HELD` the append waited for the disk and wrote.
        holder.join().unwrap();
        assert_eq!(len(&path), start + sent.len());
        assert!(!sink.syncing());
        sink.append(b"tail").unwrap();
        sink.sync().unwrap();
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(&on_disk[start..start + sent.len()], &sent[..]);
        assert!(on_disk.ends_with(b"tail"));

        drop(sink);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// An image that cannot be written leaves the old file standing, and the
    /// appends pending when it began still go to it: a durability handed out
    /// before the rewrite finds its bytes on disk rather than being told
    /// they are there when they are in neither file.
    #[test]
    fn a_failed_rewrite_leaves_the_pending_appends_to_the_old_file() {
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fail.fennec");
        let _ = std::fs::remove_file(&path);
        let (mut sink, _) = FileSink::open(&path).unwrap();

        sink.append(b"kept").unwrap();
        let durable = sink.flush().unwrap().unwrap();
        let err = sink.rewrite_with(&mut |out| {
            out.write(b"half an ima")?;
            Err(crate::error::Error::Io("no space left on device".into()))
        });
        assert!(err.is_err());
        durable().unwrap();
        assert!(std::fs::read(&path).unwrap().ends_with(b"kept"));
        assert!(!beside(&path, "compacting").exists());
        // The sink is not failed: the next append and sync go on.
        sink.append(b" more").unwrap();
        sink.sync().unwrap();
        assert!(std::fs::read(&path).unwrap().ends_with(b"kept more"));

        drop(sink);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// The umask a child of [`under_umasks`] runs under, in octal; unset in
    /// the test run itself.
    #[cfg(unix)]
    const UMASK: &str = "FENNEC_TEST_UMASK";

    /// Runs this binary's test `name` again in a child under a umask of
    /// 022, the usual one, and of 000, the widest -- set by `sh` before it
    /// execs the binary -- and the umask when this is that child. The umask
    /// is the process's: set in a test, it would change every file the
    /// tests beside it on cargo's threads make, and theirs this one's. The
    /// child runs the one test (`--exact`) and nothing beside it.
    #[cfg(unix)]
    fn under_umasks(name: &str) -> Option<u32> {
        if let Ok(mask) = std::env::var(UMASK) {
            return Some(u32::from_str_radix(&mask, 8).unwrap());
        }
        for mask in ["022", "000"] {
            let child = std::process::Command::new("/bin/sh")
                .args(["-c", "umask \"$0\" && exec \"$@\"", mask])
                .arg(std::env::current_exe().unwrap())
                .args([name, "--exact", "--test-threads=1"])
                .env(UMASK, mask)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let out = bounded(child, std::time::Duration::from_secs(120));
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains("1 passed"),
                "under umask {mask}:\n{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        None
    }

    /// `child`'s output once it exits, or once `within` has passed, killed:
    /// a child that hangs fails the test with what it printed rather than
    /// hold it, and the run, for ever.
    #[cfg(unix)]
    fn bounded(child: std::process::Child, within: std::time::Duration) -> std::process::Output {
        let pid = child.id().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(child.wait_with_output().unwrap()));
        match rx.recv_timeout(within) {
            Ok(out) => out,
            Err(_) => {
                // Not reaped until its output is read, so the id is still its.
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", &pid])
                    .status();
                let out = rx.recv().unwrap();
                panic!(
                    "the child ran past {within:?} and was killed:\n{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn inode(path: &Path) -> u64 {
        std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(path).unwrap())
    }

    /// Every file and directory fennec-core makes is its owner's alone
    /// whatever the umask -- the database, its sync log, a rewrite's and a
    /// compact beside's side files, a side file a crash left wider -- and
    /// a file there keeps its mode: a database made 0640 for a backup group
    /// is 0640 after a checkpoint, a compact, a compact beside the database
    /// (the auto-compact's) and its sync log's making, and one an earlier
    /// release made 0644 is opened as it is. Up to 0.2.0 each file took the
    /// umask's mode, 0644 under 022 and 0666 under 000, and a rewrite gave
    /// the database the umask's mode in place of its own.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn files_are_made_their_owners_alone_and_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let Some(mask) =
            under_umasks("fs::tests::files_are_made_their_owners_alone_and_keep_their_mode")
        else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-modes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The umask is the one asked: a plain create takes it.
        let probe = dir.join("probe");
        File::create(&probe).unwrap();
        assert_eq!(mode(&probe), 0o666 & !mask, "the child's umask");

        // A database made, and its sync log.
        keep_sync_log(true);
        let path = dir.join("new.fennec");
        let mut db = open(&path).unwrap();
        assert_eq!(mode(&path), 0o600, "a database made");
        db.fork(7).unwrap();
        db.sync().unwrap();
        let log = crate::synclog::path_for(&path);
        assert!(log.exists(), "the sync log is made at the first sync");
        // As its open made it, before it took its database's mode: made
        // without the mode on the open, it was the umask's until then.
        assert_eq!(
            crate::synclog::MADE.with(|m| m.take()),
            Some(0o600),
            "a sync log as its open made it"
        );
        assert_eq!(mode(&log), 0o600, "the sync log of a database its owner's");
        drop(db);

        // A rewrite's side file, as it is written.
        let (mut sink, _) = FileSink::open(&path).unwrap();
        let mut seen = None;
        sink.rewrite_with(&mut |out| {
            seen = Some(mode(&beside(&path, "compacting")));
            out.write(&MAGIC[..])
        })
        .unwrap();
        assert_eq!(seen, Some(0o600), "a rewrite's side file");
        assert_eq!(mode(&path), 0o600, "a database rewritten");
        drop(sink);

        // A compact beside's side file, and one a crash left wider: made
        // anew rather than truncated, so no descriptor opened on it before
        // reads what is written now.
        // Held while it is looked at: a side file not adopted removes
        // itself as it goes.
        let side = beside(&path, "beside");
        let made = SideFile::create(&side).unwrap();
        assert_eq!(mode(&side), 0o600, "a compact beside's side file");
        drop(made);
        std::fs::write(&side, b"").unwrap();
        std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Another user's descriptor, opened while it was wide: it keeps
        // the inode it opened alive, and reads none of the new file.
        let mut held = File::open(&side).unwrap();
        create_private(&side).unwrap().write_all(b"rows").unwrap();
        assert_eq!(mode(&side), 0o600, "a side file left wider");
        let mut read = Vec::new();
        held.read_to_end(&mut read).unwrap();
        assert!(
            read.is_empty(),
            "a descriptor on the side file left reads the new one"
        );
        let held_inode = std::os::unix::fs::MetadataExt::ino(&held.metadata().unwrap());
        assert_ne!(
            inode(&side),
            held_inode,
            "a side file left wider is made anew"
        );
        drop(held);
        std::fs::remove_file(&side).unwrap();

        // A directory made, and one there.
        let made = dir.join("made").join("deeper");
        create_dir_private(&made).unwrap();
        assert_eq!(mode(&made), 0o700, "a directory made");
        assert_eq!(mode(made.parent().unwrap()), 0o700, "a directory above");
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o750)).unwrap();
        create_dir_private(&made).unwrap();
        assert_eq!(mode(&made), 0o750, "a directory there keeps its mode");

        // A database an operator gave a backup group: every way it is
        // replaced keeps the mode.
        let path = dir.join("kept.fennec");
        drop(open(&path).unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut db = open(&path).unwrap();
        db.fork(7).unwrap();
        db.sync().unwrap();
        let log = crate::synclog::path_for(&path);
        assert_eq!(
            crate::synclog::MADE.with(|m| m.take()),
            Some(0o600),
            "a sync log beside a database made 0640, as its open made it"
        );
        assert_eq!(mode(&log), 0o640, "a sync log takes its database's mode");
        let before = inode(&path);
        db.checkpoint().unwrap();
        assert_ne!(inode(&path), before, "a checkpoint renames an image over");
        assert_eq!(mode(&path), 0o640, "a checkpoint");
        db.fork(8).unwrap();
        db.execute(&crate::query::Statement::Compact(None)).unwrap();
        assert_eq!(mode(&path), 0o640, "a compact");
        // The rewrite let the log go; the first sync after it fsyncs the
        // file and makes another.
        db.fork(9).unwrap();
        db.sync().unwrap();
        assert_eq!(mode(&log), 0o640, "a sync log made after a compact");
        let db = std::sync::RwLock::new(db);
        let mut beside_mode = None;
        let before = inode(&path);
        // Called once the graphs are copied, and again once the side file is
        // made, before its image is written.
        Database::maintain_with(&db, &crate::query::Statement::Compact(None), &mut || {
            if beside(&path, "beside").exists() {
                beside_mode = Some(mode(&beside(&path, "beside")));
            }
        })
        .unwrap()
        .unwrap();
        assert_eq!(beside_mode, Some(0o600), "a compact beside's side file");
        assert_ne!(
            inode(&path),
            before,
            "a compact beside renames its image over"
        );
        assert_eq!(mode(&path), 0o640, "a compact beside the database");
        drop(db);

        // One an earlier release made with the umask's mode is opened as
        // it is: never narrowed.
        let path = dir.join("wide.fennec");
        drop(open(&path).unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(open(&path).unwrap());
        assert_eq!(mode(&path), 0o644, "a database there keeps its mode");

        keep_sync_log(false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A group of this process's user other than `made`, the one its files
    /// in that directory are made with, that `path` could be given
    /// (`chgrp`): none where the user is in no other.
    #[cfg(unix)]
    fn another_group(path: &Path, made: u32) -> Option<u32> {
        let out = std::process::Command::new("id").arg("-G").output().ok()?;
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .filter_map(|g| g.parse::<u32>().ok())
            .filter(|&g| g != made)
            .find(|&g| std::os::unix::fs::chown(path, None, Some(g)).is_ok())
    }

    /// A database an operator gave a group's read (`chgrp backup` and
    /// `chmod 640`) is never readable by another group after a rewrite: an
    /// image is made with the process's group (Linux) or its directory's
    /// (macOS), so a checkpoint, a compact and a compact beside the
    /// database each leave it in that group with the group's bits, or with
    /// none. Its sync log too. Up to this fix every rewrite copied the
    /// bits whatever the new file's group: the backup group lost its read
    /// on Linux, and on macOS every user of `staff` gained it. A setgid
    /// directory -- the docs' way to keep a group across rewrites -- makes
    /// every new file of its group, and the database keeps both.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_groups_read_goes_to_no_other_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-groups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gid = |p: &Path| std::fs::metadata(p).unwrap().gid();
        let path = dir.join("db.fennec");
        drop(open(&path).unwrap());
        let made = gid(&path);
        let Some(backup) = another_group(&path, made) else {
            eprintln!(
                "skipped a_groups_read_goes_to_no_other_group: the user running the tests is in \
                 no group but {made} (`id -G`), so no file can be given another's"
            );
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        };
        let held = |p: &Path, what: &str| {
            let (m, g) = (mode(p), gid(p));
            match g == backup {
                true => assert_eq!(m, 0o640, "{what}: the group's read is gone"),
                false => assert_eq!(
                    m & 0o070,
                    0,
                    "{what}: mode {m:o} gives group {g} the read given group {backup}"
                ),
            }
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        keep_sync_log(true);
        let mut db = open(&path).unwrap();
        db.fork(7).unwrap();
        db.sync().unwrap();
        held(&crate::synclog::path_for(&path), "a sync log made");
        db.checkpoint().unwrap();
        held(&path, "a checkpoint");
        db.fork(8).unwrap();
        db.execute(&crate::query::Statement::Compact(None)).unwrap();
        held(&path, "a compact");
        let db = std::sync::RwLock::new(db);
        Database::maintain_with(&db, &crate::query::Statement::Compact(None), &mut || {})
            .unwrap()
            .unwrap();
        held(&path, "a compact beside the database");
        drop(db);

        // The recipe: a directory of the group, setgid, keeps the group on
        // every file made in it, and the database the group's read.
        let shared = dir.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::os::unix::fs::chown(&shared, None, Some(backup)).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o2750)).unwrap();
        let path = shared.join("db.fennec");
        drop(open(&path).unwrap());
        assert_eq!(gid(&path), backup, "a file made in a setgid directory");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut db = open(&path).unwrap();
        db.fork(7).unwrap();
        db.sync().unwrap();
        db.checkpoint().unwrap();
        db.fork(8).unwrap();
        db.execute(&crate::query::Statement::Compact(None)).unwrap();
        drop(db);
        assert_eq!(
            (gid(&path), mode(&path)),
            (backup, 0o640),
            "a database in a setgid directory, compacted"
        );
        keep_sync_log(false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A link put at the name of a file a database keeps beside it -- a
    /// rewrite's `.compacting`, a compact beside's `.beside`, the sync log
    /// -- is never opened through: the file it names keeps its bytes and
    /// its mode, and the database is renamed over by its image, never by
    /// the link. Up to this fix a side file was opened through the link,
    /// which wrote the image into the file the link named, set its mode
    /// there and renamed the link over the database; the sync log wrote
    /// its zeros into it. A link put there while the image is written --
    /// after the side file was made, before its rename -- is refused, the
    /// database as it was: the image was opened again by its name to be
    /// renamed in, through the link, until `swap_in` took the writer's
    /// handle (`.compacting`) or an open that follows none (`.beside`).
    /// fennec-http's `a_link_at_the_sidecars_name_is_never_followed` holds
    /// a tenant's `.instance` alike.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_link_at_a_side_files_name_is_never_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        let elsewhere = |name: &str| {
            let p = dir.join(name);
            std::fs::write(&p, b"another file").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            p
        };
        let untouched = |p: &Path, what: &str| {
            assert_eq!(std::fs::read(p).unwrap(), b"another file", "{what}");
            assert_eq!(mode(p), 0o644, "{what}: its mode");
        };
        keep_sync_log(true);
        let mut db = open(&path).unwrap();
        db.fork(7).unwrap();

        let log = crate::synclog::path_for(&path);
        let target = elsewhere("log-target");
        std::os::unix::fs::symlink(&target, &log).unwrap();
        db.sync().unwrap();
        untouched(&target, "a link at the sync log's name");
        std::fs::remove_file(&log).unwrap();

        let target = elsewhere("compacting-target");
        std::os::unix::fs::symlink(&target, beside(&path, "compacting")).unwrap();
        db.checkpoint().unwrap();
        untouched(&target, "a link at a rewrite's side file");
        assert!(
            std::fs::symlink_metadata(&path).unwrap().is_file(),
            "the database renamed over by a link"
        );
        assert_eq!(mode(&path), 0o600, "the database rewritten");

        let target = elsewhere("beside-target");
        std::os::unix::fs::symlink(&target, beside(&path, "beside")).unwrap();
        db.fork(8).unwrap();
        let db = std::sync::RwLock::new(db);
        Database::maintain_with(&db, &crate::query::Statement::Compact(None), &mut || {})
            .unwrap()
            .unwrap();
        untouched(&target, "a link at a compact beside's side file");
        assert!(std::fs::symlink_metadata(&path).unwrap().is_file());

        // Put at `.beside` once the compact made it, before its image is
        // renamed in: the compact fails, and the database is as it was.
        let target = elsewhere("beside-meanwhile");
        db.write().unwrap().fork(9).unwrap();
        let before = inode(&path);
        let mut planted = false;
        let compacted =
            Database::maintain_with(&db, &crate::query::Statement::Compact(None), &mut || {
                let side = beside(&path, "beside");
                if !planted && side.exists() {
                    std::fs::remove_file(&side).unwrap();
                    std::os::unix::fs::symlink(&target, &side).unwrap();
                    planted = true;
                }
            })
            .unwrap();
        assert!(planted, "the compact made its side file");
        assert!(
            compacted.is_err(),
            "a compact renamed in a link put at its side file's name"
        );
        untouched(
            &target,
            "a link put at a compact beside's side file meanwhile",
        );
        assert!(
            std::fs::symlink_metadata(&path).unwrap().is_file(),
            "the database renamed over by a link"
        );
        assert_eq!(inode(&path), before, "the database as it was");
        drop(db);

        // Put at `.compacting` while a rewrite writes its image.
        let other = dir.join("other.fennec");
        drop(open(&other).unwrap());
        let before = (std::fs::read(&other).unwrap(), inode(&other));
        let (mut sink, _) = FileSink::open(&other).unwrap();
        let target = elsewhere("compacting-meanwhile");
        let rewritten = sink.rewrite_with(&mut |out| {
            let side = beside(&other, "compacting");
            std::fs::remove_file(&side).unwrap();
            std::os::unix::fs::symlink(&target, &side).unwrap();
            out.write(&MAGIC[..])
        });
        assert!(
            rewritten.is_err(),
            "a rewrite renamed in a link put at its side file's name"
        );
        untouched(&target, "a link put at a rewrite's side file meanwhile");
        assert!(
            std::fs::symlink_metadata(&other).unwrap().is_file(),
            "the database renamed over by a link"
        );
        assert_eq!(
            (std::fs::read(&other).unwrap(), inode(&other)),
            before,
            "the database as it was"
        );
        drop(sink);
        keep_sync_log(false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An image copied for a restore is its owner's alone, follows no link
    /// at its name -- one naming a file, which keeps its bytes and mode,
    /// or one naming none, which stays none -- and comes back open at its
    /// end, the file at the name, whatever was there. On Apple's systems an
    /// image its owner's alone is cloned, and one another user may read,
    /// or its owner not write, copied: a clone has its image's mode from
    /// its making. Without `CLONE_NOFOLLOW` the clone made the file a link
    /// naming none pointed at, as `fs::copy` did.
    #[cfg(unix)]
    #[test]
    fn a_copy_of_an_image_is_cloned_where_it_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fennecdb-fs-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("image"), dir.join("restoring"));
        let target = dir.join("elsewhere");
        let nowhere = dir.join("nowhere");
        std::fs::write(&target, b"another file").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        for image in [0o600, 0o700, 0o644, 0o400] {
            let _ = std::fs::remove_file(&from);
            std::fs::write(&from, b"image").unwrap();
            std::fs::set_permissions(&from, std::fs::Permissions::from_mode(image)).unwrap();
            for there in ["nothing", "a link to a file", "a link to none", "a file"] {
                let _ = std::fs::remove_file(&to);
                match there {
                    "a link to a file" => std::os::unix::fs::symlink(&target, &to).unwrap(),
                    "a link to none" => std::os::unix::fs::symlink(&nowhere, &to).unwrap(),
                    "a file" => {
                        std::fs::write(&to, b"left by a crash").unwrap();
                        std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o644))
                            .unwrap();
                    }
                    _ => {}
                }
                let what = format!("an image {image:o}, {there} at its copy's name");
                #[cfg(target_vendor = "apple")]
                let before = CLONED_HERE.with(|c| c.get());
                let made = copy_private(&from, &to);
                assert!(!nowhere.exists(), "made where a link pointed: {what}");
                let mut f = made.unwrap();
                #[cfg(target_vendor = "apple")]
                assert_eq!(
                    CLONED_HERE.with(|c| c.get()) - before,
                    usize::from(image & 0o077 == 0 && image & 0o600 == 0o600),
                    "cloned: {what}"
                );
                assert_eq!(std::fs::read(&target).unwrap(), b"another file", "{what}");
                assert_eq!(mode(&target), 0o644, "{what}");
                assert!(std::fs::symlink_metadata(&to).unwrap().is_file(), "{what}");
                assert_eq!(mode(&to), 0o600, "{what}");
                assert_eq!(
                    std::os::unix::fs::MetadataExt::ino(&f.metadata().unwrap()),
                    inode(&to),
                    "the handle is the file at the name: {what}"
                );
                f.write_all(b" and its writes").unwrap();
                f.seek(SeekFrom::Start(0)).unwrap();
                let mut read = Vec::new();
                f.read_to_end(&mut read).unwrap();
                assert_eq!(read, b"image and its writes", "{what}");
                assert_eq!(std::fs::read(&from).unwrap(), b"image", "{what}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a compact writes past the page cache goes to disk a sixteenth of
    /// the room at a time, 4 to 64 MiB, and 64 MiB where the room is not
    /// known.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_step_past_the_cache_is_a_sixteenth_of_the_room() {
        let mib = 1u64 << 20;
        assert_eq!(past_step(None), 64 * mib);
        assert_eq!(past_step(Some(0)), 4 * mib);
        assert_eq!(past_step(Some(64 * mib - 1)), 4 * mib);
        assert_eq!(past_step(Some(160 * mib)), 10 * mib);
        assert_eq!(past_step(Some(1024 * mib)), 64 * mib);
        assert_eq!(past_step(Some(u64::MAX)), 64 * mib);
        // The P6 soak's container of 512 MB as it was killed, 417 MiB of it
        // the process's own.
        assert_eq!(past_step(Some(95 * mib)), 95 * mib / 16);
    }

    /// The steps a file written past the page cache goes to disk in, on
    /// Linux and Android ([`Steps`]).
    #[cfg(all(
        target_pointer_width = "64",
        any(target_os = "linux", target_os = "android")
    ))]
    mod steps {
        use super::*;

        /// `n` bytes no two runs of which are alike, from `seed`.
        fn pattern(seed: u64, n: usize) -> Vec<u8> {
            (0..n as u64)
                .map(|i| ((seed + i) * 31 % 251) as u8)
                .collect()
        }

        /// A test's directory, removed as the test ends, failing or not.
        struct TestDir(PathBuf);

        impl TestDir {
            fn new(tag: &str) -> TestDir {
                let dir =
                    std::env::temp_dir().join(format!("fennecdb-fs-{tag}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                TestDir(dir)
            }
        }

        impl Drop for TestDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        /// On Linux a scratch file goes to disk a step at a time wherever its
        /// writes land, one longer than a step in pieces, so fewer than a
        /// step's bytes are ever left since the last; settled, none are, and it
        /// reads back what was written.
        #[test]
        fn a_scratch_file_goes_to_disk_a_step_at_a_time() {
            let dir = TestDir::new("scratch-steps");
            let path = dir.0.join("db.fennec.sorting");
            let step = 4096u64;
            let mut s = Scratch::create(&path, 0, step).unwrap();
            assert!(!path.exists());
            let mut want = vec![0u8; 40_000];
            let mut written = 0u64;
            for (at, len) in [
                (0, 1000),
                (10_000, 5000),
                (4096, 3000),
                (20_000, 2 * 4096 + 9),
            ] {
                let bytes = pattern(at as u64, len);
                s.write_at(at as u64, &bytes).unwrap();
                want[at..at + len].copy_from_slice(&bytes);
                written += len as u64;
                assert_eq!(s.steps.since, written % step, "after {len} bytes at {at}");
            }
            // The last step's fdatasync under way on a thread of its own.
            assert!(s.steps.on.is_some());
            s.settle().unwrap();
            assert_eq!(s.steps.since, 0);
            assert!(s.steps.on.is_none());
            let mut back = vec![0u8; 20_000 + 2 * 4096 + 9];
            s.read_at(0, &mut back).unwrap();
            assert!(back == want[..back.len()]);
        }

        /// On Linux a side file written past the page cache goes to disk a step
        /// of the room at a time -- a write longer than a step, as a bucket a
        /// compact copies in turn is, in pieces -- fewer than a step's bytes
        /// ever left since the last, and holds what was written; what it took
        /// before it was asked, through the cache, counts toward no step.
        /// A step ended has every byte it counted in the file, those its
        /// buffer held too: a step filled by writes shorter than the buffer,
        /// as most records are, unflushed, would sync up to `WRITE_BUF` less.
        /// Settled, as a compact settles it before a deal, none are left and
        /// no step is under way.
        #[test]
        fn a_side_file_past_the_cache_goes_to_disk_a_step_at_a_time() {
            let dir = TestDir::new("side-steps");
            let mut side = SideFile::create(&dir.0.join("db.fennec.beside")).unwrap();
            ImageOut::write(&mut side, b"through the cache").unwrap();
            side.past_cache(Some(64 << 20));
            let step = side.steps.step;
            assert_eq!((step, side.steps.since), (4 << 20, 0));
            let mut want = b"through the cache".to_vec();
            let long = [
                (1, 1000),
                (2, (16 << 20) + 5),
                (3, 3),
                (4, (4 << 20) - 1008),
            ];
            // A step of writes a quarter of the buffer each, the last
            // ending it with the buffer full.
            let short = (5..21).map(|seed| (seed, WRITE_BUF / 4));
            for (seed, len) in long.into_iter().chain(short) {
                let bytes = pattern(seed, len);
                ImageOut::write(&mut side, &bytes).unwrap();
                want.extend_from_slice(&bytes);
                assert_eq!(side.steps.since, (want.len() as u64 - 17) % step);
                if side.steps.since == 0 {
                    let on_file = side.out.w.get_ref().metadata().unwrap().len();
                    assert_eq!(on_file, want.len() as u64, "a step ended by write {seed}");
                }
            }
            assert_eq!(side.steps.since, 0);
            assert!(side.steps.on.is_some());
            ImageOut::write(&mut side, b"before a deal").unwrap();
            want.extend_from_slice(b"before a deal");
            ImageOut::settle(&mut side).unwrap();
            assert_eq!(side.steps.since, 0);
            assert!(side.steps.on.is_none());
            ImageOut::write(&mut side, b"after").unwrap();
            want.extend_from_slice(b"after");
            side.sync().unwrap();
            assert_eq!(side.steps.since, 0);
            assert!(side.steps.on.is_none());
            assert!(side.read_back().unwrap() == want);
        }

        /// At the ceiling -- a GiB of room or more, or a room not known -- a
        /// step is synced where it ends, no thread under way after it; below
        /// it, its fdatasync runs on a thread of its own.
        #[test]
        fn at_the_ceiling_a_step_is_synced_where_it_ends() {
            let dir = TestDir::new("ceiling");
            let file = create_private(&dir.0.join("steps")).unwrap();
            let mut steps = Steps::new(past_step(Some(1 << 30)));
            assert_eq!(steps.step, PAST_STEP_MOST);
            steps.step(&file).unwrap();
            assert!(steps.on.is_none());
            let mut side = SideFile::create(&dir.0.join("db.fennec.beside")).unwrap();
            side.past_cache(None);
            assert_eq!(side.steps.step, PAST_STEP_MOST);
            let mut steps = Steps::new(PAST_STEP_MOST - 1);
            steps.step(&file).unwrap();
            assert!(steps.on.is_some());
            steps.settle(&file).unwrap();
            assert!(steps.on.is_none());
        }

        /// A step waits for the fdatasync of the one before it -- one on its
        /// way to disk at most -- and fails with its error: a pipe, which no
        /// fdatasync takes. A step whose fdatasync was let go of unwaited, or
        /// whose error was dropped, would go on.
        #[test]
        fn a_step_waits_for_the_one_before_it_and_fails_with_its_error() {
            let (_read, write) = std::io::pipe().unwrap();
            let file = File::from(std::os::fd::OwnedFd::from(write));
            assert!(file.sync_data().is_err());
            let mut steps = Steps::new(4096);
            // Its fdatasync on its thread: the error not known yet.
            steps.step(&file).unwrap();
            assert!(steps.on.is_some());
            let e = steps.step(&file).unwrap_err();
            assert!(matches!(e, crate::error::Error::Io(_)), "{e}");
            assert!(steps.on.is_none());
            // Waited for by itself, as a settle and the next step do.
            steps.step(&file).unwrap();
            assert!(steps.wait(&file).is_err());
            assert!(steps.on.is_none());
        }

        /// A step's fdatasync a signal cut short is called again, as std's
        /// `sync_data` calls it; one failing with no error number fails
        /// with EIO, never as a success; any other error is its own.
        #[test]
        fn a_step_cut_short_by_a_signal_is_synced_again() {
            assert_eq!(sync_failure(4), None);
            assert_eq!(sync_failure(0), Some(5));
            assert_eq!(sync_failure(-1), Some(5));
            assert_eq!(sync_failure(5), Some(5));
            assert_eq!(sync_failure(22), Some(22));
        }

        /// A file dropped with a step's fdatasync under way -- a compact that
        /// failed, its scratch file or its new file -- joins the step's
        /// thread: one left unjoined keeps its stack until the process ends,
        /// one more with each compact that fails.
        #[test]
        fn a_file_dropped_with_a_step_under_way_joins_its_thread() {
            let joined = || JOINED.with(|j| j.get());
            let dir = TestDir::new("dropped");
            let mut s = Scratch::create(&dir.0.join("db.fennec.sorting"), 0, 4096).unwrap();
            s.write_at(0, &pattern(7, 4096 + 1)).unwrap();
            assert!(s.steps.on.is_some());
            let before = joined();
            drop(s);
            assert_eq!(joined(), before + 1);
            let mut side = SideFile::create(&dir.0.join("db.fennec.beside")).unwrap();
            side.past_cache(Some(64 << 20));
            ImageOut::write(&mut side, &pattern(8, (4 << 20) + 1)).unwrap();
            assert!(side.steps.on.is_some());
            drop(side);
            assert_eq!(joined(), before + 2);
        }

        /// The writes a sync follows at once -- a rewrite's last, under the
        /// write lock -- end no step, however many steps they are; the sync
        /// then puts them on disk.
        #[test]
        fn the_writes_a_sync_follows_at_once_end_no_step() {
            let dir = TestDir::new("unstepped");
            let mut side = SideFile::create(&dir.0.join("db.fennec.beside")).unwrap();
            side.past_cache(Some(64 << 20));
            ImageOut::write(&mut side, &pattern(5, (4 << 20) + 1)).unwrap();
            assert!(side.steps.on.is_some());
            side.unstepped();
            let bytes = pattern(6, 3 * (4 << 20) + 7);
            ImageOut::write(&mut side, &bytes).unwrap();
            assert_eq!(side.steps.since, 1 + bytes.len() as u64);
            side.sync().unwrap();
            assert_eq!(side.steps.since, 0);
            assert!(side.steps.on.is_none());
            assert_eq!(side.read_back().unwrap().len(), (4 << 20) + 1 + bytes.len());
        }
    }
}
