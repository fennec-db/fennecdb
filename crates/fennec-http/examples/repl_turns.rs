//! What a copy's landing of a message and a primary's stream's turns cost,
//! in instructions: `make instr-compare PKG=fennec-http EXAMPLE=repl_turns
//! MODES=land,send` (`cargo run --release -p fennec-http --example
//! repl_turns -- MODE [N] [ROWS]`), one mode a process. A primary and a
//! copy in one process, over loopback; N messages (1 000 unless given),
//! each a `W` of one record, a `put` of ROWS rows (100).
//!
//!   * `land`: a copy's follower landing N `W` messages -- its reads, the
//!     apply, the times handed to its own feed, its state -- as a server's
//!     replica takes them (`replication::open`, no fsync a message). The
//!     stream is a primary's, recorded first, one write a message, and
//!     played back from a listener of this example's own once the copy
//!     holds what came before.
//!   * `send`: a primary's stream sending N writes, one `W` each as it
//!     reaches the disk under `--sync always`, to a client reading them off
//!     as a copy's socket does: the turns, and the wakes between the
//!     stream and the writes waiting for it.
//!
//! The figure is a message's: `a request: <n> instructions`, which
//! `tools/instr/compare.py` reads. It is the process's count
//! (`proc_pid_rusage`) over the messages alone -- each mode's setup, its
//! threads' start and its end left out -- less what the example's own
//! threads retired meanwhile (`PROC_PIDTHREADCOUNTS`): the main thread's,
//! the playback's and the client's. So `land` counts the follower and
//! `send` the stream. Counted whole, `send` held the writer's apply and
//! `F_FULLFSYNC` too, the kernel's part of which moved its figure by
//! 36 000 to 151 000 instructions a message from one run to the next, ten
//! times what a stream's turn costs; the writer's own count is printed
//! beside it. The counts are macOS's; elsewhere it prints the nanoseconds
//! alone. The perf gate counts the two steps alone, with no socket or
//! thread, on every pull request (`examples/gate.rs`'s `repl-land` and
//! `repl-send`); this counts them as a server runs them, over loopback
//! (`docs/design/replication.md`, *The follower's steps and the stream's
//! turn*).

use fennec_core::prelude::*;
use fennec_http::replication::{self, fresh_id, Follower, Replication};
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

const TOKEN: &str = "t";

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "land".into());
    let n: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(1000);
    let rows: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(100);
    let dir = std::env::temp_dir().join(format!("fennec-repl-turns-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = primary(&dir, rows);
    let (counted, besides) = match mode.as_str() {
        "land" => land(&dir, &p, n),
        "send" => send(&p, n),
        other => panic!("no mode {other}: land or send"),
    };
    println!("mode {mode}, {n} messages of {rows} rows");
    println!("ns a message {:.0}", counted.ns / n as f64);
    if let Some((i, c)) = counted.figure() {
        println!(
            "a request: {:.1} instructions, {:.1} cycles",
            i / n as f64,
            c / n as f64
        );
    }
    if let Some(line) = besides {
        println!("{line}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- the counts

/// Instructions and cycles retired.
type Retired = (u64, u64);

/// A window over the messages: the process's count, and the example's own
/// threads' (`ours`), at its start and at its end.
struct Counted {
    ns: f64,
    process: Option<(Retired, Retired)>,
    ours: Vec<Option<(Retired, Retired)>>,
}

impl Counted {
    /// The process's instructions and cycles over the window less those of
    /// the example's own threads.
    fn figure(&self) -> Option<(f64, f64)> {
        let ((i0, c0), (i1, c1)) = self.process?;
        let (mut i, mut c) = ((i1 - i0) as f64, (c1 - c0) as f64);
        for t in &self.ours {
            let ((i0, c0), (i1, c1)) = (*t)?;
            i -= (i1 - i0) as f64;
            c -= (c1 - c0) as f64;
        }
        Some((i, c))
    }

    /// The instructions the `k`th of the example's threads retired.
    fn ours(&self, k: usize) -> Option<u64> {
        self.ours[k].map(|((i0, _), (i1, _))| i1 - i0)
    }
}

/// `f` counted, `ours` the threads (by id) whose counts are taken out:
/// each must live until the window has ended, since a thread that has
/// ended is counted as none.
fn counted(ours: &[u64], f: impl FnOnce()) -> Counted {
    let threads = |ours: &[u64]| ours.iter().map(|&t| thread_retired(t)).collect::<Vec<_>>();
    let (p0, t0) = (process_retired(), threads(ours));
    let t = Instant::now();
    f();
    let ns = t.elapsed().as_nanos() as f64;
    let (p1, t1) = (process_retired(), threads(ours));
    Counted {
        ns,
        process: p0.zip(p1),
        ours: t0.into_iter().zip(t1).map(|(a, b)| a.zip(b)).collect(),
    }
}

/// The instructions and cycles this process retired so far, every thread's
/// (`proc_pid_rusage`, `RUSAGE_INFO_V4`), as `replays.rs` reads them.
#[cfg(target_os = "macos")]
fn process_retired() -> Option<Retired> {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    }
    // `rusage_info_v4`: a 16-byte uuid, then 35 counters, `ri_instructions`
    // the 30th and `ri_cycles` the 31st.
    let mut info = [0u64; 37];
    // SAFETY: `info` is the 37 words of `rusage_info_v4` (above), all that
    // flavor 4 writes; the call keeps no pointer to it.
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, info.as_mut_ptr()) };
    (r == 0).then_some((info[31], info[32]))
}

/// What thread `id` of this process has retired so far, while it lives:
/// `proc_pidinfo`'s `PROC_PIDTHREADCOUNTS` (macOS 12 on), a count for each
/// kind of core, summed.
#[cfg(target_os = "macos")]
fn thread_retired(id: u64) -> Option<Retired> {
    extern "C" {
        fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, size: i32) -> i32;
    }
    const PROC_PIDTHREADCOUNTS: i32 = 34;
    // `proc_threadcounts`: the number of kinds of core, two words of
    // padding, then for each kind `proc_threadcounts_data` -- instructions,
    // cycles, user and system time, energy -- of which room for four.
    #[repr(C)]
    struct Counts {
        kinds: u16,
        _reserved: [u16; 3],
        data: [[u64; 5]; 4],
    }
    let mut c = Counts {
        kinds: 0,
        _reserved: [0; 3],
        data: [[0; 5]; 4],
    };
    // SAFETY: `c` is a `proc_threadcounts` with room for four kinds of
    // core, its size passed; the call keeps no pointer to it.
    let r = unsafe {
        proc_pidinfo(
            std::process::id() as i32,
            PROC_PIDTHREADCOUNTS,
            id,
            &mut c as *mut Counts as *mut u8,
            std::mem::size_of::<Counts>() as i32,
        )
    };
    (r > 0 && c.kinds > 0).then(|| {
        c.data[..usize::from(c.kinds).min(4)]
            .iter()
            .fold((0, 0), |(i, cy), d| (i + d[0], cy + d[1]))
    })
}

/// This thread's id, as `PROC_PIDTHREADCOUNTS` names it.
#[cfg(target_os = "macos")]
fn this_thread() -> u64 {
    extern "C" {
        fn pthread_threadid_np(thread: *mut u8, id: *mut u64) -> i32;
    }
    let mut id = 0;
    // SAFETY: a null thread is the calling one; `id` is written and not
    // kept.
    unsafe { pthread_threadid_np(std::ptr::null_mut(), &mut id) };
    id
}

#[cfg(not(target_os = "macos"))]
fn process_retired() -> Option<Retired> {
    None
}

#[cfg(not(target_os = "macos"))]
fn thread_retired(_: u64) -> Option<Retired> {
    None
}

#[cfg(not(target_os = "macos"))]
fn this_thread() -> u64 {
    0
}

// ---------------------------------------------------------------- the primary

struct Primary {
    db: Arc<RwLock<Database>>,
    addr: String,
    /// The rows' write, `n` its parameter.
    put: Statement,
}

/// A primary serving its stream on loopback, as `fennec-server` with
/// replicas does: its collection made and on disk, and a ring holding
/// every message, so that none is sent as an image.
fn primary(dir: &Path, rows: usize) -> Primary {
    let path = dir.join("primary.fennec");
    let (mut db, feed) = replication::open(path.to_str().unwrap(), 256 << 20).unwrap();
    db.fork(fresh_id()).unwrap();
    db.execute(&fennec_ql::parse_one("create collection t (n int)").unwrap())
        .unwrap();
    let db = Arc::new(RwLock::new(db));
    durable(&db);
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        ..Config::default()
    };
    let server = Server::new(Arc::clone(&db), cfg).with_replication(Replication::new(
        Some(TOKEN.into()),
        Some(feed),
        None,
    ));
    let listener = server.bind().unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let docs: Vec<String> = (1..=rows)
        .map(|id| format!("{{id: {id}, n: $1}}"))
        .collect();
    let put = fennec_ql::parse_one(&format!("put t [{}]", docs.join(", "))).unwrap();
    Primary { db, addr, put }
}

/// What the database holds, made durable as a `--sync always` write is:
/// handed over under the lock, synced without it, and done once every
/// stream keeping up has sent it.
fn durable(db: &RwLock<Database>) {
    let d = db.write().unwrap().flush().unwrap();
    if let Some(d) = d {
        d().unwrap();
    }
}

/// The rows written again, `n` = `i`, and made durable.
fn write(p: &Primary, i: usize) {
    p.db.write()
        .unwrap()
        .execute_with(&p.put, &[Value::Int(i as i64)])
        .unwrap();
    durable(&p.db);
}

/// A stream asked of the primary as a follower asks it, from `since` on
/// `history`, its records checked (`sums=1`): the connection, and the
/// answer's head.
fn ask(addr: &str, since: u64, history: u64) -> (TcpStream, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(
        s,
        "GET /_replication?since={since}&history={history:016x}&sums=1 HTTP/1.1\r\n\
         Host: {addr}\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
    )
    .unwrap();
    (s.try_clone().unwrap(), head(&mut s))
}

/// An HTTP head, read up to its blank line.
fn head(s: &mut impl Read) -> Vec<u8> {
    let mut head = Vec::new();
    let mut b = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    head
}

/// A message off the stream, whole as it came: its kind, a byte, then its
/// body's length, eight, then the body.
fn frame(s: &mut impl Read) -> Vec<u8> {
    let mut f = vec![0u8; 9];
    s.read_exact(&mut f).unwrap();
    let len = u64::from_le_bytes(f[1..9].try_into().unwrap()) as usize;
    f.resize(9 + len, 0);
    s.read_exact(&mut f[9..]).unwrap();
    f
}

/// The next `W` off the stream, past any keep-alive.
fn writes(s: &mut impl Read) -> Vec<u8> {
    loop {
        let f = frame(s);
        match f[0] {
            b'W' => return f,
            b'K' => continue,
            k => panic!("the stream sent {:?} where a write was due", k as char),
        }
    }
}

/// The answer's head and its hello, which must promise no image.
fn opened(s: &mut impl Read, head: Vec<u8>) -> Vec<u8> {
    assert!(
        head.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    let f = frame(s);
    assert_eq!(f[0], b'H', "the stream did not say hello");
    assert_eq!(f[10], 0, "the stream promised an image");
    [head, f].concat()
}

// ------------------------------------------------------------------ land

/// Where a copy stands, told by its database as each block lands.
#[derive(Default)]
struct Reached(Mutex<u64>, Condvar);

impl Watcher for Reached {
    fn notify(&self, seq: u64) {
        *self.0.lock().unwrap() = seq;
        self.1.notify_all();
    }
}

impl Reached {
    fn wait(&self, seq: u64) {
        let mut at = self.0.lock().unwrap();
        while *at < seq {
            at = self.1.wait(at).unwrap();
        }
    }
}

/// How far the playback has been told to go: 1 sends the writes, 2 lets
/// the connection go.
#[derive(Default)]
struct Told(Mutex<u8>, Condvar);

impl Told {
    fn tell(&self, what: u8) {
        *self.0.lock().unwrap() = what;
        self.1.notify_all();
    }
    fn wait(&self, what: u8) {
        let mut g = self.0.lock().unwrap();
        while *g < what {
            g = self.1.wait(g).unwrap();
        }
    }
}

fn land(dir: &Path, p: &Primary, n: usize) -> (Counted, Option<String>) {
    let path = dir.join("copy.fennec");
    let (mut copy, feed) =
        replication::open(path.to_str().unwrap(), replication::DEFAULT_BUFFER).unwrap();
    let lineage = copy.history().lineage.clone();
    copy.follow(lineage).unwrap();
    let (since, history) = (copy.change_seq(), copy.history().current());
    let reached = Arc::new(Reached::default());
    copy.set_watcher(Arc::clone(&reached) as Arc<dyn Watcher>);
    let copy = Arc::new(RwLock::new(copy));

    // The stream the copy would be sent, recorded: its head, its hello and
    // the collection's write, then each write's message as it reaches the
    // primary's disk, which a durable write waits for.
    let (mut s, h) = ask(&p.addr, since, history);
    let mut opening = opened(&mut s, h);
    opening.extend(writes(&mut s));
    let made = p.db.read().unwrap().change_seq();
    let mut messages = Vec::new();
    for i in 0..n {
        write(p, i);
        messages.extend(writes(&mut s));
    }
    let last = p.db.read().unwrap().change_seq();
    // Its end: the next write finds the stream's socket gone, so no
    // keep-alive of it comes in the window.
    let _ = s.shutdown(Shutdown::Both);
    write(p, n);

    // Played back to the copy: the opening at once, the writes once told.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let told = Arc::new(Told::default());
    let (id, player_id) = mpsc::channel();
    let player = std::thread::spawn({
        let told = Arc::clone(&told);
        move || {
            id.send(this_thread()).unwrap();
            let (mut c, _) = listener.accept().unwrap();
            head(&mut c);
            c.write_all(&opening).unwrap();
            told.wait(1);
            c.write_all(&messages).unwrap();
            // Held open until the copy is halted: a stream that ended
            // would have it connect again.
            told.wait(2);
        }
    });
    let follower = Follower::new(
        &format!("http://{addr}"),
        TOKEN.into(),
        Arc::clone(&copy),
        Some(feed),
        false,
    )
    .unwrap();
    follower.start("copy".into()).unwrap();
    reached.wait(made);
    let ours = [this_thread(), player_id.recv().unwrap()];
    let counted = counted(&ours, || {
        told.tell(1);
        reached.wait(last);
    });
    follower.halt();
    told.tell(2);
    player.join().unwrap();
    (counted, None)
}

// ------------------------------------------------------------------ send

fn send(p: &Primary, n: usize) -> (Counted, Option<String>) {
    // As many writes first, to settle the file and the maps.
    for i in 0..n {
        write(p, i);
    }
    // A client following the primary from where it stands, once its stream
    // has sent a write: from then on it is among what each durable write
    // waits for, and caught up between them.
    let (since, history) = {
        let g = p.db.read().unwrap();
        (g.change_seq(), g.history().current())
    };
    let (mut s, h) = ask(&p.addr, since, history);
    opened(&mut s, h);
    write(p, n);
    writes(&mut s);
    let mut reading = s.try_clone().unwrap();
    let (id, reader_id) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        id.send(this_thread()).unwrap();
        let mut buf = vec![0u8; 1 << 16];
        while let Ok(1..) = reading.read(&mut buf) {}
    });
    let ours = [this_thread(), reader_id.recv().unwrap()];
    let counted = counted(&ours, || {
        for i in n + 1..2 * n + 1 {
            write(p, i);
        }
    });
    let _ = s.shutdown(Shutdown::Both);
    reader.join().unwrap();
    let writer = counted.ours(0).map(|i| {
        format!(
            "a write, its wait for the stream among it: {:.1} instructions",
            i as f64 / n as f64
        )
    });
    (counted, writer)
}
