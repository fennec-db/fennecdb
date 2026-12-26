//! When writes reach the disk, and what a shutdown signal does.
//!
//! - Writes are pushed to disk periodically by the background syncer, or
//!   after each write ([`SyncPolicy`]); the fsync runs outside the
//!   exclusive lock, so readers are not held up by the disk.
//! - On `SIGINT`, `SIGTERM` or `SIGHUP`, or a Windows console's event, a
//!   final `sync` runs, then -- when there is a vector index -- a
//!   checkpoint, each graph that changed appended to the file: else every
//!   restart would link the HNSW graph again.
//! - Under `--exit-on-stdin-close` the end of stdin starts that same
//!   shutdown ([`exit_on_stdin_close`]), and so does a failure of what runs
//!   beside the database ([`stop_with`]): every way a server stops sets
//!   one flag, and the syncer that sees it is the only thing that exits.

use crate::exit::{self, Code};
use fennec_core::prelude::*;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// Whether a shutdown signal arrived. The signal handler writes only this
/// atomic; the syncer thread sees it and performs the final `sync`.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// The code the shutdown exits with: [`Code::Ok`], or the first
/// [`stop_with`] gave.
static EXIT_CODE: AtomicI32 = AtomicI32::new(Code::Ok as i32);

/// How often a syncer looks at the shutdown flag, whatever its interval.
/// Sleeping the whole interval first, `--sync 5000` exited 5 s after its
/// stdin closed, holding `<file>.lock` against the app's next open of the
/// file, and `--sync 60000` would have let docker's SIGKILL, 10 s after
/// its SIGTERM, come before the final sync.
pub const LOOK: Duration = Duration::from_millis(200);

/// Waits out one interval of a syncer, `every`, from now: `true` once it
/// has passed, `false` as soon as `stop` is set, which it looks at every
/// [`LOOK`] meanwhile and once more at the end. The interval is counted
/// from the call, after the last pass's work, as a plain sleep counted it,
/// so the flushes come as often as they did.
pub fn wait_tick(every: Duration, stop: &AtomicBool) -> bool {
    let due = Instant::now() + every;
    loop {
        std::thread::sleep(due.saturating_duration_since(Instant::now()).min(LOOK));
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        if Instant::now() >= due {
            return true;
        }
    }
}

/// When writes are pushed to disk.
///
/// fennecdb does not `fsync` on every write; writes accumulate in a 1 MB
/// buffer. On the server side that has to be tied to a *policy*, otherwise
/// nothing reaches the disk until the buffer fills.
#[derive(Clone, Copy, PartialEq)]
pub enum SyncPolicy {
    /// Only on shutdown. The fastest, the least durable.
    Off,
    /// `fsync` after every write statement. The most durable, the slowest.
    Always,
    /// Periodic: at most one interval's worth of writes is at risk.
    Interval(Duration),
}

impl SyncPolicy {
    /// `off` | `always` | `<ms>`, 1 at least: 0 reads as no delay, and was
    /// the tick a syncer takes with no interval, 200 ms.
    pub fn parse(s: &str) -> std::result::Result<SyncPolicy, String> {
        match s {
            "off" | "none" => Ok(SyncPolicy::Off),
            "always" | "on" => Ok(SyncPolicy::Always),
            ms => match ms.parse::<u64>() {
                Ok(0) => Err(format!(
                    "--sync expects off | always | <ms>, 1 at least, got `{ms}`: `always` \
                     answers a write once it is on disk"
                )),
                Ok(n) => Ok(SyncPolicy::Interval(Duration::from_millis(n))),
                Err(_) => Err(format!("--sync expects off | always | <ms>, got `{ms}`")),
            },
        }
    }

    /// How the startup line names it.
    pub fn describe(&self) -> String {
        match self {
            SyncPolicy::Off => "on shutdown".to_string(),
            SyncPolicy::Always => "every write".to_string(),
            SyncPolicy::Interval(d) => format!("{} ms", d.as_millis()),
        }
    }

    /// How often the syncer looks: the interval, or often enough to notice
    /// a shutdown signal when there is none.
    pub fn tick(&self) -> Duration {
        match self {
            SyncPolicy::Interval(d) if !d.is_zero() => *d,
            _ => Duration::from_millis(200),
        }
    }
}

/// Catches `SIGINT`/`SIGTERM`/`SIGHUP`; the handler only writes an atomic
/// (signal-safe), the real `sync` happens in the syncer thread. Installed
/// before the line saying the server listens: a supervisor that sends
/// SIGTERM as soon as it reads that line would otherwise stop it by the
/// default action, with no final sync. Windows: the console's events.
// `signal`: SIGINT's and SIGTERM's handlers.
#[allow(unsafe_code)]
#[cfg(not(windows))]
pub fn install_signal_handlers() {
    // libc's `signal` function, declared directly so as not to add a
    // dependency. SIGINT=2, SIGTERM=15, SIGHUP=1.
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    extern "C" fn on_signal(_sig: i32) {
        SHUTDOWN.store(true, Ordering::SeqCst);
    }
    // SAFETY: `on_signal` is an `extern "C" fn(i32)`, the `void (*)(int)`
    // `signal` takes as its address, and lives as long as the process; it
    // stores to an atomic and nothing else, which is async-signal-safe.
    // The numbers are signals every Unix has; no memory is passed.
    unsafe {
        for sig in [1, 2, 15] {
            signal(sig, on_signal as *const () as usize);
        }
    }
}

/// Whether a shutdown signal has arrived.
pub fn shutdown_requested() -> bool {
    SHUTDOWN.load(Ordering::SeqCst)
}

/// Starts the shutdown a signal starts, from inside the process. It sets
/// the flag the signal handler sets and nothing else, so the syncer that
/// sees it runs the one final sync, checkpoint and exit: a second way
/// down of its own would be a second place to keep the write lock held
/// to the exit, and a `--dir` node's tenants and `--follow`'s follower
/// would each have to be taught it.
pub fn request_shutdown() {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

/// [`request_shutdown`] for a failure: what runs beside the database -- the
/// listener, `--follow`'s mirror, a thread the start could not make --
/// stopped, and the server goes down the one shutdown and exits with
/// `code`, the first given. Exiting where it failed would cut short a
/// shutdown already under way, its sync among what was cut, and skip the
/// sync of one that was not.
pub fn stop_with(code: Code) {
    exit_with(code);
    request_shutdown();
}

/// [`stop_with`] a failure, for what `fennec_http` runs beside the
/// database and hands a way to stop the server -- the scheduler, a file's
/// and a node's: their end is [`Code::Failed`], decided here, not there.
pub fn stop_failed() {
    stop_with(Code::Failed);
}

/// The exit code alone, for a thread a shutdown may already be waiting on:
/// it stores the code before it lets the wait go, and only then asks for
/// the shutdown, so the exit cannot come before the code (`mirror`).
pub fn exit_with(code: Code) {
    let ok = Code::Ok as i32;
    let _ = EXIT_CODE.compare_exchange(ok, code as i32, Ordering::SeqCst, Ordering::SeqCst);
}

/// Whether the server got as far as serving: its HTTP thread started.
static SERVED: AtomicBool = AtomicBool::new(false);

/// Marks the server as serving, once its HTTP thread is started. A shutdown
/// before it writes no checkpoint ([`checkpoints`]).
///
/// The caller reads [`shutdown_requested`] before it starts that thread and
/// marks nothing if a stop was already asked for -- stdin already closed,
/// the app gone while a standby's tenants opened -- since that start never
/// served. Read after, the flag could be a supervisor's answer to the
/// thread's own `listening on` line: beside 16 busy loops 1 SIGTERM in 200
/// came between the line and the mark, and a server that had served exited
/// with no checkpoint.
pub fn serving() {
    SERVED.store(true, Ordering::SeqCst);
}

/// Whether [`serving`] was reached.
pub fn served() -> bool {
    SERVED.load(Ordering::SeqCst)
}

/// Whether the shutdown writes a checkpoint: only after the server served,
/// and only when it stops as asked, exit code 0. A checkpoint rewrote the
/// whole file then: a start that failed after the open rewrote a file of
/// 100 000 vectors at each try a supervisor's restarts made, 26.4 MB
/// growing to 29.3 over three, each graph a part of one; and a `--follow`
/// server whose PostgreSQL refused it at the start served first, so it
/// rewrote its file at each try too. It appends each graph that changed
/// now, the whole graph a record, which such tries would add up as well.
/// The graphs `link::keep` appends as they change keep the next open's
/// linking short without one.
pub fn checkpoints() -> bool {
    served() && exit_code() == Code::Ok
}

/// The code the shutdown exits with: [`Code::Ok`] unless [`stop_with`]
/// gave another.
pub fn exit_code() -> Code {
    Code::of(EXIT_CODE.load(Ordering::SeqCst)).unwrap_or(Code::Failed)
}

/// `--exit-on-stdin-close`: a thread that reads stdin until it ends -- the
/// other end of the pipe closed, or a read failed -- and then starts the
/// shutdown SIGTERM starts.
///
/// For a parent that holds a pipe on the server's stdin, an app opening a
/// file in it. A parent that is killed (`kill -9`, a crash) sends no
/// signal, and its server went on running with nobody to answer, holding
/// `<file>.lock`: the file could not be opened again until something
/// reaped it. However a process ends, the kernel closes its descriptors,
/// so the pipe's end comes where the signal does not. Watching the
/// parent's pid instead is a poll, late by its interval and fooled by a
/// pid used again, and macOS has no parent-death signal (Linux's
/// `PR_SET_PDEATHSIG`).
///
/// What arrives on stdin is read into one fixed buffer and dropped: nothing
/// here wants it, and a parent writing to a pipe nobody read would block
/// once the pipe filled. Read from a terminal, a job sent to the background
/// would be stopped whole by `SIGTTIN`, its lock held, so the flag refuses
/// one (`main`). `/dev/null`, or a stdin closed before the start, ends at
/// once, and the server with it. A stdin handed over non-blocking answers
/// `WouldBlock` while the pipe is open and empty, which is no end: it is
/// asked again every [`LOOK`], as a syncer looks at the flag.
pub fn exit_on_stdin_close() -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("fennec-stdin".into())
        .spawn(|| {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 4096];
            let ended = loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break None,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(LOOK)
                    }
                    Err(e) => break Some(e),
                }
            };
            // The flag first: the line is only what the log says of it.
            request_shutdown();
            match ended {
                None => fennec_http::log!("stdin closed: shutting down"),
                Some(e) => fennec_http::log!("stdin could not be read ({e}): shutting down"),
            }
        })
        .map(|_| ())
}

/// The flag a shutdown signal sets, for a thread of the server's that has
/// to stop with it: `--follow`'s follower stops at it, with every change it
/// applied on disk and confirmed to PostgreSQL.
pub fn shutdown_flag() -> &'static AtomicBool {
    &SHUTDOWN
}

/// How long a shutdown waits for the answers of the requests it ends
/// (`Fennec-Wait`) to be written.
pub const HELD_GRACE: Duration = Duration::from_secs(2);

/// What runs before the shutdown's sync and checkpoint, given the moment
/// the shutdown began.
type Before = Box<dyn FnOnce(Instant) + Send>;
static BEFORE_SHUTDOWN: std::sync::Mutex<Vec<Before>> = std::sync::Mutex::new(Vec::new());

/// Runs `f` once a shutdown signal has arrived, before the final sync and
/// checkpoint: the follower's thread is waited for there, so that the
/// checkpoint holds what it applied last. It is given the moment the
/// shutdown began, so that a wait for what began stopping then -- the
/// follower, which looks at the same flag -- counts from there rather than
/// after the waits before it.
pub fn before_shutdown(f: impl FnOnce(Instant) + Send + 'static) {
    BEFORE_SHUTDOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Box::new(f));
}

fn read_lock(db: &RwLock<Database>) -> RwLockReadGuard<'_, Database> {
    db.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock(db: &RwLock<Database>) -> RwLockWriteGuard<'_, Database> {
    db.write().unwrap_or_else(|e| e.into_inner())
}

/// The periodic syncer and the shutdown hook of a server over one file, on
/// the calling thread: it returns only through the shutdown's
/// `process::exit`. A `--dir` node runs its own loop over its tenants.
pub fn run_syncer(db: Arc<RwLock<Database>>, policy: SyncPolicy, checkpoint: bool) -> ! {
    let tick = policy.tick();
    loop {
        if !wait_tick(tick, &SHUTDOWN) {
            shutdown(&db, checkpoint);
        }
        if !matches!(policy, SyncPolicy::Interval(_)) {
            continue;
        }
        // No need to take the lock when nothing is dirty: idle passes must
        // not block the readers. After a storage error nothing is ever clean
        // again, and every pass would log the same error; the writes that
        // follow are refused by the engine and say it themselves.
        let pending = {
            let g = read_lock(&db);
            g.is_dirty() && g.failure().is_none()
        };
        // The flush takes the exclusive lock, the fsync does not: a reader
        // arriving while the disk works is not held up by it.
        if pending {
            let flushed = write_lock(&db).flush();
            match flushed {
                Ok(Some(durability)) => {
                    if let Err(e) = durability() {
                        fennec_http::log!("sync error: {e}");
                        write_lock(&db).fail(&e);
                    }
                }
                Ok(None) => {}
                Err(e) => fennec_http::log!("sync error: {e}"),
            }
        }
    }
}

/// The final `sync`, an optional checkpoint, exit.
///
/// The exclusive lock is *held until exit*. Releasing it before exiting
/// meant a write accepted between `sync` and `exit` could look successful to
/// the client and never reach the disk; the window was small but silent.
fn shutdown(db: &Arc<RwLock<Database>>, checkpoint: bool) -> ! {
    let began = Instant::now();
    // A rebuild of a worn graph beside the queries, and a compact still
    // rebuilding its graphs, give up at their next step: let run, one spent
    // every core through the grace periods, the sync and the checkpoint
    // below, and then waited for the lock kept to the exit for good.
    fennec_http::held::let_go(db);
    // On Windows, where a close, a user's logoff or the system's shutdown
    // ends the process 5 s after, what was acknowledged is synced before
    // each wait below (`windows::sync_first`, docs/design/windows.md, 4).
    #[cfg(windows)]
    windows::sync_first(db);
    // Claims held until a job comes (`Fennec-Wait`) are answered first, with
    // the nothing they found: left held, each was cut off with the process
    // and its worker learned of the shutdown from a broken connection.
    fennec_http::waits::end_all(HELD_GRACE);
    // Then every TLS connection ends from its own thread with its
    // `close_notify`, a stream woken to: cut by the exit with a TCP end
    // alone, a TLS client read each as cut short.
    fennec_http::conn::end_all(fennec_http::conn::END_GRACE);
    let before = std::mem::take(&mut *BEFORE_SHUTDOWN.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(windows)]
    windows::sync_first(db);
    for f in before {
        f(began);
    }
    let mut g = write_lock(db);
    // A storage error met before the stop is met again by this sync, which
    // tries nothing: writes the syncer flushed and could not fsync wait for
    // none, and were said to be no pending ones.
    let said = if !g.is_dirty() && g.failure().is_none() {
        "no pending writes"
    } else if let Err(e) = g.sync() {
        fennec_http::log!("sync error: {e}");
        // A failure's code, which a supervisor reads: exited 0, the stop was
        // a clean one over writes no disk holds.
        exit_with(Code::Failed);
        "the last writes are not on disk"
    } else if g.image_side().is_none() {
        // No file of its own: nothing was pushed anywhere.
        "the database was in memory, and its writes go with it"
    } else {
        "writes were pushed to disk"
    };
    fennec_http::log!("\nshutting down: {said}");

    // The checkpoint comes *after* the `sync` and only buys anything when
    // there is a vector index: each graph that changed since it last
    // reached the file is appended to it (`keep_graphs`), and the next open
    // restores it from there. It rewrote the file as an image once, which
    // took every record after the last image out of it: a replica or an
    // archive behind the stop was sent a whole image at the next start,
    // whatever times `<file>.times` kept, where the records it lacked go
    // out as records now. If we are killed meanwhile (docker stop timeout,
    // cgroup OOM) the data is already on disk and only the graph is lost,
    // its last record restored on open and the vectors after it linked;
    // a record cut short is cut off the file.
    // A start that never served writes none, nor a failure ([`checkpoints`]).
    if checkpoint && g.stats().iter().any(|s| !s.vector_indexes.is_empty()) {
        if !checkpoints() {
            fennec_http::log!(
                "no checkpoint: the server {}",
                if served() {
                    "stops on a failure"
                } else {
                    "stopped before it served"
                }
            );
        } else {
            match g.keep_graphs() {
                Ok(0) => fennec_http::log!("checkpoint written: every HNSW graph was in the file"),
                Ok(n) => {
                    fennec_http::log!("checkpoint written: {n} HNSW graph(s) appended to the file")
                }
                Err(e) => fennec_http::log!("could not write the checkpoint: {e}"),
            }
        }
    }
    // The file synced and its sync log removed, which the database's drop
    // did and the exit, holding the lock, never runs: every clean stop left
    // the log beside the file (Linux, `synclog.rs`).
    g.close_log();
    exit::now(exit_code());
}

// Below the code a Unix build compiles, so its lines -- a panic's location
// among them -- stay where they were (docs/design/windows.md, 7l).
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{before_the_deadline, install_signal_handlers};

#[cfg(test)]
mod tests {
    use super::*;

    /// A tick comes no sooner than its interval, as the sleep it replaced
    /// did: the flushes of `--sync <ms>` are as far apart as they were.
    #[test]
    fn a_tick_comes_no_sooner_than_its_interval() {
        let started = Instant::now();
        assert!(wait_tick(
            Duration::from_millis(450),
            &AtomicBool::new(false)
        ));
        assert!(started.elapsed() >= Duration::from_millis(450));
    }

    /// A shutdown asked for in the middle of a long interval is seen long
    /// before its end: the bound is the interval it stands against, half of
    /// it, not the 200 ms it is looked at by.
    #[test]
    fn a_shutdown_is_seen_long_before_a_long_interval_ends() {
        let stop = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&stop);
        let started = Instant::now();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            setter.store(true, Ordering::SeqCst);
        });
        assert!(!wait_tick(Duration::from_secs(60), &stop));
        assert!(started.elapsed() < Duration::from_secs(30));
        t.join().unwrap();
    }
}
