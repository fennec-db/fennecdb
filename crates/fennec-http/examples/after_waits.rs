//! What reads waiting on a replica cost it while it applies: `cargo run
//! --release -p fennec-http --example after_waits -- [SECONDS] [WRITERS]
//! [N...]`.
//!
//! A primary and its replica in one process, each over its own file, every
//! write fsynced before its answer on the primary and before the next on
//! the replica (`--sync always`): a write a message, a message a wake of
//! every read waiting on the replica's hub (`Fennec-After`, `Hub::reached`).
//! For each N, N reads wait on the replica for a change it never reaches
//! while WRITERS threads write on the primary for SECONDS; printed: the
//! writes the primary made and the replica applied a second, what the
//! process spent of the CPU a second (user and system), its context
//! switches a second, and how far the replica trailed at the end.

use fennec_core::prelude::*;
use fennec_http::replication::{self, fresh_id, Follower, Replication};
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const TOKEN: &str = "t";

#[cfg(unix)]
#[repr(C)]
#[derive(Default)]
struct Timeval {
    sec: i64,
    usec: i64,
}

/// `struct rusage` of 64-bit Linux and macOS: two times, then 14 longs.
#[cfg(unix)]
#[repr(C)]
#[derive(Default)]
struct Rusage {
    utime: Timeval,
    stime: Timeval,
    rest: [i64; 14],
}

#[cfg(unix)]
extern "C" {
    fn getrusage(who: i32, usage: *mut Rusage) -> i32;
}

/// The process's CPU seconds and context switches (voluntary,
/// involuntary) so far; zeros where there is no `getrusage`.
#[cfg(unix)]
fn usage() -> (f64, i64, i64) {
    let mut u = Rusage::default();
    // SAFETY: `getrusage(RUSAGE_SELF, ..)` writes one `struct rusage`,
    // whose layout `Rusage` is, into memory this function owns.
    unsafe { getrusage(0, &mut u) };
    // `suseconds_t` is 32 bits on macOS, the padding after it zero.
    let us = |t: &Timeval| t.sec as f64 + (t.usec & 0xffff_ffff) as f64 / 1e6;
    (us(&u.utime) + us(&u.stime), u.rest[12], u.rest[13])
}

#[cfg(not(unix))]
fn usage() -> (f64, i64, i64) {
    (0.0, 0, 0)
}

fn serve(db: Arc<RwLock<Database>>, repl: Arc<Replication>) -> (String, Arc<Server>) {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        sync_on_write: true,
        max_connections: 4096,
        ..Config::default()
    };
    let server = Arc::new(Server::new(db, cfg).with_replication(repl));
    let listener = server.bind().unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let s = Arc::clone(&server);
    std::thread::spawn(move || {
        let _ = s.serve_on(listener);
    });
    (addr, server)
}

fn seq(db: &Arc<RwLock<Database>>) -> u64 {
    db.read().unwrap().change_seq()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds: u64 = args.first().and_then(|a| a.parse().ok()).unwrap_or(10);
    let writers: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(4);
    let ns: Vec<usize> = match args.get(2..) {
        Some(rest) if !rest.is_empty() => rest.iter().map(|a| a.parse().unwrap()).collect(),
        _ => vec![0, 100, 400, 0],
    };
    let dir = std::env::temp_dir().join(format!("fennec-after-waits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let (mut db, feed) =
        replication::open(dir.join("p.fennec").to_str().unwrap(), 64 << 20).unwrap();
    db.fork(fresh_id()).unwrap();
    db.execute(&fennec_ql::parse_one("create collection c (x int)").unwrap())
        .unwrap();
    if let Some(d) = db.flush().unwrap() {
        d().unwrap();
    }
    let primary = Arc::new(RwLock::new(db));
    let (paddr, _p) = serve(
        Arc::clone(&primary),
        Replication::new(Some(TOKEN.into()), Some(feed), None),
    );

    let path = dir.join("r.fennec");
    let (mut rdb, rfeed) = replication::open(Path::new(&path).to_str().unwrap(), 64 << 20).unwrap();
    let lineage = rdb.history().lineage.clone();
    rdb.follow(lineage).unwrap();
    let copy = Arc::new(RwLock::new(rdb));
    let follower = Follower::new(
        &format!("http://{paddr}"),
        TOKEN.into(),
        Arc::clone(&copy),
        Some(Arc::clone(&rfeed)),
        true,
    )
    .unwrap();
    let f = Arc::clone(&follower);
    std::thread::spawn(move || f.run());
    let (raddr, rserver) = serve(
        Arc::clone(&copy),
        Replication::new(Some(TOKEN.into()), Some(rfeed), Some(follower)),
    );
    while seq(&copy) < seq(&primary) {
        std::thread::sleep(Duration::from_millis(10));
    }

    println!(
        "{seconds} s a round, {writers} writers, a write fsynced before its answer and on the replica before the next"
    );
    println!(
        "{:>6} {:>10} {:>10} {:>9} {:>12} {:>12} {:>9}",
        "N", "primary/s", "applied/s", "cpu s/s", "vol csw/s", "invol csw/s", "trailed"
    );
    for &n in &ns {
        // N reads, each waiting on the replica for a change it never
        // reaches, 30 s at most: past the round.
        let mut waiting = Vec::new();
        for _ in 0..n {
            let raddr = raddr.clone();
            waiting.push(std::thread::spawn(move || {
                let mut s = TcpStream::connect(&raddr).unwrap();
                let body = "get c limit 1";
                let _ = write!(
                    s,
                    "POST /query HTTP/1.1\r\nHost: localhost\r\nFennec-After: 1000000000000\r\n\
                     Fennec-Wait: 30000\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let mut out = Vec::new();
                let _ = s.read_to_end(&mut out);
            }));
        }
        while rserver.after_waiting() < n {
            std::thread::sleep(Duration::from_millis(10));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let made = Arc::new(AtomicU64::new(0));
        let (p0, r0) = (seq(&primary), seq(&copy));
        let (c0, v0, i0) = usage();
        let t0 = Instant::now();
        let hands: Vec<_> = (0..writers)
            .map(|_| {
                let (primary, stop, made) =
                    (Arc::clone(&primary), Arc::clone(&stop), Arc::clone(&made));
                std::thread::spawn(move || {
                    let put = fennec_ql::parse_one("put c {x: 1}").unwrap();
                    while !stop.load(Ordering::Relaxed) {
                        let d = {
                            let mut g = primary.write().unwrap();
                            g.execute(&put).unwrap();
                            g.flush().unwrap()
                        };
                        if let Some(d) = d {
                            d().unwrap();
                        }
                        made.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_secs(seconds));
        stop.store(true, Ordering::SeqCst);
        for h in hands {
            h.join().unwrap();
        }
        let took = t0.elapsed().as_secs_f64();
        let (c1, v1, i1) = usage();
        let (p1, r1) = (seq(&primary), seq(&copy));
        println!(
            "{:>6} {:>10.0} {:>10.0} {:>9.2} {:>12.0} {:>12.0} {:>9}",
            n,
            (p1 - p0) as f64 / took,
            (r1 - r0) as f64 / took,
            (c1 - c0) / took,
            (v1 - v0) as f64 / took,
            (i1 - i0) as f64 / took,
            p1 - r1
        );
        // Caught up, and the reads let go, before the next round.
        while seq(&copy) < seq(&primary) {
            std::thread::sleep(Duration::from_millis(10));
        }
        for w in waiting {
            w.join().unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
