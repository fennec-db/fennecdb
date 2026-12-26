//! fennecdb as a native library: a C ABI over the engine, for an app that
//! keeps its database in a file on the device -- what the Swift, Kotlin and
//! Dart bindings (`integrations/`) call, and what any language with a C FFI
//! can. The header is `include/fennec.h`, written by hand: a few functions,
//! and cbindgen would be the crate's one dependency.
//!
//! ## What it shares with the browser module
//!
//! A statement comes in as UTF-8 text, its parameters as a JSON array and
//! the vectors among them apart as `f32`s, and the answer goes out as JSON:
//! `fennec_query` and `fennec_changes` answer through `fennec-abi`, the code the
//! browser module's `fennec_query` and `fennec_changes` answer through, so a
//! page and an app handed the same text get the same bytes. What differs is
//! around it. The module holds a database on its one thread and is handed
//! the time; this holds one behind a lock -- a read takes the shared side
//! and runs beside other reads, a write the exclusive one, as a server does
//! (`fennec-http`) -- opens a file with `fs::open` (mapped, its graphs linked
//! on every core) and has the system's clock.
//!
//! ## Threads, and what blocks
//!
//! A handle is a number, safe to use from any thread at once. Every call
//! that takes one may wait:
//!
//! - `fennec_query` waits for the lock: a read for a write under way, a
//!   write for the reads and the write under way. A long read is pinned
//!   under the lock and read with none held (`Database::pin`), so a write
//!   waits for the pin rather than the read. A lone `create index` or
//!   `compact` is built beside the database (`Database::maintain`), reads
//!   and writes going on, and the caller waits for the build.
//! - A write on a handle opened to sync (the default) waits for its fsync
//!   too -- outside the lock, so others read and write meanwhile, and
//!   writes arriving together share one fsync, as a server's do. One opened
//!   with `FENNEC_OPEN_NO_SYNC` writes the buffer into the file once it
//!   holds 64 KB, outside the lock as well (`Database::write_behind`).
//! - `fennec_sync` waits for an fsync, `fennec_flush` for a `write`, and
//!   `fennec_checkpoint` writes the whole file under the write lock.
//! - `fennec_open` reads the file's index and links the vectors written since
//!   its graphs were last saved; `fennec_close` waits for the calls in flight,
//!   then saves the graphs and syncs.
//!
//! None of them belongs on an app's main thread; each binding calls them
//! off it.
//!
//! ## Errors
//!
//! Every call returns a code, 0 for success; an error's JSON,
//! `{"kind":"error","message":...}` as the browser module writes it, comes
//! back through the out pointer where an answer would have. A panic never
//! crosses the boundary: each call runs under `catch_unwind`, and one comes
//! back as `FENNEC_PANIC` with its message. That needs unwinding, which is
//! why the library is built in the `ffi` profile (`panic = "unwind"`) and
//! not the shell's `cli` one: aborting would take the app down with it.
//!
//! ## Strings
//!
//! Text goes in as a pointer and a length, UTF-8, read where it lies.
//! Text comes out NUL-terminated, its length beside it, and is the caller's
//! to free with `fennec_free_string`. JSON writes a NUL as `\u0000`, so an
//! answer never holds one.

// The crate is the native C ABI (fennec.h): `#[no_mangle]` exports reading the caller's pointers.
#![allow(unsafe_code)]

use fennec_abi::held::Writing;
use fennec_abi::lock::FileLock;
use fennec_abi::Refused;
use fennec_core::engine::{CompactPolicy, Compactor, Prepared};
use fennec_core::json;
use fennec_core::prelude::*;
use std::ffi::{c_char, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::result::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

// Built for the unit tests too, which hold its answers' lengths without a
// JVM: CI's runs build the library without the feature.
#[cfg(any(feature = "jni", test))]
mod jni;

/// The codes a call returns: 0, an `Error`'s kind, or one of the boundary's.
pub const FENNEC_OK: i32 = 0;
pub const FENNEC_TYPE: i32 = 1;
pub const FENNEC_NOT_FOUND: i32 = 2;
pub const FENNEC_EXISTS: i32 = 3;
pub const FENNEC_DUPLICATE: i32 = 4;
pub const FENNEC_CORRUPT: i32 = 5;
pub const FENNEC_QUERY: i32 = 6;
pub const FENNEC_IO: i32 = 7;
pub const FENNEC_PLUGIN: i32 = 8;
pub const FENNEC_READ_ONLY: i32 = 9;
pub const FENNEC_DENIED: i32 = 10;
/// A panic inside the library, caught at the boundary.
pub const FENNEC_PANIC: i32 = 11;
/// A call the library cannot make sense of: a handle that is not open, a
/// null where text goes, text that is not UTF-8.
pub const FENNEC_MISUSE: i32 = 12;
/// The file is open already, in this process or another: two databases
/// over one file corrupt it.
pub const FENNEC_LOCKED: i32 = 13;
/// A write's `require <n>` not met: it and its block were put back. An
/// engine error's kind, numbered after the boundary's own, which were there
/// first.
pub const FENNEC_UNMET: i32 = 14;
/// A write past a quota a server holds a database to (`Error::Quota`):
/// numbered so every engine error has a code, though the library sets no
/// quota and never answers it.
pub const FENNEC_QUOTA: i32 = 15;

/// `fennec_open`'s flags. Without any, every write is fsynced before the call
/// returns and the file is mapped.
///
/// No fsync a write: the writes wait in a buffer until `fennec_sync`,
/// `fennec_flush`, `fennec_close` or 64 KB of them, which the call that took
/// it past that writes into the file once it has let go of the lock -- for
/// a burst of writes, which then costs a fsync rather than one each.
pub const FENNEC_OPEN_NO_SYNC: u32 = 1;
/// Read the file into memory rather than map it: for a file whose pages
/// may become unreadable while it is open -- iOS's `complete` protection
/// class, as the device locks, where a mapped page read is the process's
/// end (`SIGBUS`) rather than an error.
pub const FENNEC_OPEN_IN_MEMORY: u32 = 2;
/// No compact on its own. Without it a thread looks at the file every 5 s
/// and compacts it beside the calls once half of it is dead records -- the
/// versions updates and deletes leave behind -- and at least 64 MB, or
/// sooner as it nears the memory the device has for its pages, as a server
/// does: an app that updates its rows grew its file without bound.
pub const FENNEC_OPEN_NO_AUTO_COMPACT: u32 = 4;

/// `fennec_query`'s vectors: a place's top bit, set where each `f32` is the
/// number the caller was handed (`fennec_abi::EXACT`).
pub const FENNEC_VECTOR_EXACT: u32 = fennec_abi::EXACT;

/// When a file opened without `FENNEC_OPEN_NO_AUTO_COMPACT` is compacted, and
/// how often it is looked at: a test's few megabytes want a lower floor and
/// a shorter look than an app's.
static AUTO_COMPACT: Mutex<(CompactPolicy, std::time::Duration)> = Mutex::new((
    CompactPolicy {
        ratio: fennec_core::engine::AUTO_COMPACT_RATIO,
        floor: fennec_core::engine::AUTO_COMPACT_FLOOR,
        memory: true,
    },
    fennec_core::engine::AUTO_COMPACT_EVERY,
));

/// Sets the policy the files opened from now on are compacted by, and how
/// often each is looked at.
#[doc(hidden)]
pub fn set_auto_compact(policy: CompactPolicy, every: std::time::Duration) {
    *AUTO_COMPACT.lock().unwrap_or_else(|e| e.into_inner()) = (policy, every);
}

/// What the file open under `handle` holds against what it reads
/// (`Database::garbage`), `None` for no such handle: how a test waits for
/// the thread's compact to have run, rather than for a time.
#[doc(hidden)]
pub fn garbage(handle: u64) -> Option<fennec_core::engine::Garbage> {
    let n = native(handle).ok()?;
    let db = n.db.read().unwrap_or_else(|e| e.into_inner());
    Some(db.garbage())
}

/// The database open under `handle`, for a test to set what the C ABI does
/// not -- a function of its own, the rows a read is pinned from.
#[doc(hidden)]
pub fn database(handle: u64) -> Option<Arc<RwLock<Database>>> {
    native(handle).ok().map(|n| Arc::clone(&n.db))
}

/// An open database.
struct Native {
    /// An `Arc` of its own for the compactor, which holds it weakly.
    db: Arc<RwLock<Database>>,
    /// The thread compacting the file on its own, stopped at the close.
    compactor: Mutex<Option<Compactor>>,
    /// Whether a write waits for its fsync (no `FENNEC_OPEN_NO_SYNC`).
    durable: bool,
    /// Whether it holds a file: a memory database has nothing to sync or
    /// keep a graph in.
    file: bool,
    /// Set under the write lock by `fennec_close`, so a call that found the
    /// handle before the close and takes the lock after it is refused.
    closed: AtomicBool,
    /// The `<file>.lock` held while the file is open (`lock_file`).
    lock: Mutex<Option<FileLock>>,
    /// The sync with a server, once `fennec_sync_start` attached one: then
    /// a write to a synced collection goes through it. Taken before the
    /// database's lock, never after.
    sync: Mutex<Option<fennec_abi::sync::Sync>>,
}

/// The open databases by handle. A number rather than a pointer: a handle
/// used after its close finds nothing and is refused, where a pointer would
/// reach freed memory, and each call holds the database (an `Arc`) for as
/// long as it runs, whatever closes meanwhile. A handle is never given out
/// twice. A `Vec` searched in turn, since an app opens a few.
static HANDLES: Mutex<Vec<(u64, Arc<Native>)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn handles() -> std::sync::MutexGuard<'static, Vec<(u64, Arc<Native>)>> {
    HANDLES.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a call failed with: its code and its JSON.
type Failed = (i32, String);

fn failed(e: &Error) -> Failed {
    (code(e), json::error_to_string(e))
}

/// The boundary's own refusal: its message alone, with no engine error's
/// kind before it.
fn misuse(why: &str) -> Failed {
    let mut text = String::from("{\"kind\":\"error\",\"message\":");
    json::escape_into(&mut text, why);
    text.push('}');
    (FENNEC_MISUSE, text)
}

/// An error's code: its kind, which a binding turns into its own error type
/// without reading the message.
pub fn code(e: &Error) -> i32 {
    match e {
        Error::Type(_) => FENNEC_TYPE,
        Error::NotFound(_) => FENNEC_NOT_FOUND,
        Error::Exists(_) => FENNEC_EXISTS,
        Error::Duplicate(_) => FENNEC_DUPLICATE,
        Error::Corrupt(_) => FENNEC_CORRUPT,
        Error::Query(_) => FENNEC_QUERY,
        Error::Io(_) => FENNEC_IO,
        Error::Plugin(_) => FENNEC_PLUGIN,
        Error::ReadOnly(_) => FENNEC_READ_ONLY,
        Error::Denied(_) => FENNEC_DENIED,
        Error::Unmet(_) => FENNEC_UNMET,
        Error::Quota(_) => FENNEC_QUOTA,
    }
}

fn native(handle: u64) -> Result<Arc<Native>, Failed> {
    handles()
        .iter()
        .find(|(h, _)| *h == handle)
        .map(|(_, n)| n.clone())
        .ok_or_else(|| misuse(&format!("no database is open under handle {handle}")))
}

fn closed() -> Failed {
    misuse("the database was closed")
}

impl Native {
    /// The shared side, past a poisoned lock: a panic is caught at the
    /// boundary, and the database it left is the one every later call reads.
    fn read(&self) -> Result<RwLockReadGuard<'_, Database>, Failed> {
        let db = self.db.read().unwrap_or_else(|e| e.into_inner());
        match self.closed.load(Ordering::Acquire) {
            true => Err(closed()),
            false => Ok(db),
        }
    }

    fn sync_lock(&self) -> std::sync::MutexGuard<'_, Option<fennec_abi::sync::Sync>> {
        self.sync.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The write side, past a poisoned lock as [`Self::read`] is: a block
    /// a panic leaves open between its statements -- `run_text`'s, a
    /// sync's `remake` -- is put back as the lock drops ([`Writing`]),
    /// before the panic is caught at the boundary and the next call takes
    /// the lock. Left open, that call read its writes as landed and ran its
    /// own in it, never landing.
    fn write(&self) -> Result<Writing<'_>, Failed> {
        let db = Writing::take(&self.db);
        match self.closed.load(Ordering::Acquire) {
            true => Err(closed()),
            false => Ok(db),
        }
    }

    /// What the writes made under `db` leave for once it is let go, as a
    /// server's `flush_for` hands it out: on a handle that syncs, their
    /// fsync where they moved the counter (`wrote`); on one that does not,
    /// the buffer's write ([`Self::behind`]).
    fn after(&self, db: &mut Database, wrote: bool) -> Result<Option<Durability>, Error> {
        match self.durable {
            true if wrote => db.flush(),
            true => Ok(None),
            false => Ok(self.behind(db)),
        }
    }

    /// What writes the buffer into the file with no fsync, once it holds
    /// enough to be worth a write (`Database::write_behind`): for writes no
    /// fsync follows, a handle's opened with `FENNEC_OPEN_NO_SYNC` and, on
    /// either kind, what a sync applies from the server. Left to the
    /// appends, the buffer was written under the write lock as it outgrew a
    /// mebibyte, and on macOS a `write` that takes a file's dirty pages past
    /// each 8 MB waits for the disk: a read by id beside texts of 1 000
    /// 128-dim rows waited 2.3-6.6 ms at p99 and up to 61, behind it 1.1-1.4
    /// and 2.4 (`ffi_bench beside`).
    fn behind(&self, db: &mut Database) -> Option<Durability> {
        match self.file {
            true => db.write_behind(),
            false => None,
        }
    }

    /// Runs what [`Self::after`] or [`Self::behind`] handed back, with no
    /// lock held: readers and writers go on while the disk works, and a
    /// write arriving meanwhile finds its bytes covered by this fsync or
    /// the next -- or, written behind, passes over a disk another write
    /// holds, which leaves its bytes to the next. A failure is reported to
    /// the engine, which then refuses every later write as after one it saw
    /// itself.
    fn after_lock(&self, then: Option<Durability>) -> Result<(), Error> {
        let Some(then) = then else {
            return Ok(());
        };
        then().inspect_err(|e| {
            self.db.write().unwrap_or_else(|p| p.into_inner()).fail(e);
        })
    }
}

// ----------------------------------------------------------- the boundary

/// What a caught panic answers as: `FENNEC_PANIC`'s JSON, its message in it.
fn panicked(panic: &(dyn std::any::Any + Send)) -> String {
    let why = panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into());
    let mut text = String::from("{\"kind\":\"error\",\"message\":");
    json::escape_into(&mut text, &format!("internal error: {why}"));
    text.push('}');
    text
}

/// Runs a call under `catch_unwind` and writes what it answered, or failed
/// with, through the out pointers.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
unsafe fn call(
    out: *mut *mut c_char,
    out_len: *mut usize,
    f: impl FnOnce() -> Result<Option<String>, Failed>,
) -> i32 {
    let (code, text) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(text)) => (FENNEC_OK, text),
        Ok(Err((code, text))) => (code, Some(text)),
        Err(panic) => (FENNEC_PANIC, Some(panicked(&*panic))),
    };
    let (ptr, len) = match text.map(CString::new) {
        Some(Ok(c)) => {
            let len = c.as_bytes().len();
            (c.into_raw(), len)
        }
        _ => (std::ptr::null_mut(), 0),
    };
    if out.is_null() {
        if !ptr.is_null() {
            // SAFETY: `ptr` is `CString::into_raw`'s, just above, given to
            // no one: the caller asked for no answer.
            drop(unsafe { CString::from_raw(ptr) });
        }
    } else {
        // SAFETY: `out` is not null, so valid to write one pointer, as this
        // function's contract and fennec.h's (*Pointers and lengths*) say.
        unsafe { *out = ptr };
    }
    if !out_len.is_null() {
        // SAFETY: as for `out`.
        unsafe { *out_len = len };
    }
    code
}

/// Text the caller handed over, read where it lies.
///
/// # Safety
/// `ptr` is null with `len` 0, or valid for `len` bytes.
unsafe fn text<'a>(ptr: *const u8, len: usize, what: &str) -> Result<&'a str, Failed> {
    if ptr.is_null() || len == 0 {
        return match len {
            0 => Ok(""),
            _ => Err(misuse(&format!("{what} is null"))),
        };
    }
    // SAFETY: not null, so valid to read for `len` bytes through the call,
    // as this function's contract and fennec.h's (*Pointers and lengths*)
    // say -- which also bounds `len` by the caller's buffer, below
    // `isize::MAX`. The `&str` is the call's alone: each caller hands it
    // straight to a function whose signature ties it to that call.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) })
        .map_err(|_| misuse(&format!("{what} is not UTF-8")))
}

/// Bytes the caller handed over: the vectors, an event's bytes. A NULL
/// with a length is refused as [`text`] refuses one: read as none through
/// v0.2.0, a stream's piece lost an event a later change's `seq` passed
/// over, and a vector parameter stayed null for a `put` to store.
///
/// # Safety
/// As [`text`].
unsafe fn bytes<'a>(ptr: *const u8, len: usize, what: &str) -> Result<&'a [u8], Failed> {
    match (ptr.is_null(), len) {
        (_, 0) => Ok(&[]),
        (true, _) => Err(misuse(&format!("{what} are null"))),
        // SAFETY: as in [`text`].
        (false, _) => Ok(unsafe { std::slice::from_raw_parts(ptr, len) }),
    }
}

// ------------------------------------------------------------- lifecycle

/// The library's version, NUL-terminated and static: not to be freed.
#[no_mangle]
pub extern "C" fn fennec_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// Opens the file at `path` (made when missing) and writes its handle.
/// `flags`: `FENNEC_OPEN_NO_SYNC`, `FENNEC_OPEN_IN_MEMORY`,
/// `FENNEC_OPEN_NO_AUTO_COMPACT`; any other bit is refused
/// (`FENNEC_MISUSE`), since a flag a later version adds would be a promise
/// this one does not keep, and so is a file named `:memory:`
/// ([`fennec_open_memory`]). A file open already -- under another handle, or
/// by another process, an app extension sharing the app's container -- is
/// refused (`FENNEC_LOCKED`).
///
/// # Safety
/// `path` is valid for `path_len` bytes; `handle` is valid to write; `out`
/// and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_open(
    path: *const u8,
    path_len: usize,
    flags: u32,
    handle: *mut u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        // SAFETY: `path` is null with `path_len` 0 or valid for `path_len` bytes,
        // as this function's contract says.
        let path = unsafe { text(path, path_len, "the path") }?;
        if path.is_empty() || handle.is_null() {
            return Err(misuse("fennec_open needs a path and a handle to write"));
        }
        let h = open_wrapped(path, flags, Box::new(Ok))?;
        // SAFETY: not null, so valid to write a `u64`, as the contract and
        // fennec.h's say.
        unsafe { *handle = h };
        Ok(None)
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// [`fennec_open`] as Rust, the file's sink wrapped before the database
/// takes it (`fs::open_with`): how a test holds or fails the library's
/// writes where the disk would.
#[doc(hidden)]
pub fn open_wrapped(
    path: &str,
    flags: u32,
    wrap: Box<fennec_core::fs::Wrap<'_>>,
) -> Result<u64, (i32, String)> {
    let known = FENNEC_OPEN_NO_SYNC | FENNEC_OPEN_IN_MEMORY | FENNEC_OPEN_NO_AUTO_COMPACT;
    if flags & !known != 0 {
        return Err(misuse(&format!(
            "no fennec_open flag {:#x}",
            flags & !known
        )));
    }
    // SQLite's name for a database in memory, it was a file of that name in
    // the app's directory, and its lock.
    let instead = "fennec_open_memory opens one in memory, `Fennec.memory()` in Swift, Kotlin \
                   and Dart";
    fennec_abi::given::on_disk("fennec_open", path, instead).map_err(|why| misuse(&why))?;
    // Before the open: each named statement the file holds is read back
    // into its tree, its digest checked.
    fennec_ql::install();
    let lock = lock_file(path)?;
    let mapped = flags & FENNEC_OPEN_IN_MEMORY == 0;
    let db = fennec_core::fs::open_with(path, mapped, wrap).map_err(|e| failed(&e))?;
    // What the open removed beside the file, or kept for a lock file beside
    // it (`swept_on_open`), goes unsaid here, as the torn tail it cut does
    // (`cut_on_open`): the library writes no line an app did not ask for --
    // its stderr is the app's -- and `fennec_open` answers a handle, no
    // notes. Saying them is for fennec.h to grow.
    let h = keep(db, flags & FENNEC_OPEN_NO_SYNC == 0, Some(lock));
    if flags & FENNEC_OPEN_NO_AUTO_COMPACT == 0 {
        let n = native(h)?;
        let (policy, every) = *AUTO_COMPACT.lock().unwrap_or_else(|e| e.into_inner());
        let started = Compactor::start_every(&n.db, policy, every);
        *n.compactor.lock().unwrap_or_else(|e| e.into_inner()) = started.ok();
    }
    Ok(h)
}

/// Opens a database held in memory alone, and writes its handle.
///
/// # Safety
/// `handle` is valid to write; `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_open_memory(
    handle: *mut u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        if handle.is_null() {
            return Err(misuse("fennec_open_memory needs a handle to write"));
        }
        // A statement defined here is read back into its tree as one a
        // file holds is: with no reader, an app that never opened a file
        // had each statement it defined marked broken ("its text did not
        // read"), and every call of it refused.
        fennec_ql::install();
        let h = keep(Database::new(), false, None);
        // SAFETY: not null, so valid to write a `u64`, as the contract and
        // fennec.h's say.
        unsafe { *handle = h };
        Ok(None)
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

fn keep(db: Database, durable: bool, lock: Option<FileLock>) -> u64 {
    let file = lock.is_some();
    let n = Arc::new(Native {
        db: Arc::new(RwLock::new(db)),
        compactor: Mutex::new(None),
        durable: durable && file,
        file,
        closed: AtomicBool::new(false),
        lock: Mutex::new(lock),
        sync: Mutex::new(None),
    });
    let h = NEXT.fetch_add(1, Ordering::Relaxed);
    handles().push((h, n));
    h
}

/// `<path>.lock`, held for as long as the file is open: refused as
/// `FENNEC_LOCKED` where it is held already, here or in another process
/// (`fennec_abi::lock`, which `fennec mcp --file` and `fennec-server` take
/// too).
fn lock_file(path: &str) -> Result<FileLock, Failed> {
    fennec_abi::lock::hold(path).map_err(|e| match e {
        fennec_abi::lock::Refused::Held => (
            FENNEC_LOCKED,
            json::error_to_string(&Error::Io(format!(
                "{path} is open already, in this process or another: \
                 two databases over one file corrupt it"
            ))),
        ),
        fennec_abi::lock::Refused::Io(e) => failed(&e.into()),
    })
}

/// Closes the database: waits for the calls in flight, appends each graph
/// that changed since it was last saved -- so the next open restores it
/// rather than link every vector written since -- syncs, and lets the file
/// and its lock go. The handle is refused from then on.
///
/// A graph is saved once the file has grown three times its record since
/// the last save, as a server keeps its graphs: saved at every close, an
/// app that opens and closes often would grow its file by a graph each
/// time; the open links at most that third's vectors.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_close(
    handle: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = {
            let mut hs = handles();
            let at = hs
                .iter()
                .position(|(h, _)| *h == handle)
                .ok_or_else(|| misuse(&format!("no database is open under handle {handle}")))?;
            hs.swap_remove(at).1
        };
        drop(n.sync_lock().take());
        // Stopped before the lock is taken: a compact rewriting the file
        // finishes first, its file in place, rather than be cut off; a
        // rebuild of a worn graph, and a compact still rebuilding its
        // graphs -- every one with a tombstone, worn or not -- give up at
        // their next step, a fraction of a second, the graphs and the file
        // as they stood -- waited out, a close on an app's UI thread as it
        // went to the background waited the seconds a rebuild of 20 000 x
        // 768 takes on a phone.
        drop(n.compactor.lock().unwrap_or_else(|e| e.into_inner()).take());
        let mut db = n.db.write().unwrap_or_else(|e| e.into_inner());
        n.closed.store(true, Ordering::Release);
        let mut result = Ok(());
        if n.file {
            db.set_graph_saves(1, 3);
            result = db
                .save_graphs()
                .and_then(|(_, durable)| durable.map_or(Ok(()), |d| d()))
                .and_then(|_| db.sync());
        }
        // Dropped here, not when the last call holding the `Arc` ends: the
        // file's buffer written, its mapping let go, and the lock with them.
        drop(std::mem::take(&mut *db));
        drop(db);
        drop(n.lock.lock().unwrap_or_else(|e| e.into_inner()).take());
        result.map(|_| None).map_err(|e| failed(&e))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

// ------------------------------------------------------------------ query

/// Runs FennecQL: `text` one or more statements, `params` a JSON array for
/// `$1`, `$2` ... (empty for none), and `vectors` the parameters that are
/// vectors handed over as `f32`s -- for each, its place among the
/// parameters and its length as little-endian `u32`s, then its values,
/// where the JSON holds `null` -- or null. Writes the answer's JSON,
/// `{"kind":"rows"|"affected"|"ok"|"schemas", ...}`, or the error's. An
/// error answering `"exact":[places]` asks for those parameters again as
/// JSON numbers: a json field keeps a list of numbers as written.
///
/// Several statements are one block: their writes land together or not at
/// all, the answer being the last one's.
///
/// # Safety
/// `text`, `params` and `vectors` are null with length 0 or valid for their
/// length; `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_query(
    handle: u64,
    text_ptr: *const u8,
    text_len: usize,
    params_ptr: *const u8,
    params_len: usize,
    vectors_ptr: *const u8,
    vectors_len: usize,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        // SAFETY: `text_ptr` is null with `text_len` 0 or valid for `text_len` bytes,
        // as this function's contract says.
        let sql = unsafe { text(text_ptr, text_len, "the text") }?;
        // SAFETY: `params_ptr` is null with `params_len` 0 or valid for `params_len` bytes,
        // as this function's contract says.
        let params = unsafe { text(params_ptr, params_len, "the parameters") }?;
        // SAFETY: `vectors_ptr` is null with `vectors_len` 0 or valid for `vectors_len` bytes,
        // as this function's contract says.
        let vectors = unsafe { bytes(vectors_ptr, vectors_len, "the vectors") }?;
        match query(&n, sql, params, vectors) {
            (FENNEC_OK, answer) => Ok(Some(answer)),
            failed => Err(failed),
        }
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// [`fennec_query`] as Rust: the code and the answer's JSON.
fn query(n: &Native, sql: &str, params: &str, vectors: &[u8]) -> (i32, String) {
    let r = fennec_abi::prepare(sql, params, vectors)
        .map_err(Stop::from)
        .and_then(|mut p| run(n, &mut p, sql, params, vectors));
    match r {
        Ok(r) => (FENNEC_OK, fennec_abi::answer(&Ok(r))),
        Err(Stop::Failed(f)) => f,
        Err(Stop::Refused(r)) => {
            let code = match &r {
                Refused::Error(e, ..) => code(e),
                Refused::Exact(_) => FENNEC_QUERY,
            };
            (code, fennec_abi::answer(&Err(r)))
        }
    }
}

/// Why [`run`] stopped: the engine refused the statement, as the browser
/// module answers it, or the boundary did -- a closed handle.
enum Stop {
    Refused(Refused),
    Failed(Failed),
}

impl From<Refused> for Stop {
    fn from(r: Refused) -> Stop {
        Stop::Refused(r)
    }
}

impl From<Error> for Stop {
    fn from(e: Error) -> Stop {
        Stop::Refused(Refused::from(e))
    }
}

impl From<Failed> for Stop {
    fn from(f: Failed) -> Stop {
        Stop::Failed(f)
    }
}

fn run(
    n: &Native,
    p: &mut fennec_abi::Prepared,
    sql: &str,
    params: &str,
    vectors: &[u8],
) -> Result<Response, Stop> {
    // A read beside the other reads, and a long one beside the writes too:
    // pinned under the read lock and read with no lock held, as a server
    // reads one (`Database::pin`) -- a text of several reads as one, at the
    // one change the pin stood at. Under the lock an aggregate over a
    // million rows held every write for as long as it ran. A call is a read
    // where its statement reads, asked under the read lock it then runs
    // under: a `drop` and a `create` landing after the question cannot
    // make it a write there.
    let reading = match fennec_abi::read_only(p) {
        true => Some(n.read()?),
        false if p.stmts.iter().any(|s| matches!(s, Statement::Call(_))) => {
            // A synced database runs no named statement, a call that reads
            // among them: asked of the sync first, as `NAMED`, or a call
            // the replica held was answered from its part of the rows and
            // one it did not as a missing statement.
            if let Some(sync) = n.sync_lock().as_ref() {
                sync.claims(&p.stmts)?;
            }
            let db = n.read()?;
            fennec_abi::reads(&db, p).then_some(db)
        }
        false => None,
    };
    if let Some(db) = reading {
        fennec_abi::exact(&db, p, sql, params, vectors)?;
        fennec_abi::checked(&db, p)?;
        // One statement, the read every call of an app's makes, with
        // nothing allocated to ask: a short one is declined in 25 to 40 ns.
        let one;
        let several: Vec<_>;
        let pairs: &[(&Statement, &[Value])] = match p.stmts.as_slice() {
            [s] => {
                one = [(s, &p.params[..])];
                &one
            }
            all => {
                several = all.iter().map(|s| (s, &p.params[..])).collect();
                &several
            }
        };
        if let Some(pin) = db.pin(pairs) {
            drop(db);
            if let Some(r) = pinned(&pin, p) {
                return Ok(r?);
            }
            // One reached for an index the pin left out: every statement
            // again under the lock.
            return Ok(fennec_abi::query(&*n.read()?, p)?);
        }
        return Ok(fennec_abi::query(&db, p)?);
    }
    // A write to a synced collection is the sync's: applied at once, and
    // queued for the server in the same block.
    {
        let mut sync = n.sync_lock();
        if let Some(sync) = sync.as_mut() {
            if sync.claims(&p.stmts)? {
                let mut db = n.write()?;
                fennec_abi::exact(&db, p, sql, params, vectors)?;
                fennec_abi::checked(&db, p)?;
                let r = sync.write(&mut db, p, sql)?;
                let then = n.after(&mut db, true)?;
                drop(db);
                n.after_lock(then)?;
                return Ok(r);
            }
        }
    }
    // A lone `create index` or `compact` is built beside the database, as a
    // server builds it: an HNSW index over 100 000 x 128 held the write lock
    // ~20 s, where reads now wait at most 21 ms (`Database::maintain`).
    if let [stmt] = p.stmts.as_slice() {
        if n.closed.load(Ordering::Acquire) {
            return Err(Stop::Failed(closed()));
        }
        if let Some(built) = Database::maintain(&n.db, stmt) {
            let r = built?;
            // Buffered, the few bytes it appended are the next write's to
            // write behind, not worth taking the write lock again for.
            let durability = match n.durable {
                true => n.write()?.flush()?,
                false => None,
            };
            n.after_lock(durability)?;
            return Ok(r);
        }
    }
    // A text writing many documents -- an import, a page of rows from the
    // app's server -- has them built and encoded under the read lock,
    // beside the app's reads, as a server's `/batch` has them
    // (`Database::prepare`): under the write lock every read waited while
    // they were built. The lists a json field keeps as written are read
    // first, since the documents are built from them; the write lock reads
    // them again only where a write landed meanwhile -- one that changed a
    // schema can change what they need -- and has the documents built again
    // under it where that read anything anew. Built against a schema that
    // moved, a `put` builds its own (`Arc::ptr_eq`, as `/batch`'s).
    // Let go of after the write lock, with the documents the text wrote.
    let mut ready = Prepared::default();
    let mut stale = Prepared::default();
    let mut seen = None;
    if with_pairs(p, Prepared::worth) {
        let db = n.read()?;
        fennec_abi::exact(&db, p, sql, params, vectors)?;
        ready = with_pairs(p, |pairs| db.prepare(pairs));
        seen = Some(db.change_seq());
    }
    let mut db = n.write()?;
    if seen != Some(db.change_seq()) {
        let mut anew = false;
        fennec_abi::exact_noting(&db, p, sql, params, vectors, &mut anew)?;
        if anew {
            stale = std::mem::take(&mut ready);
        }
    }
    let before = db.change_seq();
    // A text of a few documents runs as it always did.
    let r = match seen {
        Some(_) => fennec_abi::execute_ready(&mut db, p, &mut ready),
        None => fennec_abi::execute(&mut db, p),
    };
    // A text holding a compact runs a statement at a time, so one that fails
    // may follow some that wrote: whatever moved the counter is synced.
    let wrote = db.change_seq() != before;
    let then = n.after(&mut db, wrote)?;
    drop(db);
    drop((ready, stale));
    n.after_lock(then)?;
    Ok(r?)
}

/// `f` over the text's statements, each with the parameters, as
/// `Prepared::worth` and `Database::prepare` take them: a text of one
/// statement, which an app's every call is, with nothing allocated.
fn with_pairs<R>(p: &fennec_abi::Prepared, f: impl FnOnce(&[(&Statement, &[Value])]) -> R) -> R {
    match p.stmts.as_slice() {
        [s] => f(&[(s, &p.params[..])]),
        all => f(&all.iter().map(|s| (s, &p.params[..])).collect::<Vec<_>>()),
    }
}

/// [`fennec_abi::query`] over a pin: `None` where a statement reached for an
/// index the pin left out, for the caller to run them all under the lock.
fn pinned(pin: &Pinned, p: &fennec_abi::Prepared) -> Option<Result<Response, Refused>> {
    let several = p.stmts.len() > 1;
    let mut last = Response::Ok(String::from("empty"));
    for (ran, s) in p.stmts.iter().enumerate() {
        match pin.query(s, &p.params)? {
            Ok(r) => last = r,
            Err(e) => return Some(Err(Refused::Error(e, ran, several.then_some(ran), None))),
        }
    }
    Some(Ok(last))
}

// ---------------------------------------------------------------- changes

/// What has changed since `since`, as the browser module answers it:
/// `{"seq":N,"horizon":M,"collections":["a","b"]}`, `collections` null when
/// it cannot be told which -- everything is stale then. A live query asks
/// it once after a burst of writes, with the `seq` it last saw.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_changes(
    handle: u64,
    since: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        let db = n.read()?;
        Ok(Some(fennec_abi::changes(&db, since)))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

// ----------------------------------------------------------------- schema

/// The schema modes `fennec_schema` takes.
pub const FENNEC_SCHEMA_PLAN: u32 = 0;
pub const FENNEC_SCHEMA_APPLY: u32 = 1;
pub const FENNEC_SCHEMA_FOLLOW: u32 = 2;
pub const FENNEC_SCHEMA_DESCRIBE: u32 = 3;

/// The database and a schema declared in code -- `text` the description
/// every SDK's declarations compile to (`fennec_core::declared`), with its
/// migrations -- as the browser module compares them: `FENNEC_SCHEMA_PLAN`
/// says what an apply would do and writes nothing, `FENNEC_SCHEMA_APPLY`
/// runs the migrations not yet recorded and applies what only adds, one
/// block, and `FENNEC_SCHEMA_FOLLOW` compares a database another owns.
/// Writes `{"kind":"schema","applied":..,"ran":..,"migrations":[..],
/// "statements":[..],"refusals":[..]}`. `FENNEC_SCHEMA_DESCRIBE` ignores
/// `text` and writes the database's own schema as a description, what an
/// SDK makes its declarations from.
///
/// # Safety
/// `text` is null with length 0 or valid for its length, and anything under
/// `FENNEC_SCHEMA_DESCRIBE`, which reads it not at all; `out` and `out_len`
/// are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_schema(
    handle: u64,
    text_ptr: *const u8,
    text_len: usize,
    mode: u32,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        // Before the text is read: fennec.h says this mode leaves it
        // unread, so a caller may hand it anything. Read as UTF-8 first, a
        // pointer to nothing with a length was a slice of memory not there.
        if mode == FENNEC_SCHEMA_DESCRIBE {
            return Ok(Some(fennec_abi::describe(&*n.read()?, false)));
        }
        // SAFETY: under every mode but `FENNEC_SCHEMA_DESCRIBE`, answered
        // above, `text_ptr` is null with `text_len` 0 or valid for
        // `text_len` bytes, as this function's contract says.
        let request = unsafe { text(text_ptr, text_len, "the description") }?;
        let outcome = match mode {
            FENNEC_SCHEMA_FOLLOW => fennec_abi::follow(&*n.read()?, request),
            FENNEC_SCHEMA_PLAN | FENNEC_SCHEMA_APPLY => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                let mut db = n.write()?;
                let before = db.change_seq();
                let r =
                    fennec_abi::schema(&mut db, request, mode == FENNEC_SCHEMA_APPLY, Some(now));
                let wrote = db.change_seq() != before;
                let then = n.after(&mut db, wrote).map_err(|e| failed(&e))?;
                drop(db);
                n.after_lock(then).map_err(|e| failed(&e))?;
                r
            }
            _ => return Err(misuse(&format!("no schema mode {mode}"))),
        };
        outcome.map(|o| Some(o.json())).map_err(|e| failed(&e))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

// ------------------------------------------------------------- durability

/// Makes every write so far durable: written and fsynced, the fsync with no
/// lock held. What a handle opened with `FENNEC_OPEN_NO_SYNC` calls when
/// its writes must last.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_sync(
    handle: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        let durability = n.write()?.flush().map_err(|e| failed(&e))?;
        n.after_lock(durability).map_err(|e| failed(&e))?;
        Ok(None)
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// Hands the buffered writes to the system with no fsync: they outlive the
/// app being killed, not the device losing power. Microseconds, where an
/// fsync is milliseconds: what an app does as it goes to the background.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_flush(
    handle: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        let mut db = n.write()?;
        db.write_out().map_err(|e| failed(&e))?;
        Ok(None)
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// Writes the file anew as an image of the database, graphs and all, so the
/// next open links nothing and reads no superseded record. Holds the write
/// lock while it writes.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_checkpoint(
    handle: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        let mut db = n.write()?;
        db.checkpoint().map_err(|e| failed(&e))?;
        Ok(None)
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// Builds the hash, text, ordered and sparse indexes an open leaves for
/// their first read: those `only` names -- collections and
/// `collection.field`s by commas -- or, empty, every one. Each under the
/// read lock on its own, so reads go on beside it and a write waits out one
/// index at most; a binding calls it off the main thread after the open,
/// so the first search does not build its index (a `@text` index of
/// 100 000 products: 141 ms). Writes `{"built":N}`.
///
/// # Safety
/// `only` is null with length 0 or valid for its length; `out` and
/// `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_warm(
    handle: u64,
    only_ptr: *const u8,
    only_len: usize,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        // SAFETY: `only_ptr` is null with `only_len` 0 or valid for
        // `only_len` bytes, as this function's contract says.
        let only: Vec<String> = unsafe { text(only_ptr, only_len, "the indexes") }?
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let todo = n.read()?.unbuilt_indexes(&only);
        for (c, f, kind) in &todo {
            n.read()?.warm_index(c, f, *kind).map_err(|e| failed(&e))?;
        }
        Ok(Some(format!("{{\"built\":{}}}", todo.len())))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

// ------------------------------------------------------------------- sync

/// What `fennec_sync_feed` is told: nothing (it hands back what is due), an
/// answer to a request, a stream's status, a piece of its body or its end, a
/// timer run out, or a signal.
pub const FENNEC_SYNC_POLL: u32 = 0;
pub const FENNEC_SYNC_RESPONSE: u32 = 1;
pub const FENNEC_SYNC_OPENED: u32 = 2;
pub const FENNEC_SYNC_BYTES: u32 = 3;
pub const FENNEC_SYNC_CLOSED: u32 = 4;
pub const FENNEC_SYNC_TIMER: u32 = 5;
pub const FENNEC_SYNC_SIGNAL: u32 = 6;

/// Makes the database a replica that syncs with a server: `config` is
/// `{"url":..,"token":..,"seed":"<32 hex digits>","shapes":[{collection,
/// where?, select?, key?}]}`, no member beside them, and `seed` from the
/// platform's secure random source, new at each start: the keys the writes
/// are sent under come from it, and one used twice gives a new write an old
/// one's key, which the server answers as made. The sync's own
/// collections are made, and what they kept read. Writes the first
/// actions to perform, a JSON array (`fennec_abi::sync`). From here on a
/// write to a synced collection through `fennec_query` is applied at once
/// and queued for the server.
///
/// # Safety
/// `config` is valid for `config_len` bytes; `out` and `out_len` are null or
/// valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_sync_start(
    handle: u64,
    config: *const u8,
    config_len: usize,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        // SAFETY: `config` is null with `config_len` 0 or valid for `config_len` bytes,
        // as this function's contract says.
        let config = unsafe { text(config, config_len, "the configuration") }?;
        let mut slot = n.sync_lock();
        if slot.is_some() {
            return Err(misuse("the database syncs already"));
        }
        let mut db = n.write()?;
        let mut sync = fennec_abi::sync::Sync::start(&mut db, config).map_err(|e| failed(&e))?;
        let actions = sync.actions();
        *slot = Some(sync);
        Ok(Some(actions))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// Tells the sync what happened, and writes the actions now due: `kind` one
/// of the `FENNEC_SYNC_*`, `id` the request, stream or timer it is about,
/// `status` a response's (0: no answer, `bytes` saying why), `seq` the
/// response's `Fennec-Seq` (0 for none), `bytes` a body, a piece of a stream,
/// why it ended, or a signal's JSON (`{"online":bool}`, `{"token":..}`,
/// `{"stop":true}`).
///
/// # Safety
/// `bytes` is null with length 0 or valid for `len`; `out` and `out_len`
/// are null or valid to write.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn fennec_sync_feed(
    handle: u64,
    kind: u32,
    id: u64,
    status: i32,
    seq: u64,
    bytes_ptr: *const u8,
    len: usize,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        // SAFETY: `bytes_ptr` is null with `len` 0 or valid for `len` bytes,
        // as this function's contract says.
        let body = unsafe { bytes(bytes_ptr, len, "the bytes") }?;
        let mut slot = n.sync_lock();
        let Some(sync) = slot.as_mut() else {
            return Err(misuse(
                "the database does not sync: fennec_sync_start first",
            ));
        };
        let utf8 = || String::from_utf8_lossy(body);
        let status = status.clamp(0, u16::MAX as i32) as u16;
        let mut behind = None;
        if kind != FENNEC_SYNC_POLL {
            let mut db = n.write()?;
            match kind {
                FENNEC_SYNC_RESPONSE => sync.response(&mut db, id, status, seq, &utf8()),
                FENNEC_SYNC_OPENED => sync.opened(&mut db, id, status, &utf8()),
                FENNEC_SYNC_BYTES => sync.bytes(&mut db, id, body),
                FENNEC_SYNC_CLOSED => sync.closed(&mut db, id, &utf8()),
                FENNEC_SYNC_TIMER => sync.timer(&mut db, id),
                FENNEC_SYNC_SIGNAL => sync.signal(&mut db, &utf8()).map_err(|e| failed(&e))?,
                _ => return Err(misuse(&format!("no sync event of kind {kind}"))),
            }
            // What the server sent -- a seed of thousands of rows among it --
            // is fsynced by nothing on either kind of handle, so its buffer
            // is written behind the lock as a buffered write's is.
            behind = n.behind(&mut db);
        }
        let actions = sync.actions();
        drop(slot);
        // A failure is the engine's from then on: the next write is refused,
        // and the sync says so as it meets it. The actions go back all the
        // same, or a binding would never perform them.
        let _ = n.after_lock(behind);
        Ok(Some(actions))
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// The sync's state:
/// `{"state":"online"|"offline"|"catching_up","pending":N,"error":null|
/// {"message":..,"status":N},"shapes":[{"collection","cursor","seeded","connected"}]}`.
///
/// # Safety
/// `out` and `out_len` are null or valid to write.
#[no_mangle]
pub unsafe extern "C" fn fennec_sync_status(
    handle: u64,
    out: *mut *mut c_char,
    out_len: *mut usize,
) -> i32 {
    let answer = || {
        let n = native(handle)?;
        let slot = n.sync_lock();
        match slot.as_ref() {
            Some(sync) => Ok(Some(sync.status())),
            None => Err(misuse(
                "the database does not sync: fennec_sync_start first",
            )),
        }
    };
    // SAFETY: `out` and `out_len` are null or valid to write, as this
    // function's contract and fennec.h's (*Pointers and lengths*) say.
    unsafe { call(out, out_len, answer) }
}

/// Frees text the library handed out.
///
/// # Safety
/// `s` is null, or text a call wrote through its out pointer, freed once.
#[no_mangle]
pub unsafe extern "C" fn fennec_free_string(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: as the contract says, `s` is text a call wrote through its
        // out pointer -- `CString::into_raw`'s, in `call` -- freed once.
        drop(unsafe { CString::from_raw(s) });
    }
}

// A release holds no simulation: under `--cfg fennec_sim` the clocks and
// the index maps' hasher are a simulator's (`fennec_core::time::sim`,
// `fennec_core::maps::Keys`). A cfg reaches rustc from RUSTFLAGS,
// CARGO_ENCODED_RUSTFLAGS, a target's rustflags or build.rustflags alike,
// so the crate refuses it here, whichever set it. Above the tests, so
// that no line a panic's location names moves.
#[cfg(fennec_sim)]
compile_error!("fennec-ffi is never built with --cfg fennec_sim, a simulation's build");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_a_code_of_its_own() {
        let all = [
            Error::Type(String::new()),
            Error::NotFound(String::new()),
            Error::Exists(String::new()),
            Error::Duplicate(String::new()),
            Error::Corrupt(String::new()),
            Error::Query(String::new()),
            Error::Io(String::new()),
            Error::Plugin(String::new()),
            Error::ReadOnly(String::new()),
            Error::Denied(String::new()),
        ];
        let codes: Vec<i32> = all.iter().map(code).collect();
        assert_eq!(codes, (1..=10).collect::<Vec<_>>());
        assert_eq!(code(&Error::Unmet(String::new())), FENNEC_UNMET);
        assert_eq!(code(&Error::Quota(String::new())), FENNEC_QUOTA);
    }

    /// A panic comes back as a code and its message, never across the
    /// boundary.
    #[test]
    fn a_panic_stops_at_the_boundary() {
        let (mut out, mut len) = (std::ptr::null_mut(), 0);
        // SAFETY: both out pointers are locals', alive across the call.
        let code = unsafe { call(&mut out, &mut len, || panic!("a bug")) };
        assert_eq!(code, FENNEC_PANIC);
        // SAFETY: `call` wrote a NUL-ended `CString` into `out`.
        let text = unsafe { std::ffi::CStr::from_ptr(out) }
            .to_str()
            .unwrap()
            .to_string();
        // SAFETY: the text `call` wrote, freed once.
        unsafe { fennec_free_string(out) };
        assert_eq!(
            text,
            r#"{"kind":"error","message":"internal error: a bug"}"#
        );
        assert_eq!(len, text.len());
    }
}
